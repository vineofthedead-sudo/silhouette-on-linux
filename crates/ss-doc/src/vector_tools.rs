//! Editor commands for the vector tools: Knife, Eraser, Auto-Trace placement and point editing.
//! Each command is one undo step; live drags edit the document directly and are committed with
//! [`Editor::commit_edit`] when the gesture ends.

use std::collections::HashSet;

use ss_geom::nodes::{NodeId, NodePath};
use ss_geom::tools::{self, BrushShape, ToolGeometryError};
use ss_geom::{Affine, BezPath, FillRule, Point, Rect, Shape, ops};
use uuid::Uuid;

use crate::editor::{EditError, Editor};
use crate::model::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplicateDir {
    Left,
    Right,
    Above,
    Below,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReplicateOp {
    Step { dir: ReplicateDir, gap_mm: f64 },
    Mirror { dir: ReplicateDir, gap_mm: f64 },
    Grid { rows: usize, cols: usize, gap_x_mm: f64, gap_y_mm: f64 },
    FillPage { gap_x_mm: f64, gap_y_mm: f64 },
}

fn refresh_ids(obj: &mut Object) {
    obj.id = Uuid::new_v4();
    if let ObjectKind::Group { children } = &mut obj.kind {
        for c in children {
            refresh_ids(c);
        }
    }
}

fn clone_transformed(src: &Object, m: Affine) -> Object {
    let mut copy = src.clone();
    refresh_ids(&mut copy);
    copy.transform = m * copy.transform;
    copy
}

type PathOp<'a> = dyn FnMut(&BezPath, FillRule) -> Result<Option<Vec<BezPath>>, ToolGeometryError> + 'a;

struct Pass<'a> {
    skip_layers: HashSet<LayerId>,
    region: Rect,
    op: &'a mut PathOp<'a>,
    selected: Vec<ObjectId>,
    changed: usize,
    error: Option<ToolGeometryError>,
}

/// Where an extracted paper shape goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractTarget {
    NewLayer,
    /// Append to this existing layer.
    Append(LayerId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractOptions {
    pub target: ExtractTarget,
    /// Dilates the punched-out pixels to hide anti-aliased edge fringe.
    pub dilate_px: usize,
    /// Outer silhouette base: stacked under every earlier extraction.
    pub base: bool,
    /// Punch the extracted pixels out of the source image. An outer base leaves the source whole.
    pub punch: bool,
}

/// Moves a top-level source image to the very back so extracted vector layers draw above it.
fn pin_source_to_back(d: &mut Document, source: ObjectId) {
    if let Some(i) = d.index_of(source)
        && i > 0
    {
        let o = d.objects.remove(i);
        d.objects.insert(0, o);
    }
}

fn invalid(e: ToolGeometryError) -> EditError {
    match e {
        ToolGeometryError::InvalidStroke(m) => EditError::Invalid(m),
    }
}

fn touches(a: Rect, b: Rect) -> bool {
    a.x0 <= b.x1 && b.x0 <= a.x1 && a.y0 <= b.y1 && b.y0 <= a.y1
}

/// Runs the pass over `objs`, replacing every changed path or text object by its pieces. Pieces
/// are stored in the coordinate space of their parent group, so they stay where they were.
fn rewrite(objs: Vec<Object>, parent: Affine, pass: &mut Pass, top: bool) -> Vec<Object> {
    let inverse = if parent.determinant().abs() > 1e-12 { parent.inverse() } else { Affine::IDENTITY };
    let mut out = Vec::with_capacity(objs.len());
    for mut obj in objs {
        if !obj.visible || obj.locked || pass.skip_layers.contains(&obj.layer) {
            out.push(obj);
            continue;
        }
        let (page, rule) = match &mut obj.kind {
            ObjectKind::Path { path, fill_rule } => (ops::transformed(path, parent * obj.transform), *fill_rule),
            ObjectKind::Text { outlines, .. } => (ops::transformed(outlines, parent * obj.transform), FillRule::NonZero),
            ObjectKind::Group { children } => {
                let kids = rewrite(std::mem::take(children), parent * obj.transform, pass, false);
                if !kids.is_empty() {
                    *children = kids;
                    out.push(obj);
                }
                continue;
            }
            ObjectKind::Image(_) => {
                out.push(obj);
                continue;
            }
        };
        if page.elements().is_empty() || !touches(page.bounding_box(), pass.region) {
            out.push(obj);
            continue;
        }
        match (pass.op)(&page, rule) {
            Ok(Some(pieces)) => {
                pass.changed += 1;
                for piece in pieces {
                    let mut o = obj.clone();
                    o.id = Uuid::new_v4();
                    o.transform = Affine::IDENTITY;
                    o.kind = ObjectKind::Path { path: SharedPath::new(ops::transformed(&piece, inverse)), fill_rule: FillRule::EvenOdd };
                    if top {
                        pass.selected.push(o.id);
                    }
                    out.push(o);
                }
            }
            Ok(None) => out.push(obj),
            Err(e) => {
                pass.error.get_or_insert(e);
                out.push(obj);
            }
        }
    }
    out
}

fn points_bounds(points: &[Point], margin: f64) -> Rect {
    let mut r = Rect::new(f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for p in points {
        r = Rect::new(r.x0.min(p.x), r.y0.min(p.y), r.x1.max(p.x), r.y1.max(p.y));
    }
    r.inflate(margin, margin)
}

impl Editor {
    fn rewrite_unlocked(&mut self, label: &str, region: Rect, op: &mut PathOp) -> Result<usize, EditError> {
        let skip_layers: HashSet<LayerId> = self.doc.layers.iter().filter(|l| l.locked || !l.visible).map(|l| l.id).collect();
        self.apply(label, |d, sel| {
            let mut pass = Pass { skip_layers, region, op, selected: Vec::new(), changed: 0, error: None };
            let objs = std::mem::take(&mut d.objects);
            d.objects = rewrite(objs, Affine::IDENTITY, &mut pass, true);
            if let Some(e) = pass.error {
                return Err(invalid(e));
            }
            if pass.changed == 0 {
                return Err(EditError::NotApplicable("The cut did not separate any unlocked shape"));
            }
            if !pass.selected.is_empty() {
                *sel = pass.selected;
            }
            Ok(pass.changed)
        })
    }

    /// Slices every visible, unlocked shape along `cut` (two points for a straight cut, more for a
    /// freehand slice). The pieces become independent objects and are selected. Returns how many
    /// shapes were split.
    pub fn knife_cut(&mut self, cut: &[Point]) -> Result<usize, EditError> {
        if cut.len() < 2 {
            return Err(EditError::Invalid("Knife needs a drag with two distinct points"));
        }
        let tol = self.tolerance;
        let cut = cut.to_vec();
        let region = points_bounds(&cut, 0.1);
        self.rewrite_unlocked("Knife", region, &mut |p, f| tools::knife_split(p, f, &cut, tol))
    }

    /// Subtracts a brush swept along `stroke` from every visible, unlocked shape it touches.
    /// Returns how many shapes changed; shapes erased completely are removed.
    pub fn erase_with_brush(&mut self, stroke: &[Point], radius_mm: f64, shape: BrushShape) -> Result<usize, EditError> {
        let brush = tools::brush_polygons(stroke, radius_mm, shape).map_err(invalid)?;
        let tol = self.tolerance;
        let region = points_bounds(stroke, radius_mm * 1.5 + 0.1);
        self.rewrite_unlocked("Eraser", region, &mut |p, f| tools::erase(p, f, &brush, tol))
    }

    /// Maps pixel coordinates of a `raster.0 × raster.1` bitmap of image `source`'s visible
    /// (cropped) region to page mm.
    pub fn trace_transform(&self, source: ObjectId, raster: (u32, u32)) -> Option<Affine> {
        let obj = self.doc.find(source)?;
        let ObjectKind::Image(img) = &obj.kind else { return None };
        if raster.0 == 0 || raster.1 == 0 {
            return None;
        }
        let r = img.visible_placement();
        let to_local = Affine::new([r.width() / f64::from(raster.0), 0.0, 0.0, r.height() / f64::from(raster.1), r.x0, r.y0]);
        Some(obj.transform * to_local)
    }

    /// Places traced contours (pixel coordinates of a `raster.0 × raster.1` bitmap) over the image
    /// `source` as one compound cut path on `layer`, and selects it.
    pub fn add_trace(&mut self, source: ObjectId, layer: LayerId, paths_px: &[BezPath], raster: (u32, u32), name: &str) -> Result<ObjectId, EditError> {
        let m = self.trace_transform(source, raster).ok_or(EditError::NotApplicable("Trace needs a placed image"))?;
        if paths_px.is_empty() {
            return Err(EditError::EmptyResult);
        }
        let path = ops::transformed(&ops::combine(paths_px), m);
        let label = name.to_string();
        self.apply(name, |d, sel| {
            let o = Object::path(label, layer, path);
            let id = o.id;
            d.objects.push(o);
            *sel = vec![id];
            Ok(id)
        })
    }

    /// Replaces `source` with a cropped transparent-background PNG (`detached_png`, covering pixel
    /// rect `crop_px = (x, y, w, h)` in `raster`) and places the outer cut contour on `layer` as
    /// one undoable edit.
    #[allow(clippy::too_many_arguments)]
    pub fn trace_and_detach(
        &mut self,
        source: ObjectId,
        layer: LayerId,
        paths_px: &[BezPath],
        raster: (u32, u32),
        detached_png: Vec<u8>,
        crop_px: (u32, u32, u32, u32),
        name: &str,
    ) -> Result<ObjectId, EditError> {
        let m = self.trace_transform(source, raster).ok_or(EditError::NotApplicable("Trace & Detach needs a placed image"))?;
        if paths_px.is_empty() || crop_px.2 == 0 || crop_px.3 == 0 {
            return Err(EditError::EmptyResult);
        }
        let src_rect = match self.doc.find(source).map(|o| &o.kind) {
            Some(ObjectKind::Image(img)) => img.visible_placement(),
            _ => return Err(EditError::NotApplicable("Trace & Detach needs a placed image")),
        };
        let sx = src_rect.width() / f64::from(raster.0);
        let sy = src_rect.height() / f64::from(raster.1);
        let new_rect = Rect::new(
            src_rect.x0 + f64::from(crop_px.0) * sx,
            src_rect.y0 + f64::from(crop_px.1) * sy,
            src_rect.x0 + f64::from(crop_px.0 + crop_px.2) * sx,
            src_rect.y0 + f64::from(crop_px.1 + crop_px.3) * sy,
        );
        let new_img = ImageData::from_png(detached_png, new_rect)
            .ok_or(EditError::Invalid("detached image is not a valid PNG"))?;
        let path = ops::transformed(&ops::combine(paths_px), m);
        let label = name.to_string();
        self.apply(name, |d, sel| {
            if let Some(ObjectKind::Image(img)) = d.find_mut(source).map(|o| &mut o.kind) {
                *img = new_img;
            }
            let o = Object::path(label, layer, path);
            let id = o.id;
            d.objects.push(o);
            *sel = vec![source, id];
            Ok(id)
        })
    }

    /// Extracts traced contours onto a brand-new named layer, filled with `color` (see
    /// [`Style::paper`]). Shorthand for [`Editor::extract_with`] with [`ExtractTarget::NewLayer`].
    #[allow(clippy::too_many_arguments)]
    pub fn extract_to_layer(
        &mut self,
        source: ObjectId,
        paths_px: &[BezPath],
        raster: (u32, u32),
        extracted_mask: &[bool],
        dilate_px: usize,
        layer_name: &str,
        color: Rgba,
    ) -> Result<(LayerId, ObjectId), EditError> {
        let opts = ExtractOptions { target: ExtractTarget::NewLayer, dilate_px, base: false, punch: true };
        self.extract_with(source, paths_px, raster, extracted_mask, layer_name, color, opts)
    }

    /// Extracts traced contours (`paths_px`, in `raster` coordinates of the visible cropped region)
    /// as a filled paper-layer shape and punches `extracted_mask` (optionally dilated) into
    /// `source`'s non-destructive `consumed_mask`, all as one undo step. The shape goes onto a new
    /// layer or is appended to an existing one. The source image is pinned to the back so the
    /// vector layers always stay above it; `opts.base` slides the new shape just above the image
    /// so it sits under every earlier extraction.
    #[allow(clippy::too_many_arguments)]
    pub fn extract_with(
        &mut self,
        source: ObjectId,
        paths_px: &[BezPath],
        raster: (u32, u32),
        extracted_mask: &[bool],
        name: &str,
        color: Rgba,
        opts: ExtractOptions,
    ) -> Result<(LayerId, ObjectId), EditError> {
        let m = self.trace_transform(source, raster).ok_or(EditError::NotApplicable("Extract needs a placed image"))?;
        if paths_px.is_empty() || raster.0 == 0 || raster.1 == 0 {
            return Err(EditError::EmptyResult);
        }
        let (rw, rh) = (raster.0 as usize, raster.1 as usize);
        if extracted_mask.len() < rw * rh {
            return Err(EditError::Invalid("extracted mask size mismatch"));
        }
        if let ExtractTarget::Append(l) = opts.target
            && self.doc.layer(l).is_none()
        {
            return Err(EditError::NotApplicable("The target layer no longer exists"));
        }
        let punch = if opts.dilate_px > 0 {
            ss_geom::trace::dilate_mask(extracted_mask, rw, rh, opts.dilate_px)
        } else {
            extracted_mask.to_vec()
        };
        let path = ops::transformed(&ops::combine(paths_px), m);
        let label = name.to_string();
        self.apply(name, |d, sel| {
            let layer_id = match opts.target {
                ExtractTarget::NewLayer => {
                    let mut layer = Layer::new(label.clone());
                    layer.color = color;
                    let id = layer.id;
                    d.layers.push(layer);
                    id
                }
                ExtractTarget::Append(l) => l,
            };

            let mut obj = Object::path(label, layer_id, path);
            obj.style = Style::paper(color);
            let path_id = obj.id;
            d.objects.push(obj);

            if opts.punch
                && let Some(ObjectKind::Image(img)) = d.find_mut(source).map(|o| &mut o.kind)
            {
                let (iw, ih) = (img.width_px as usize, img.height_px as usize);
                if iw > 0 && ih > 0 {
                    let [u0, v0, u1, v1] = img.crop_uv();
                    let mask = img.consumed_mask.get_or_insert_with(|| vec![0u8; iw * ih]);
                    if mask.len() != iw * ih {
                        mask.resize(iw * ih, 0);
                    }
                    let ix0 = ((u0 * iw as f64).floor() as usize).min(iw - 1);
                    let iy0 = ((v0 * ih as f64).floor() as usize).min(ih - 1);
                    let ix1 = ((u1 * iw as f64).ceil() as usize).clamp(ix0 + 1, iw);
                    let iy1 = ((v1 * ih as f64).ceil() as usize).clamp(iy0 + 1, ih);
                    let cw = ix1 - ix0;
                    let ch = iy1 - iy0;
                    for iy in iy0..iy1 {
                        let ry = ((iy - iy0) * rh / ch).min(rh - 1);
                        let rrow = ry * rw;
                        let irow = iy * iw;
                        for ix in ix0..ix1 {
                            let rx = ((ix - ix0) * rw / cw).min(rw - 1);
                            if punch[rrow + rx] {
                                mask[irow + ix] = 255;
                            }
                        }
                    }
                }
            }
            pin_source_to_back(d, source);
            if opts.base
                && let Some(i) = d.index_of(path_id)
                && let Some(s) = d.index_of(source)
                && i > s + 1
            {
                let o = d.objects.remove(i);
                d.objects.insert(s + 1, o);
            }
            *sel = vec![path_id];
            Ok((layer_id, path_id))
        })
    }

    /// Existing layer whose colour is within `tol` of `color` on every channel, preferring the
    /// topmost one. Used to append a new colour piece to the layer that already holds that paper.
    pub fn layer_matching_color(&self, color: Rgba, tol: u8) -> Option<LayerId> {
        self.doc.layers.iter().rev().find(|l| l.color.is_near(color, tol)).map(|l| l.id)
    }

    /// Hides the exterior background of image `source` by marking `background` (one byte per
    /// image pixel, non-zero = background) as consumed. One undo step. Returns how many pixels
    /// were newly consumed.
    pub fn knockout_background(&mut self, source: ObjectId, background: &[u8]) -> Result<usize, EditError> {
        let Some(ObjectKind::Image(img)) = self.doc.find(source).map(|o| &o.kind) else {
            return Err(EditError::NotApplicable("Knockout needs a placed image"));
        };
        let total = img.width_px as usize * img.height_px as usize;
        if background.len() != total {
            return Err(EditError::Invalid("background mask size mismatch"));
        }
        let fresh = |old: Option<&Vec<u8>>| background.iter().enumerate().filter(|&(i, &b)| b != 0 && old.is_none_or(|m| m[i] < 128)).count();
        if fresh(img.consumed_mask.as_ref().filter(|m| m.len() == total)) == 0 {
            return Err(EditError::NotApplicable("No outer background pixels to knock out"));
        }
        self.apply("Knockout Background", |d, _| {
            let mut n = 0;
            if let Some(ObjectKind::Image(img)) = d.find_mut(source).map(|o| &mut o.kind) {
                let mask = img.consumed_mask.get_or_insert_with(|| vec![0u8; total]);
                if mask.len() != total {
                    mask.resize(total, 0);
                }
                for (m, &b) in mask.iter_mut().zip(background) {
                    if b != 0 && *m < 128 {
                        *m = 255;
                        n += 1;
                    }
                }
            }
            Ok(n)
        })
    }

    /// Clears the non-destructive `consumed_mask` on `source`, restoring all extracted pixels.
    pub fn reset_image_consumed_mask(&mut self, source: ObjectId) -> Result<(), EditError> {
        let has_mask = matches!(
            self.doc.find(source).map(|o| &o.kind),
            Some(ObjectKind::Image(img)) if img.consumed_mask.is_some()
        );
        if !has_mask {
            return Err(EditError::NotApplicable("Image has no extracted mask to reset"));
        }
        self.apply("Reset Extracted Mask", |d, _| {
            if let Some(ObjectKind::Image(img)) = d.find_mut(source).map(|o| &mut o.kind) {
                img.consumed_mask = None;
            }
            Ok(())
        })
    }

    /// Updates `crop_rect` on `source` without recording history (pair with [`Editor::commit_edit`]).
    pub fn set_image_crop_live(&mut self, source: ObjectId, crop_rect: Option<[f64; 4]>) -> bool {
        let clamped = crop_rect.map(|[u0, v0, u1, v1]| {
            let u0 = u0.clamp(0.0, 0.99);
            let v0 = v0.clamp(0.0, 0.99);
            let u1 = u1.clamp(u0 + 0.01, 1.0);
            let v1 = v1.clamp(v0 + 0.01, 1.0);
            [u0, v0, u1, v1]
        });
        match self.doc.find_mut(source).map(|o| &mut o.kind) {
            Some(ObjectKind::Image(img)) => {
                img.crop_rect = clamped;
                true
            }
            _ => false,
        }
    }

    /// Sets or resets `crop_rect` on `source` as one undoable edit.
    pub fn set_image_crop(&mut self, source: ObjectId, crop_rect: Option<[f64; 4]>) -> Result<(), EditError> {
        if !matches!(self.doc.find(source).map(|o| &o.kind), Some(ObjectKind::Image(_))) {
            return Err(EditError::NotApplicable("Crop needs a placed image"));
        }
        self.apply("Crop Image", |d, _| {
            if let Some(ObjectKind::Image(img)) = d.find_mut(source).map(|o| &mut o.kind) {
                img.crop_rect = crop_rect.map(|[u0, v0, u1, v1]| {
                    let u0 = u0.clamp(0.0, 0.99);
                    let v0 = v0.clamp(0.0, 0.99);
                    let u1 = u1.clamp(u0 + 0.01, 1.0);
                    let v1 = v1.clamp(v0 + 0.01, 1.0);
                    [u0, v0, u1, v1]
                });
            }
            Ok(())
        })
    }

    /// Updates the colour adjustments of `source` without recording history (pair with
    /// [`Editor::commit_edit`] using a snapshot taken when the slider drag began).
    pub fn set_image_adjustments_live(&mut self, source: ObjectId, adjustments: ImageAdjustments) -> bool {
        match self.doc.find_mut(source).map(|o| &mut o.kind) {
            Some(ObjectKind::Image(img)) => {
                img.adjustments = adjustments.clamped();
                true
            }
            _ => false,
        }
    }

    /// Sets the colour adjustments of `source` as one undoable edit. The encoded pixels, the
    /// crop and the extraction mask are not touched.
    pub fn set_image_adjustments(&mut self, source: ObjectId, adjustments: ImageAdjustments) -> Result<(), EditError> {
        let adjustments = adjustments.clamped();
        match self.doc.find(source).map(|o| &o.kind) {
            Some(ObjectKind::Image(img)) if img.adjustments == adjustments => {
                return Err(EditError::NotApplicable("The image already has these adjustments"));
            }
            Some(ObjectKind::Image(_)) => {}
            _ => return Err(EditError::NotApplicable("Adjustments need a placed image")),
        }
        self.apply("Image Adjustments", |d, _| {
            if let Some(ObjectKind::Image(img)) = d.find_mut(source).map(|o| &mut o.kind) {
                img.adjustments = adjustments;
            }
            Ok(())
        })
    }

    /// Restores the original colours of `source` as one undoable edit.
    pub fn reset_image_adjustments(&mut self, source: ObjectId) -> Result<(), EditError> {
        match self.doc.find(source).map(|o| &o.kind) {
            Some(ObjectKind::Image(img)) if !img.adjustments.is_identity() => {}
            Some(ObjectKind::Image(_)) => return Err(EditError::NotApplicable("The image has no adjustments to reset")),
            _ => return Err(EditError::NotApplicable("Adjustments need a placed image")),
        }
        self.apply("Reset Image Adjustments", |d, _| {
            if let Some(ObjectKind::Image(img)) = d.find_mut(source).map(|o| &mut o.kind) {
                img.adjustments = ImageAdjustments::default();
            }
            Ok(())
        })
    }

    /// The editable path of a single, ungrouped path object in its own coordinates.
    pub fn path_nodes(&self, id: ObjectId) -> Option<NodePath> {
        match &self.doc.find(id)?.kind {
            ObjectKind::Path { path, .. } => Some(NodePath::from_bez(path)),
            _ => None,
        }
    }

    /// Replaces a path without recording history. Pair with [`Editor::commit_edit`] using a
    /// document snapshot taken when the gesture began.
    pub fn set_path_live(&mut self, id: ObjectId, path: BezPath) -> bool {
        match self.doc.find_mut(id).map(|o| &mut o.kind) {
            Some(ObjectKind::Path { path: p, .. }) => {
                *p = SharedPath::new(path);
                true
            }
            _ => false,
        }
    }

    /// Records the end of a live edit as one undo step.
    pub fn commit_edit(&mut self, label: &str, before: Document) {
        self.history.record(label, before);
        self.dirty = true;
    }

    fn edit_path_nodes<T>(
        &mut self,
        id: ObjectId,
        label: &str,
        f: impl FnOnce(&mut NodePath) -> Result<T, EditError>,
    ) -> Result<T, EditError> {
        let mut np = self.path_nodes(id).ok_or(EditError::NotApplicable("Edit Points needs a single path"))?;
        let out = f(&mut np)?;
        let path = np.to_bez();
        self.apply(label, |d, _| {
            if let Some(ObjectKind::Path { path: p, .. }) = d.find_mut(id).map(|o| &mut o.kind) {
                *p = SharedPath::new(path);
            }
            Ok(out)
        })
    }

    pub fn delete_path_node(&mut self, id: ObjectId, node: NodeId) -> Result<(), EditError> {
        self.edit_path_nodes(id, "Delete Point", |np| np.delete_node(node).map_err(EditError::Invalid))
    }

    /// Adds a node on the segment of path `id` nearest `local_pt` (the path's own coordinates).
    pub fn insert_path_node(&mut self, id: ObjectId, local_pt: Point, tol: f64) -> Result<NodeId, EditError> {
        self.edit_path_nodes(id, "Add Point", |np| {
            np.insert_at(local_pt, tol).ok_or(EditError::NotApplicable("No line under the pointer"))
        })
    }

    /// Splits a closed or continuous subpath at `node` into open endpoints. Breaking a closed
    /// shape removes its fill attributes, matching Silhouette Studio's Edit Points behavior.
    pub fn break_path_node(&mut self, id: ObjectId, node: NodeId) -> Result<NodeId, EditError> {
        let mut np = self.path_nodes(id).ok_or(EditError::NotApplicable("Edit Points needs a single path"))?;
        let (endpoint, broke_closed) = np.break_at(node).map_err(EditError::Invalid)?;
        let path = np.to_bez();
        self.apply("Break Path", |d, _| {
            if let Some(obj) = d.find_mut(id) {
                if let ObjectKind::Path { path: p, .. } = &mut obj.kind {
                    *p = SharedPath::new(path);
                }
                if broke_closed {
                    obj.style.fill = None;
                    obj.style.fill_pattern = None;
                }
            }
            Ok(endpoint)
        })
    }

    pub fn set_node_smooth(&mut self, id: ObjectId, node: NodeId, smooth: bool) -> Result<(), EditError> {
        let label = if smooth { "Smooth Point" } else { "Corner Point" };
        self.edit_path_nodes(id, label, |np| np.set_smooth(node, smooth).map_err(EditError::Invalid))
    }

    pub fn set_segment_curved(&mut self, id: ObjectId, node: NodeId, curved: bool) -> Result<(), EditError> {
        let label = if curved { "Make Curve" } else { "Make Flat" };
        self.edit_path_nodes(id, label, |np| np.set_segment_curved(node, curved).map_err(EditError::Invalid))
    }

    /// Reduces redundant points on path `id` within `tolerance_mm`. Returns `(before, after)` node counts.
    pub fn simplify_path(&mut self, id: ObjectId, tolerance_mm: f64) -> Result<(usize, usize), EditError> {
        let (before_path, before_count) = match &self.doc.find(id).ok_or(EditError::NotApplicable("Edit Points needs a single path"))?.kind {
            ObjectKind::Path { path, .. } => (
                (**path).clone(),
                NodePath::from_bez(path).subs.iter().map(|s| s.nodes.len()).sum::<usize>(),
            ),
            _ => return Err(EditError::NotApplicable("Edit Points needs a single path")),
        };
        let simplified = ss_geom::nodes::simplify_path(&before_path, tolerance_mm);
        if simplified.elements().is_empty() {
            return Err(EditError::EmptyResult);
        }
        let after_count: usize = NodePath::from_bez(&simplified).subs.iter().map(|s| s.nodes.len()).sum();
        self.apply("Simplify Path", |d, _| {
            if let Some(ObjectKind::Path { path: p, .. }) = d.find_mut(id).map(|o| &mut o.kind) {
                *p = SharedPath::new(simplified);
            }
            Ok((before_count, after_count))
        })
    }

    /// Replicates the current selection as a single undoable command (directional duplicates,
    /// mirror copies, `rows × cols` grid arrays, or `FillPage` auto-nesting inside cut borders).
    pub fn replicate_selected(&mut self, op: ReplicateOp) -> Result<Vec<ObjectId>, EditError> {
        let b = self.selection_bounds().ok_or(EditError::EmptySelection)?;
        let (w, h) = (b.width(), b.height());
        let label = match op {
            ReplicateOp::Step { .. } => "Duplicate",
            ReplicateOp::Mirror { .. } => "Mirror Copy",
            ReplicateOp::Grid { .. } => "Replicate Grid",
            ReplicateOp::FillPage { .. } => "Fill Page",
        };
        let transforms: Vec<Affine> = match op {
            ReplicateOp::Step { dir, gap_mm } => {
                let d = match dir {
                    ReplicateDir::Right => ss_geom::Vec2::new(w + gap_mm, 0.0),
                    ReplicateDir::Left => ss_geom::Vec2::new(-(w + gap_mm), 0.0),
                    ReplicateDir::Below => ss_geom::Vec2::new(0.0, h + gap_mm),
                    ReplicateDir::Above => ss_geom::Vec2::new(0.0, -(h + gap_mm)),
                };
                vec![Affine::translate(d)]
            }
            ReplicateOp::Mirror { dir, gap_mm } => {
                let m = match dir {
                    ReplicateDir::Right => Affine::translate((2.0 * b.x1 + gap_mm, 0.0)) * Affine::scale_non_uniform(-1.0, 1.0),
                    ReplicateDir::Left => Affine::translate((2.0 * b.x0 - gap_mm, 0.0)) * Affine::scale_non_uniform(-1.0, 1.0),
                    ReplicateDir::Below => Affine::translate((0.0, 2.0 * b.y1 + gap_mm)) * Affine::scale_non_uniform(1.0, -1.0),
                    ReplicateDir::Above => Affine::translate((0.0, 2.0 * b.y0 - gap_mm)) * Affine::scale_non_uniform(1.0, -1.0),
                };
                vec![m]
            }
            ReplicateOp::Grid { rows, cols, gap_x_mm, gap_y_mm } => {
                let (rows, cols) = (rows.max(1), cols.max(1));
                let mut out = Vec::with_capacity(rows * cols);
                for r in 0..rows {
                    for c in 0..cols {
                        if r == 0 && c == 0 {
                            continue;
                        }
                        out.push(Affine::translate((c as f64 * (w + gap_x_mm), r as f64 * (h + gap_y_mm))));
                    }
                }
                if out.is_empty() {
                    return Err(EditError::Invalid("Grid must have at least 2 cells"));
                }
                out
            }
            ReplicateOp::FillPage { gap_x_mm, gap_y_mm } => {
                let page = &self.doc.page;
                let m = page.margin_mm;
                let area_w = (page.width_mm - 2.0 * m).max(0.0);
                let area_h = (page.height_mm - 2.0 * m).max(0.0);
                if w <= 1e-6 || h <= 1e-6 || area_w < w || area_h < h {
                    return Err(EditError::NotApplicable("Selection is larger than the cuttable page area"));
                }
                let step_x = (w + gap_x_mm).max(w);
                let step_y = (h + gap_y_mm).max(h);
                let cols = ((area_w + gap_x_mm) / step_x).floor().max(1.0) as usize;
                let rows = ((area_h + gap_y_mm) / step_y).floor().max(1.0) as usize;
                let base_dx = m - b.x0;
                let base_dy = m - b.y0;
                let mut out = Vec::with_capacity(rows * cols);
                for r in 0..rows {
                    for c in 0..cols {
                        out.push(Affine::translate((base_dx + c as f64 * step_x, base_dy + r as f64 * step_y)));
                    }
                }
                out
            }
        };

        self.apply(label, |d, sel| {
            let originals: Vec<Object> = d.objects.iter().filter(|o| sel.contains(&o.id)).cloned().collect();
            if originals.is_empty() {
                return Err(EditError::EmptySelection);
            }
            let mut added = Vec::new();
            if let ReplicateOp::FillPage { .. } = op {
                let first_m = transforms[0];
                for o in d.objects.iter_mut().filter(|o| sel.contains(&o.id)) {
                    o.transform = first_m * o.transform;
                }
                for &m in &transforms[1..] {
                    for src in &originals {
                        let copy = clone_transformed(src, m);
                        added.push(copy.id);
                        d.objects.push(copy);
                    }
                }
            } else {
                for m in transforms {
                    for src in &originals {
                        let copy = clone_transformed(src, m);
                        added.push(copy.id);
                        d.objects.push(copy);
                    }
                }
            }
            if !added.is_empty() {
                *sel = added.clone();
            }
            Ok(added)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_geom::kurbo::Rect as KRect;

    fn editor_with_square() -> (Editor, ObjectId) {
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        let id = ed.add(Object::path("Square", layer, KRect::new(0.0, 0.0, 10.0, 10.0).to_path(0.0)));
        (ed, id)
    }

    #[test]
    fn knife_makes_one_undo_step_and_selects_the_pieces() {
        let (mut ed, _) = editor_with_square();
        let n = ed.knife_cut(&[Point::new(5.0, -1.0), Point::new(5.0, 11.0)]).unwrap();
        assert_eq!(n, 1);
        assert_eq!(ed.doc.objects.len(), 2);
        assert_eq!(ed.selection.len(), 2);
        assert_eq!(ed.undo().as_deref(), Some("Knife"));
        assert_eq!(ed.doc.objects.len(), 1);
        // The undo step above was the knife, not the earlier "Add".
        assert_eq!(ed.undo().as_deref(), Some("Add"));
    }

    #[test]
    fn knife_respects_locks_and_reports_a_miss() {
        let (mut ed, id) = editor_with_square();
        ed.doc.find_mut(id).unwrap().locked = true;
        let before = ed.doc.clone();
        assert!(ed.knife_cut(&[Point::new(5.0, -1.0), Point::new(5.0, 11.0)]).is_err());
        assert_eq!(ed.doc, before);
        ed.doc.find_mut(id).unwrap().locked = false;
        assert!(ed.knife_cut(&[Point::new(50.0, -1.0), Point::new(50.0, 11.0)]).is_err());
        assert_eq!(ed.doc.objects.len(), 1);
    }

    #[test]
    fn knife_cuts_inside_groups_and_keeps_placement() {
        let (mut ed, id) = editor_with_square();
        let layer = ed.doc.default_layer();
        let other = ed.add(Object::path("Far", layer, KRect::new(0.0, 50.0, 2.0, 52.0).to_path(0.0)));
        ed.selection = vec![id, other];
        let g = ed.group_selected().unwrap();
        ed.doc.find_mut(g).unwrap().transform = Affine::translate((100.0, 0.0));
        ed.knife_cut(&[Point::new(105.0, -1.0), Point::new(105.0, 11.0)]).unwrap();
        let group = ed.doc.find(g).unwrap();
        let ObjectKind::Group { children } = &group.kind else { panic!("group lost") };
        assert_eq!(children.len(), 3);
        let b = group.bounds().unwrap();
        assert!((b.x0 - 100.0).abs() < 0.05 && (b.x1 - 110.0).abs() < 0.05);
    }

    #[test]
    fn eraser_commits_a_single_step_and_can_delete_a_shape() {
        let (mut ed, _) = editor_with_square();
        let n = ed.erase_with_brush(&[Point::new(10.0, 5.0), Point::new(10.0, 6.0)], 2.0, BrushShape::Round).unwrap();
        assert_eq!(n, 1);
        assert_eq!(ed.doc.objects.len(), 1);
        let bitten = ed.doc.objects[0].page_paths().remove(0);
        assert!(!ops::contains(&bitten, Point::new(9.5, 5.5), FillRule::EvenOdd));
        assert!(ops::contains(&bitten, Point::new(5.0, 5.0), FillRule::EvenOdd));
        assert!(ops::contains(&bitten, Point::new(9.5, 0.5), FillRule::EvenOdd));
        assert_eq!(ed.undo().as_deref(), Some("Eraser"));

        ed.erase_with_brush(&[Point::new(5.0, 5.0)], 50.0, BrushShape::Square).unwrap();
        assert!(ed.doc.objects.is_empty());
        assert!(ed.selection.is_empty());
        assert!(ed.erase_with_brush(&[Point::new(5.0, 5.0)], 0.0, BrushShape::Square).is_err());
    }

    #[test]
    fn trace_is_placed_over_the_image_in_page_coordinates() {
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        let img = ImageData {
            encoded: SharedBytes::default(),
            width_px: 10,
            height_px: 10,
            rect: [0.0, 0.0, 50.0, 50.0],
            consumed_mask: None,
            crop_rect: None,
            adjustments: crate::model::ImageAdjustments::default(),
            adjusted: crate::model::AdjustedCache::default(),
        };
        let mut o = Object::image("Picture", layer, img);
        o.transform = Affine::translate((20.0, 30.0));
        let src = o.id;
        ed.doc.objects.push(o);
        let mut sq = BezPath::new();
        sq.move_to((2.0, 2.0));
        sq.line_to((4.0, 2.0));
        sq.line_to((4.0, 4.0));
        sq.close_path();
        let id = ed.add_trace(src, layer, &[sq], (10, 10), "Trace").unwrap();
        let b = ed.doc.find(id).unwrap().bounds().unwrap();
        assert_eq!((b.x0, b.y0, b.x1, b.y1), (30.0, 40.0, 40.0, 50.0));
        assert_eq!(ed.selection, vec![id]);
        assert_eq!(ed.undo().as_deref(), Some("Trace"));
        assert!(ed.add_trace(id, layer, &[], (10, 10), "Trace").is_err());
    }

    #[test]
    fn iterative_extract_to_layer_and_image_crop_are_undoable() {
        let mut ed = Editor::new(Document::default());
        let base_layer = ed.doc.default_layer();
        let img = ImageData {
            encoded: SharedBytes::default(),
            width_px: 10,
            height_px: 10,
            rect: [0.0, 0.0, 100.0, 100.0],
            consumed_mask: None,
            crop_rect: None,
            adjustments: crate::model::ImageAdjustments::default(),
            adjusted: crate::model::AdjustedCache::default(),
        };
        let o = Object::image("Catalog", base_layer, img);
        let src = o.id;
        ed.doc.objects.push(o);

        // Crop out 10% border on all sides -> visible rect is [10..90, 10..90].
        ed.set_image_crop(src, Some([0.1, 0.1, 0.9, 0.9])).unwrap();
        let b = ed.doc.find(src).unwrap().bounds().unwrap();
        assert!((b.x0 - 10.0).abs() < 1e-6 && (b.x1 - 90.0).abs() < 1e-6);

        // Extract Color A (top-left quadrant of cropped 8x8 raster).
        let mut mask_a = vec![false; 64];
        for y in 0..4 {
            for x in 0..4 {
                mask_a[y * 8 + x] = true;
            }
        }
        let sq_a = Rect::new(0.0, 0.0, 4.0, 4.0).to_path(0.0);
        let (layer_a, path_a) = ed
            .extract_to_layer(src, &[sq_a], (8, 8), &mask_a, 0, "Layer — Orange #F26522", Rgba::rgb(0xF2, 0x65, 0x22))
            .unwrap();
        assert_eq!(ed.doc.layers.len(), 2);
        assert_eq!(ed.doc.find(path_a).unwrap().layer, layer_a);
        // Paper look: opaque sampled-colour fill with a darker cut outline.
        let pa = ed.doc.find(path_a).unwrap();
        assert_eq!(pa.style.fill, Some(Rgba::rgb(0xF2, 0x65, 0x22)));
        assert_eq!(pa.style.stroke, Rgba::rgb(0xF2, 0x65, 0x22).darker(0.55));
        assert!(pa.style.stroke.r < 0xF2 && pa.style.stroke_width_mm > 0.0);
        assert_eq!(ed.doc.layer(layer_a).unwrap().color, Rgba::rgb(0xF2, 0x65, 0x22));
        let consumed_a = match &ed.doc.find(src).unwrap().kind {
            ObjectKind::Image(i) => i.consumed_mask.as_ref().unwrap().iter().filter(|&&v| v == 255).count(),
            _ => unreachable!(),
        };
        assert!(consumed_a > 0);

        // Extract Color B (bottom-right quadrant of remaining image).
        let mut mask_b = vec![false; 64];
        for y in 4..8 {
            for x in 4..8 {
                mask_b[y * 8 + x] = true;
            }
        }
        let sq_b = Rect::new(4.0, 4.0, 8.0, 8.0).to_path(0.0);
        let (layer_b, path_b) = ed
            .extract_to_layer(src, &[sq_b], (8, 8), &mask_b, 0, "Layer — Green #22A044", Rgba::rgb(0x22, 0xA0, 0x44))
            .unwrap();
        assert_eq!(ed.doc.layers.len(), 3);
        assert_eq!(ed.doc.find(path_b).unwrap().layer, layer_b);
        let consumed_ab = match &ed.doc.find(src).unwrap().kind {
            ObjectKind::Image(i) => i.consumed_mask.as_ref().unwrap().iter().filter(|&&v| v == 255).count(),
            _ => unreachable!(),
        };
        assert!(consumed_ab > consumed_a);

        // Undo Color B -> layer B gone, consumed_mask restored to Color A count.
        assert_eq!(ed.undo().as_deref(), Some("Layer — Green #22A044"));
        assert_eq!(ed.doc.layers.len(), 2);
        assert!(ed.doc.find(path_b).is_none());
        let consumed_after_undo = match &ed.doc.find(src).unwrap().kind {
            ObjectKind::Image(i) => i.consumed_mask.as_ref().unwrap().iter().filter(|&&v| v == 255).count(),
            _ => unreachable!(),
        };
        assert_eq!(consumed_after_undo, consumed_a);

        // Reset Extracted Mask -> consumed_mask cleared, undo restores it.
        ed.reset_image_consumed_mask(src).unwrap();
        assert!(matches!(&ed.doc.find(src).unwrap().kind, ObjectKind::Image(i) if i.consumed_mask.is_none()));
        assert_eq!(ed.undo().as_deref(), Some("Reset Extracted Mask"));
        assert!(matches!(&ed.doc.find(src).unwrap().kind, ObjectKind::Image(i) if i.consumed_mask.is_some()));
    }

    fn picture(ed: &mut Editor, layer: LayerId) -> ObjectId {
        let img = ImageData {
            encoded: SharedBytes::default(),
            width_px: 10,
            height_px: 10,
            rect: [0.0, 0.0, 100.0, 100.0],
            consumed_mask: None,
            crop_rect: None,
            adjustments: crate::model::ImageAdjustments::default(),
            adjusted: crate::model::AdjustedCache::default(),
        };
        let o = Object::image("Catalog", layer, img);
        let id = o.id;
        ed.doc.objects.push(o);
        id
    }

    fn square_mask(x0: usize, x1: usize) -> Vec<bool> {
        (0..100).map(|i| (x0..x1).contains(&(i % 10)) && (x0..x1).contains(&(i / 10))).collect()
    }

    #[test]
    fn extract_pins_source_below_vectors_and_appends_to_existing_layer() {
        let mut ed = Editor::new(Document::default());
        let base_layer = ed.doc.default_layer();
        // A vector shape drawn before the image is placed would otherwise sit under it.
        let rect = ed.add(Object::path("Earlier", base_layer, Rect::new(0.0, 0.0, 5.0, 5.0).to_path(0.0)));
        let src = picture(&mut ed, base_layer);
        assert!(ed.doc.index_of(src) > ed.doc.index_of(rect));

        let red = Rgba::rgb(200, 30, 30);
        let sq1 = Rect::new(0.0, 0.0, 3.0, 3.0).to_path(0.0);
        let (layer, first) = ed.extract_to_layer(src, &[sq1], (10, 10), &square_mask(0, 3), 0, "Red", red).unwrap();
        assert_eq!(ed.doc.index_of(src), Some(0), "source image is pinned to the back");
        assert_eq!(ed.layer_matching_color(Rgba::rgb(205, 25, 35), 10), Some(layer));
        assert_eq!(ed.layer_matching_color(Rgba::rgb(0, 0, 255), 10), None);

        // Second red piece appended to the same layer: no new layer, same layer id on the object.
        let sq2 = Rect::new(6.0, 6.0, 9.0, 9.0).to_path(0.0);
        let opts = ExtractOptions { target: ExtractTarget::Append(layer), dilate_px: 0, base: false, punch: true };
        let (l2, second) = ed.extract_with(src, &[sq2], (10, 10), &square_mask(6, 9), "Red piece", red, opts).unwrap();
        assert_eq!(l2, layer);
        assert_eq!(ed.doc.layers.len(), 2);
        assert_eq!(ed.doc.find(second).unwrap().layer, layer);
        assert!(ed.doc.index_of(second) > ed.doc.index_of(first));
        assert_eq!(ed.doc.index_of(src), Some(0));
        assert_eq!(ed.selection, vec![second], "the new shape is selected, ready to move");

        // Outer base slides directly above the image, beneath earlier extractions, and leaves the
        // source image whole.
        let punched = |ed: &Editor| match &ed.doc.find(src).unwrap().kind {
            ObjectKind::Image(i) => i.consumed_mask.as_ref().map_or(0, |m| m.iter().filter(|&&v| v == 255).count()),
            _ => unreachable!(),
        };
        let before = punched(&ed);
        assert!(before > 0);
        let blk = Rgba::rgb(40, 40, 40);
        let all = Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.0);
        let opts = ExtractOptions { target: ExtractTarget::NewLayer, dilate_px: 1, base: true, punch: false };
        let (_, base_obj) = ed.extract_with(src, &[all], (10, 10), &[true; 100], "Base", blk, opts).unwrap();
        assert_eq!(ed.doc.index_of(base_obj), Some(1));
        assert_eq!(punched(&ed), before, "outer base must not punch the source");
        assert_eq!(ed.selection, vec![base_obj]);

        // A vanished layer is rejected without recording history.
        let n = ed.doc.objects.len();
        let opts = ExtractOptions { target: ExtractTarget::Append(Uuid::new_v4()), dilate_px: 0, base: false, punch: true };
        assert!(ed.extract_with(src, &[Rect::new(0.0, 0.0, 1.0, 1.0).to_path(0.0)], (10, 10), &[false; 100], "x", red, opts).is_err());
        assert_eq!(ed.doc.objects.len(), n);

        // Undo restores the earlier z-order too.
        ed.undo();
        ed.undo();
        ed.undo();
        assert!(ed.doc.index_of(src) > ed.doc.index_of(rect));
    }

    #[test]
    fn knockout_background_consumes_pixels_once_and_is_undoable() {
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        let src = picture(&mut ed, layer);
        let mut bg = vec![0u8; 100];
        (0..100).filter(|i| i % 10 == 0 || i / 10 == 0).for_each(|i| bg[i] = 1);
        let n = ed.knockout_background(src, &bg).unwrap();
        assert_eq!(n, 19);
        let consumed = |ed: &Editor| match &ed.doc.find(src).unwrap().kind {
            ObjectKind::Image(i) => i.consumed_mask.as_ref().map_or(0, |m| m.iter().filter(|&&v| v == 255).count()),
            _ => 0,
        };
        assert_eq!(consumed(&ed), 19);
        assert!(ed.knockout_background(src, &bg).is_err(), "nothing new to knock out");
        assert!(ed.knockout_background(src, &bg[..50]).is_err());
        assert!(ed.knockout_background(Uuid::new_v4(), &bg).is_err());
        assert_eq!(ed.undo().as_deref(), Some("Knockout Background"));
        assert_eq!(consumed(&ed), 0);
    }

    #[test]
    fn live_edits_commit_as_one_step() {
        let (mut ed, id) = editor_with_square();
        let before = ed.doc.clone();
        let mut np = ed.path_nodes(id).unwrap();
        np.move_anchor(NodeId { sub: 0, index: 2 }, Point::new(12.0, 12.0));
        assert!(ed.set_path_live(id, np.to_bez()));
        np.move_anchor(NodeId { sub: 0, index: 2 }, Point::new(14.0, 14.0));
        assert!(ed.set_path_live(id, np.to_bez()));
        ed.commit_edit("Move Point", before);
        assert_eq!(ed.doc.objects[0].bounds().unwrap().x1, 14.0);
        assert_eq!(ed.undo().as_deref(), Some("Move Point"));
        assert_eq!(ed.doc.objects[0].bounds().unwrap().x1, 10.0);
    }

    #[test]
    fn node_delete_and_insert_are_undoable() {
        let (mut ed, id) = editor_with_square();
        let n = ed.insert_path_node(id, Point::new(5.0, 0.0), 0.1).unwrap();
        assert_eq!(ed.path_nodes(id).unwrap().subs[0].nodes.len(), 5);
        ed.delete_path_node(id, n).unwrap();
        assert_eq!(ed.path_nodes(id).unwrap().subs[0].nodes.len(), 4);
        assert_eq!(ed.undo().as_deref(), Some("Delete Point"));
        assert_eq!(ed.undo().as_deref(), Some("Add Point"));
        assert!(ed.insert_path_node(id, Point::new(50.0, 50.0), 0.1).is_err());
    }

    #[test]
    fn deleting_a_point_of_a_triangular_hole_removes_the_hole_in_one_undo_step() {
        let (mut ed, id) = editor_with_square();
        let mut compound = ed.doc.find(id).unwrap().page_paths().remove(0);
        let mut hole = BezPath::new();
        hole.move_to((2.0, 2.0));
        hole.line_to((6.0, 2.0));
        hole.line_to((4.0, 6.0));
        hole.close_path();
        for el in hole.elements() {
            compound.push(*el);
        }
        assert!(ed.set_path_live(id, compound));
        assert_eq!(ed.path_nodes(id).unwrap().subs.len(), 2);
        ed.delete_path_node(id, NodeId { sub: 1, index: 1 }).unwrap();
        assert_eq!(ed.path_nodes(id).unwrap().subs.len(), 1);
        assert_eq!(ed.undo().as_deref(), Some("Delete Point"));
        assert_eq!(ed.path_nodes(id).unwrap().subs.len(), 2);
    }

    #[test]
    fn advanced_edit_points_ops_are_undoable() {
        let (mut ed, id) = editor_with_square();
        ed.doc.find_mut(id).unwrap().style.fill = Some(Rgba::RED);

        let n0 = NodeId { sub: 0, index: 0 };
        ed.set_segment_curved(id, n0, true).unwrap();
        assert_eq!(ed.path_nodes(id).unwrap().segment_is_curved(n0), Some(true));

        ed.set_node_smooth(id, n0, true).unwrap();
        let node = ed.path_nodes(id).unwrap().node(n0).copied().unwrap();
        assert!(node.smooth && node.hin.is_some() && node.hout.is_some());
        ed.set_node_smooth(id, n0, false).unwrap();
        assert_eq!(ed.undo().as_deref(), Some("Corner Point"));

        ed.set_segment_curved(id, n0, false).unwrap();
        assert_eq!(ed.path_nodes(id).unwrap().segment_is_curved(n0), Some(false));

        let ep = ed.break_path_node(id, n0).unwrap();
        assert_eq!(ep, n0);
        assert!(!ed.path_nodes(id).unwrap().subs[0].closed);
        assert!(ed.doc.find(id).unwrap().style.fill.is_none());
        assert_eq!(ed.undo().as_deref(), Some("Break Path"));
        assert!(ed.doc.find(id).unwrap().style.fill.is_some());

        // Simplify collapses collinear inserted points back down to 4 corners.
        let (mut ed2, id2) = editor_with_square();
        ed2.insert_path_node(id2, Point::new(5.0, 0.0), 0.1).unwrap();
        let (before, after) = ed2.simplify_path(id2, 0.1).unwrap();
        assert_eq!(before, 5);
        assert_eq!(after, 4);
        assert_eq!(ed2.undo().as_deref(), Some("Simplify Path"));
    }

    #[test]
    fn replicate_step_mirror_grid_and_fill_page_work_as_single_undo_steps() {
        let (mut ed, id) = editor_with_square();
        ed.selection = vec![id];
        ed.replicate_selected(ReplicateOp::Step { dir: ReplicateDir::Right, gap_mm: 2.0 }).unwrap();
        assert_eq!(ed.doc.objects.len(), 2);
        let b1 = ed.doc.objects[1].bounds().unwrap();
        assert!((b1.x0 - 12.0).abs() < 1e-6 && (b1.x1 - 22.0).abs() < 1e-6);
        assert_eq!(ed.undo().as_deref(), Some("Duplicate"));
        assert_eq!(ed.doc.objects.len(), 1);

        ed.selection = vec![id];
        ed.replicate_selected(ReplicateOp::Mirror { dir: ReplicateDir::Below, gap_mm: 4.0 }).unwrap();
        assert_eq!(ed.doc.objects.len(), 2);
        let bm = ed.doc.objects[1].bounds().unwrap();
        assert!((bm.y0 - 14.0).abs() < 1e-6 && (bm.y1 - 24.0).abs() < 1e-6);
        assert_eq!(ed.undo().as_deref(), Some("Mirror Copy"));

        ed.selection = vec![id];
        ed.replicate_selected(ReplicateOp::Grid { rows: 2, cols: 3, gap_x_mm: 2.0, gap_y_mm: 2.0 }).unwrap();
        assert_eq!(ed.doc.objects.len(), 6);
        assert_eq!(ed.undo().as_deref(), Some("Replicate Grid"));

        // 10×10 square on default 304.8×304.8 page with 6.35mm margin (292.1×292.1 cuttable):
        // with 2mm gap, step = 12mm -> floor((292.1 + 2)/12) = 24 per side => 576 total.
        ed.selection = vec![id];
        ed.replicate_selected(ReplicateOp::FillPage { gap_x_mm: 2.0, gap_y_mm: 2.0 }).unwrap();
        assert_eq!(ed.doc.objects.len(), 24 * 24);
        assert_eq!(ed.undo().as_deref(), Some("Fill Page"));
        assert_eq!(ed.doc.objects.len(), 1);
    }

    fn image_state(ed: &Editor, id: ObjectId) -> (ImageAdjustments, Option<[f64; 4]>, Option<(usize, usize)>) {
        match &ed.doc.find(id).unwrap().kind {
            ObjectKind::Image(i) => (i.adjustments, i.crop_rect, i.consumed_mask.as_ref().map(|m| (m.len(), m.iter().filter(|&&v| v >= 128).count()))),
            _ => unreachable!(),
        }
    }

    #[test]
    fn adjustments_and_crop_survive_extract_and_undo_redo_with_an_aligned_mask() {
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        let src = picture(&mut ed, layer);
        let adj = ImageAdjustments { saturation: -40.0, contrast: 15.0, brightness: 10.0 };
        let crop = [0.1, 0.1, 0.9, 0.9];
        ed.set_image_adjustments(src, adj).unwrap();
        ed.set_image_crop(src, Some(crop)).unwrap();
        assert_eq!(image_state(&ed, src), (adj, Some(crop), None));

        let red = Rgba::rgb(200, 30, 30);
        let sq = Rect::new(0.0, 0.0, 3.0, 3.0).to_path(0.0);
        ed.extract_to_layer(src, &[sq], (10, 10), &square_mask(0, 3), 0, "Red", red).unwrap();
        let (a, c, m) = image_state(&ed, src);
        assert_eq!((a, c), (adj, Some(crop)), "extracting must not disturb the colours or the crop");
        let (len, punched) = m.expect("extraction records what it consumed");
        assert_eq!(len, 100, "the mask stays one byte per source pixel");
        assert!(punched > 0);

        // A later adjustment change keeps the mask exactly where it was.
        let stronger = ImageAdjustments { saturation: 60.0, ..adj };
        ed.set_image_adjustments(src, stronger).unwrap();
        assert_eq!(image_state(&ed, src), (stronger, Some(crop), Some((len, punched))));
        assert!(ed.set_image_adjustments(src, stronger).is_err(), "an unchanged value records nothing");

        assert_eq!(ed.undo().as_deref(), Some("Image Adjustments"));
        assert_eq!(image_state(&ed, src), (adj, Some(crop), Some((len, punched))));
        assert!(ed.undo().is_some());
        assert_eq!(image_state(&ed, src), (adj, Some(crop), None), "undoing the extraction frees its pixels only");
        assert_eq!(ed.undo().as_deref(), Some("Crop Image"));
        assert_eq!(image_state(&ed, src), (adj, None, None));
        assert_eq!(ed.undo().as_deref(), Some("Image Adjustments"));
        assert!(image_state(&ed, src).0.is_identity());

        for _ in 0..4 {
            assert!(ed.redo().is_some());
        }
        assert_eq!(image_state(&ed, src), (stronger, Some(crop), Some((len, punched))));

        assert_eq!(ed.reset_image_adjustments(src), Ok(()));
        assert_eq!(image_state(&ed, src), (ImageAdjustments::default(), Some(crop), Some((len, punched))));
        assert!(ed.reset_image_adjustments(src).is_err());
        ed.set_image_crop(src, None).unwrap();
        assert_eq!(image_state(&ed, src).1, None);
        assert_eq!(image_state(&ed, src).2, Some((len, punched)), "Reset Crop keeps the extraction mask");
    }

    #[test]
    fn live_adjustment_edits_commit_as_one_undo_step() {
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        let src = picture(&mut ed, layer);
        let before = ed.doc.clone();
        for s in [10.0, 40.0, 250.0] {
            assert!(ed.set_image_adjustments_live(src, ImageAdjustments { saturation: s, ..ImageAdjustments::default() }));
        }
        assert_eq!(image_state(&ed, src).0.saturation, 100.0, "values are clamped to the slider range");
        ed.commit_edit("Image Adjustments", before);
        assert_eq!(ed.undo().as_deref(), Some("Image Adjustments"));
        assert!(image_state(&ed, src).0.is_identity());
        assert!(!ed.set_image_adjustments_live(Uuid::new_v4(), ImageAdjustments::default()));
    }

    #[test]
    fn adjusted_pixels_are_cached_per_setting_and_shared_with_clones() {
        use std::cell::Cell;
        use std::sync::Arc;
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        let src = picture(&mut ed, layer);
        let decoded = Cell::new(0);
        let decode = || {
            decoded.set(decoded.get() + 1);
            Some([200u8, 50, 50, 255].repeat(100))
        };
        let img = |ed: &Editor| match &ed.doc.find(src).unwrap().kind {
            ObjectKind::Image(i) => i.clone(),
            _ => unreachable!(),
        };

        let plain = img(&ed).adjusted_rgba(decode).unwrap();
        img(&ed).adjusted_rgba(decode).unwrap();
        assert_eq!(decoded.get(), 2, "without adjustments there is nothing worth caching");
        assert_eq!(&plain[..4], &[200, 50, 50, 255]);

        ed.set_image_adjustments(src, ImageAdjustments { saturation: -100.0, contrast: 0.0, brightness: 20.0 }).unwrap();
        let image = match &ed.doc.find(src).unwrap().kind {
            ObjectKind::Image(i) => i,
            _ => unreachable!(),
        };
        let first = image.adjusted_rgba(decode).unwrap();
        let again = image.adjusted_rgba(decode).unwrap();
        assert_eq!(decoded.get(), 3, "the second request reuses the adjusted buffer");
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(first.len(), 400, "adjusting never changes the pixel grid");
        assert!(first.chunks(4).all(|p| p[3] == 255), "alpha is untouched");
        assert!(first[0].abs_diff(first[1]) <= 1 && first[1].abs_diff(first[2]) <= 1, "fully desaturated is grey");
        assert_ne!(&first[..4], &plain[..4]);

        let snapshot = image.clone();
        assert!(Arc::ptr_eq(&snapshot.adjusted_rgba(decode).unwrap(), &first), "an undo snapshot shares the buffer");
        assert_eq!(decoded.get(), 3);

        ed.set_image_adjustments(src, ImageAdjustments { saturation: -100.0, contrast: 0.0, brightness: 30.0 }).unwrap();
        let changed = match &ed.doc.find(src).unwrap().kind {
            ObjectKind::Image(i) => i.adjusted_rgba(decode).unwrap(),
            _ => unreachable!(),
        };
        assert_eq!(decoded.get(), 4, "a new setting rebuilds the pixels");
        assert_ne!(changed[0], first[0]);
    }

    #[test]
    fn adjustments_round_trip_through_the_native_file_and_identity_is_not_written() {
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        let src = picture(&mut ed, layer);
        assert!(!ed.doc.to_json().unwrap().contains("adjustments"));
        let adj = ImageAdjustments { saturation: 25.0, contrast: -10.0, brightness: 5.0 };
        ed.set_image_adjustments(src, adj).unwrap();
        let json = ed.doc.to_json().unwrap();
        assert!(json.contains("adjustments"));
        let back = Document::from_json(&json).unwrap();
        let ObjectKind::Image(i) = &back.find(src).unwrap().kind else { panic!("image lost") };
        assert_eq!(i.adjustments, adj);
        assert_eq!(i.width_px * i.height_px, 100);
    }
}
