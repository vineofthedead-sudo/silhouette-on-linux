//! Auto-Trace & Magic Wand panel: turns a selected raster image (or Magic Wand color selection)
//! into smooth vector cut contours, with Trace, Trace Outer Edge, and Trace & Detach.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Cursor;

use egui::Ui;
use ss_doc::{Editor, ExtractOptions, ExtractTarget, ImageData, LayerId, Object, ObjectId, ObjectKind, Rgba};
use ss_geom::flatten::flatten;
use ss_geom::trace::{
    DEFAULT_MAX_HOLE_PIXELS, TraceOptions, WandMode, WandOptions, WandSample, apply_consumed_mask_to_rgba, combine_mask, crop_rgba_normalized, exterior_background_mask,
    fill_interior_holes, invert_mask, magic_wand_select, magic_wand_select_color, mask_from_rgba, mask_to_masked_rgba, sample_average_rgb,
    trace_rgba, trace_soft_mask, wand_sample_color,
};
use ss_geom::{BezPath, Point, ops};

use crate::canvas::Canvas;
use crate::panels::labeled_slider;

/// Larger images are scaled down before tracing; this is V5's "Scale" smoothing in effect.
const MAX_TRACE_SIDE: u32 = 768;

struct Raster {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    consumed: Vec<bool>,
}

fn image_state_sig(obj: &Object, img: &ImageData) -> u64 {
    let mut h = DefaultHasher::new();
    obj.transform.as_coeffs().map(f64::to_bits).hash(&mut h);
    img.rect.map(f64::to_bits).hash(&mut h);
    img.encoded.len().hash(&mut h);
    img.width_px.hash(&mut h);
    img.height_px.hash(&mut h);
    img.crop_rect.map(|c| c.map(f64::to_bits)).hash(&mut h);
    if let Some(m) = &img.consumed_mask {
        m.len().hash(&mut h);
        m.iter().filter(|&&v| v >= 128).count().hash(&mut h);
    }
    h.finish()
}

fn hex_color(c: [u8; 4]) -> String {
    if c[3] == 255 { format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]) } else { format!("#{:02X}{:02X}{:02X}{:02X}", c[0], c[1], c[2], c[3]) }
}

fn decode_image_data(img: &ImageData) -> Option<Raster> {
    let (adjusted, fw, fh) = crate::canvas::adjusted_full_rgba(img)?;
    let mut full = image::RgbaImage::from_raw(fw as u32, fh as u32, adjusted.as_ref().clone())?;
    if let Some(mask) = &img.consumed_mask {
        apply_consumed_mask_to_rgba(full.as_mut(), fw, fh, mask, img.width_px as usize, img.height_px as usize);
    }
    let (mut rgba_raw, mut w, mut h) = if img.crop_rect.is_some() {
        crop_rgba_normalized(full.as_raw(), fw, fh, img.crop_uv())
    } else {
        (full.into_raw(), fw as u32, fh as u32)
    };
    if w.max(h) > MAX_TRACE_SIDE {
        let cropped_img = image::RgbaImage::from_raw(w, h, rgba_raw)?;
        let resized = image::DynamicImage::ImageRgba8(cropped_img).resize(
            MAX_TRACE_SIDE,
            MAX_TRACE_SIDE,
            image::imageops::FilterType::Triangle,
        );
        let out = resized.to_rgba8();
        w = out.width();
        h = out.height();
        rgba_raw = out.into_raw();
    }
    let mut consumed = vec![false; (w as usize) * (h as usize)];
    if let Some(mask) = &img.consumed_mask {
        let [u0, v0, u1, v1] = img.crop_uv();
        let (iw, ih) = (img.width_px as usize, img.height_px as usize);
        if iw > 0 && ih > 0 && mask.len() >= iw * ih {
            let ix0 = ((u0 * iw as f64).floor() as usize).min(iw - 1);
            let iy0 = ((v0 * ih as f64).floor() as usize).min(ih - 1);
            let ix1 = ((u1 * iw as f64).ceil() as usize).clamp(ix0 + 1, iw);
            let iy1 = ((v1 * ih as f64).ceil() as usize).clamp(iy0 + 1, ih);
            let cw = ix1 - ix0;
            let ch = iy1 - iy0;
            for y in 0..h as usize {
                let my = (iy0 + y * ch / h as usize).min(ih - 1);
                let mrow = my * iw;
                let crow = y * w as usize;
                for x in 0..w as usize {
                    let mx = (ix0 + x * cw / w as usize).min(iw - 1);
                    if mask[mrow + mx] >= 128 {
                        consumed[crow + x] = true;
                        rgba_raw[(crow + x) * 4 + 3] = 0;
                    }
                }
            }
        }
    }
    Some(Raster { width: w, height: h, rgba: rgba_raw, consumed })
}

fn color_name(rgb: [u8; 3]) -> &'static str {
    let [r, g, b] = rgb;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if max < 45 {
        return "Black";
    }
    if min > 215 {
        return "White";
    }
    if delta < 25 {
        return "Gray";
    }
    let (rf, gf, bf) = (f32::from(r), f32::from(g), f32::from(b));
    let df = f32::from(delta);
    let hue = if max == r {
        60.0 * (((gf - bf) / df).rem_euclid(6.0))
    } else if max == g {
        60.0 * (((bf - rf) / df) + 2.0)
    } else {
        60.0 * (((rf - gf) / df) + 4.0)
    };
    match hue as u32 {
        0..=14 | 345..=360 => "Red",
        15..=44 => "Orange",
        45..=70 => "Yellow",
        71..=160 => "Green",
        161..=200 => "Cyan",
        201..=255 => "Blue",
        256..=295 => "Purple",
        _ => "Pink",
    }
}

fn encode_png(rgba: Vec<u8>, width: u32, height: u32) -> Option<Vec<u8>> {
    let img = image::RgbaImage::from_raw(width, height, rgba)?;
    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img).write_to(&mut buf, image::ImageFormat::Png).ok()?;
    Some(buf.into_inner())
}

/// Marks the exterior near-white (or transparent) background of `img` at full resolution, treating
/// pixels that were already extracted as passable. One byte per image pixel, `1` = background.
fn knockout_mask(img: &ImageData, min_channel: u8) -> Option<Vec<u8>> {
    let (adjusted, w, h) = crate::canvas::adjusted_full_rgba(img)?;
    let mut rgba = image::RgbaImage::from_raw(w as u32, h as u32, adjusted.as_ref().clone())?;
    if let Some(mask) = &img.consumed_mask {
        apply_consumed_mask_to_rgba(rgba.as_mut(), w, h, mask, w, h);
    }
    Some(exterior_background_mask(rgba.as_raw(), w, h, min_channel).into_iter().map(u8::from).collect())
}

/// Where Extract to Layer puts the new paper shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetChoice {
    NewLayer,
    ActiveLayer,
    /// The layer already holding this color, else a new layer.
    MatchingColor,
}

impl TargetChoice {
    fn label(self) -> &'static str {
        match self {
            Self::NewLayer => "New Layer",
            Self::ActiveLayer => "Append to Active Layer",
            Self::MatchingColor => "Append to Matching-Color Layer",
        }
    }
}

/// How close (per channel) an existing layer's color must be to count as the same paper.
const MATCH_TOLERANCE: u8 = 24;

/// One Magic Wand click, kept so the selection can be re-evaluated when the tolerance, contiguity or
/// sampling changes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct WandSeed {
    pos: (usize, usize),
    mode: WandMode,
    /// A color fixed by the eyedropper; otherwise the color is read from `pos` each time.
    picked: Option<[u8; 4]>,
}

pub struct TracePanel {
    opts: TraceOptions,
    live_preview: bool,
    preview_outer: bool,
    source: Option<ObjectId>,
    raster_sig: u64,
    /// Color adjustments baked into `raster`. A change reloads the pixels but keeps the wand clicks.
    raster_adj: [u32; 3],
    /// The raster changed under a live selection, so the overlay and contours need redrawing.
    preview_stale: bool,
    /// Document as it was when a color slider started moving; becomes one undo step when it settles.
    adjust_before: Option<ss_doc::Document>,
    raster: Option<Raster>,
    dirty: bool,
    contours: usize,
    wand_opts: WandOptions,
    wand_mask: Option<Vec<bool>>,
    wand_invert: bool,
    wand_seeds: Vec<WandSeed>,
    /// While set, the next Magic Wand click picks its color with the eyedropper.
    eyedropper_armed: bool,
    dilate_extract: bool,
    /// Fill pinholes and enclosed rings inside each extracted piece so it cuts as solid paper.
    fill_holes: bool,
    /// Largest enclosed gap (traced-image pixels) that `fill_holes` still closes.
    max_hole_px: usize,
    /// Set after an extraction so the app can hand the new shape to the Select tool.
    select_requested: bool,
    extract_target: TargetChoice,
    auto_knockout: bool,
    /// How far from pure white (per channel) a pixel may be and still count as background.
    knockout_tolerance: u8,
    /// Images already knocked out automatically, so undoing it is not fought by the next click.
    knocked: HashSet<ObjectId>,
}

impl Default for TracePanel {
    fn default() -> Self {
        Self {
            opts: TraceOptions::default(),
            live_preview: true,
            preview_outer: false,
            source: None,
            raster_sig: 0,
            raster_adj: [0; 3],
            preview_stale: false,
            adjust_before: None,
            raster: None,
            dirty: true,
            contours: 0,
            wand_opts: WandOptions::default(),
            wand_mask: None,
            wand_invert: false,
            wand_seeds: Vec::new(),
            eyedropper_armed: false,
            dilate_extract: true,
            fill_holes: false,
            max_hole_px: DEFAULT_MAX_HOLE_PIXELS,
            select_requested: false,
            extract_target: TargetChoice::NewLayer,
            auto_knockout: false,
            knockout_tolerance: 24,
            knocked: HashSet::new(),
        }
    }
}

impl TracePanel {
    /// Forgets the current image and Magic Wand mask, e.g. when another document is opened.
    pub fn reset(&mut self) {
        self.source = None;
        self.raster_sig = 0;
        self.raster_adj = [0; 3];
        self.preview_stale = false;
        self.adjust_before = None;
        self.raster = None;
        self.dirty = true;
        self.contours = 0;
        self.clear_wand_selection();
    }

    /// Drops the Magic Wand selection together with the clicks that produced it.
    fn clear_wand_selection(&mut self) {
        self.wand_mask = None;
        self.wand_seeds.clear();
    }

    /// Re-runs every recorded Magic Wand click with the current options.
    fn recompute_wand_mask(&mut self) {
        let Some(r) = &self.raster else { return };
        let (w, h) = (r.width as usize, r.height as usize);
        let mut mask = vec![false; w * h];
        for seed in &self.wand_seeds {
            let mut delta = match seed.picked {
                Some(color) => magic_wand_select_color(&r.rgba, w, h, seed.pos, color, &self.wand_opts),
                None => magic_wand_select(&r.rgba, w, h, seed.pos, &self.wand_opts),
            };
            for (d, &c) in delta.iter_mut().zip(&r.consumed) {
                if c {
                    *d = false;
                }
            }
            combine_mask(&mut mask, &delta, seed.mode);
        }
        self.wand_mask = Some(mask);
    }

    /// The color the most recent click compares against, for the swatch readout.
    fn wand_reference_color(&self) -> Option<[u8; 4]> {
        let seed = self.wand_seeds.last()?;
        let r = self.raster.as_ref()?;
        Some(seed.picked.unwrap_or_else(|| wand_sample_color(&r.rgba, r.width as usize, r.height as usize, seed.pos, self.wand_opts.sample)))
    }

    pub fn has_wand_selection(&self) -> bool {
        self.wand_mask.is_some()
    }

    /// True once after an extraction: the app should switch to the Select tool.
    pub fn take_select_request(&mut self) -> bool {
        std::mem::take(&mut self.select_requested)
    }

    fn ensure_raster(&mut self, editor: &Editor, id: ObjectId) -> bool {
        let (sig, adj) = match editor.doc.find(id) {
            Some(o) => match &o.kind {
                ObjectKind::Image(img) => (image_state_sig(o, img), img.adjustments.key()),
                _ => return false,
            },
            None => return false,
        };
        let moved = self.source != Some(id) || self.raster_sig != sig;
        if moved || self.raster_adj != adj {
            self.source = Some(id);
            self.raster_sig = sig;
            self.raster_adj = adj;
            self.raster = match editor.doc.find(id).map(|o| &o.kind) {
                Some(ObjectKind::Image(img)) => decode_image_data(img),
                _ => None,
            };
            if moved {
                self.clear_wand_selection();
            } else {
                // Only the colors changed: the same clicks now select against the new pixels.
                if !self.wand_seeds.is_empty() {
                    self.recompute_wand_mask();
                }
                self.preview_stale = true;
            }
            self.dirty = true;
        }
        self.raster.is_some()
    }

    /// Redraws the wand overlay or trace preview after the raster was reloaded under them.
    fn refresh_stale_preview(&mut self, ctx: &egui::Context, editor: &Editor, canvas: &mut Canvas) {
        if !std::mem::take(&mut self.preview_stale) {
            return;
        }
        if self.wand_mask.is_some() {
            self.update_wand_preview(ctx, editor, canvas);
        } else if self.live_preview && !canvas.trace_preview.is_empty() {
            self.dirty = false;
            self.update_preview(editor, canvas);
        }
    }

    /// Called every frame: when the colors of the traced image changed (slider, undo, redo), reload
    /// its pixels and refresh the wand selection even if the Auto-Trace panel is collapsed.
    pub fn sync_adjustments(&mut self, ctx: &egui::Context, editor: &Editor, canvas: &mut Canvas) {
        let Some(id) = self.source else { return };
        let changed = matches!(
            editor.doc.find(id).map(|o| &o.kind),
            Some(ObjectKind::Image(img)) if img.adjustments.key() != self.raster_adj
        );
        if changed && self.ensure_raster(editor, id) {
            self.refresh_stale_preview(ctx, editor, canvas);
        }
    }

    /// Knocks the exterior white background out of image `id`. Returns whether pixels changed.
    fn knockout(&mut self, editor: &mut Editor, id: ObjectId, status: Option<&mut String>) -> bool {
        self.knocked.insert(id);
        let result = match editor.doc.find(id).map(|o| &o.kind) {
            Some(ObjectKind::Image(img)) => match knockout_mask(img, 255 - self.knockout_tolerance) {
                Some(mask) => editor.knockout_background(id, &mask).map_err(|e| e.to_string()),
                None => Err("could not decode the image".to_string()),
            },
            _ => Err("select a placed image".to_string()),
        };
        let ok = result.is_ok();
        if let Some(status) = status {
            *status = match result {
                Ok(n) => format!("Knockout Background: removed {n} outer background pixel(s)"),
                Err(e) => format!("Knockout Background: {e}"),
            };
        }
        if ok {
            self.raster_sig = 0;
            self.dirty = true;
        }
        ok
    }

    /// Loads the raster of `id`, first knocking out its white background once when auto-knockout is on.
    fn prepare(&mut self, editor: &mut Editor, id: ObjectId) -> bool {
        if self.auto_knockout && !self.knocked.contains(&id) && Self::target(editor) == Some(id) {
            self.knockout(editor, id, None);
        }
        self.ensure_raster(editor, id)
    }

    fn active_wand_mask(&self) -> Option<Vec<bool>> {
        let m = self.wand_mask.as_ref()?;
        let mut out = if self.wand_invert { invert_mask(m) } else { m.clone() };
        if let Some(r) = &self.raster {
            for (slot, &c) in out.iter_mut().zip(&r.consumed) {
                if c {
                    *slot = false;
                }
            }
        }
        Some(out)
    }

    fn trace(&self, outer_only: bool) -> Vec<BezPath> {
        let Some(r) = &self.raster else { return Vec::new() };
        trace_rgba(&r.rgba, r.width as usize, r.height as usize, &TraceOptions { outer_only, ..self.opts })
    }

    fn trace_wand(&self, outer_only: bool) -> Vec<BezPath> {
        let (Some(r), Some(mask)) = (&self.raster, self.active_wand_mask()) else {
            return Vec::new();
        };
        trace_soft_mask(&mask, r.width as usize, r.height as usize, &TraceOptions { outer_only, ..self.opts })
    }

    /// Handles a Magic Wand canvas click at `pos_mm`.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_wand_click(
        &mut self,
        ctx: &egui::Context,
        pos_mm: Point,
        add: bool,
        subtract: bool,
        editor: &mut Editor,
        canvas: &mut Canvas,
        status: &mut String,
    ) {
        // Prefer the currently selected image if the click lands inside it; otherwise pick the
        // topmost visible unlocked image under `pos_mm`.
        let hit_image = |id: ObjectId, ed: &Editor| -> bool {
            let Some(obj) = ed.doc.find(id) else { return false };
            let ObjectKind::Image(img) = &obj.kind else { return false };
            let r = img.visible_placement();
            if obj.transform.determinant().abs() <= 1e-12 || r.width() <= 0.0 || r.height() <= 0.0 {
                return false;
            }
            r.contains(obj.transform.inverse() * pos_mm)
        };

        let target_id = Self::target(editor)
            .filter(|&id| hit_image(id, editor))
            .or_else(|| {
                let vis: Vec<_> = editor.doc.visible_objects().collect();
                vis.into_iter()
                    .rev()
                    .filter(|o| !o.locked && !editor.doc.layer(o.layer).is_some_and(|l| l.locked))
                    .find(|o| hit_image(o.id, editor))
                    .map(|o| o.id)
            });

        let Some(id) = target_id else {
            *status = "Magic Wand: click on a placed image".into();
            return;
        };
        if editor.selection.as_slice() != [id] {
            editor.select_only(id);
        }
        if !self.prepare(editor, id) {
            *status = "Magic Wand: could not decode image".into();
            return;
        }
        let Some(r) = &self.raster else { return };
        let Some(m) = editor.trace_transform(id, (r.width, r.height)) else { return };
        if m.determinant().abs() <= 1e-12 {
            return;
        }
        let px_pt = m.inverse() * pos_mm;
        let sx = (px_pt.x.floor() as isize).clamp(0, r.width as isize - 1) as usize;
        let sy = (px_pt.y.floor() as isize).clamp(0, r.height as isize - 1) as usize;
        if r.consumed[sy * r.width as usize + sx] {
            *status = "Magic Wand: those pixels were already extracted".into();
            return;
        }

        let picked = std::mem::take(&mut self.eyedropper_armed)
            .then(|| wand_sample_color(&r.rgba, r.width as usize, r.height as usize, (sx, sy), self.wand_opts.sample));
        let mode = if add {
            WandMode::Add
        } else if subtract {
            WandMode::Subtract
        } else {
            WandMode::Replace
        };
        // Add/Subtract with nothing selected yet starts a new selection instead.
        let mode = if self.wand_seeds.is_empty() { WandMode::Replace } else { mode };
        if mode == WandMode::Replace {
            self.wand_seeds.clear();
        }
        self.wand_seeds.push(WandSeed { pos: (sx, sy), mode, picked });
        self.recompute_wand_mask();
        self.update_wand_preview(ctx, editor, canvas);
        let count = self.active_wand_mask().map_or(0, |m| m.iter().filter(|&&b| b).count());
        *status = match self.wand_reference_color() {
            Some(c) => format!("Magic Wand: {count} px selected of {} ({} contour(s))", hex_color(c), self.contours),
            None => format!("Magic Wand: {count} px selected ({} contour(s))", self.contours),
        };
    }

    fn update_wand_preview(&mut self, ctx: &egui::Context, editor: &Editor, canvas: &mut Canvas) {
        canvas.trace_preview.clear();
        self.contours = 0;
        let (Some(id), Some(r), Some(mask)) = (self.source, &self.raster, self.active_wand_mask()) else {
            canvas.clear_wand_overlay();
            return;
        };
        let mut overlay = vec![0u8; (r.width as usize) * (r.height as usize) * 4];
        for (i, &on) in mask.iter().enumerate() {
            if on {
                let p = i * 4;
                overlay[p] = 0x20;
                overlay[p + 1] = 0xc8;
                overlay[p + 2] = 0xff;
                overlay[p + 3] = 0x60;
            }
        }
        canvas.set_wand_overlay(ctx, id, r.width, r.height, overlay);
        let Some(m) = editor.trace_transform(id, (r.width, r.height)) else { return };
        let paths = self.trace_wand(self.preview_outer);
        self.contours = paths.len();
        canvas.trace_preview = paths
            .iter()
            .flat_map(|p| flatten(&ops::transformed(p, m), 0.05))
            .map(|l| l.points)
            .collect();
    }

    fn commit_detach(&mut self, editor: &mut Editor, layer: LayerId, canvas: &mut Canvas, use_wand: bool, status: &mut String) {
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let (w, h) = (r.width as usize, r.height as usize);
        let base_mask = if use_wand {
            let Some(m) = self.active_wand_mask() else {
                *status = "Trace & Detach: click an image with Magic Wand first".into();
                return;
            };
            m
        } else {
            mask_from_rgba(&r.rgba, w, h, self.opts.threshold, self.opts.invert)
        };
        let keep = fill_interior_holes(&base_mask, w, h, usize::MAX);
        let paths = if use_wand {
            self.trace_wand(true)
        } else {
            self.trace(true)
        };
        let Some((cropped_rgba, crop_px)) = mask_to_masked_rgba(&r.rgba, w, h, &keep) else {
            *status = "Trace & Detach: nothing to detach".into();
            return;
        };
        let Some(png) = encode_png(cropped_rgba, crop_px.2, crop_px.3) else {
            *status = "Trace & Detach: failed to encode PNG".into();
            return;
        };
        match editor.trace_and_detach(id, layer, &paths, (r.width, r.height), png, crop_px, "Trace & Detach") {
            Ok(_) => {
                *status = format!("Trace & Detach: detached subject with {} outer contour(s)", paths.len());
                canvas.trace_preview.clear();
                canvas.clear_wand_overlay();
                self.clear_wand_selection();
                self.source = None;
                self.raster = None;
            }
            Err(e) => *status = format!("Trace & Detach: {e}"),
        }
    }

    fn commit_wand(&mut self, editor: &mut Editor, layer: LayerId, canvas: &mut Canvas, outer_only: bool, status: &mut String) {
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let paths = self.trace_wand(outer_only);
        let name = if outer_only { "Trace Outer Edge" } else { "Trace Selection" };
        match editor.add_trace(id, layer, &paths, (r.width, r.height), name) {
            Ok(_) => {
                *status = format!("{name}: placed {} contour(s) on the active layer", paths.len());
                canvas.trace_preview.clear();
                canvas.clear_wand_overlay();
                self.clear_wand_selection();
                self.source = None;
            }
            Err(e) => *status = format!("{name}: {e}"),
        }
    }

    fn commit_extract(&mut self, editor: &mut Editor, active: LayerId, canvas: &mut Canvas, outer_base: bool, append_active: bool, status: &mut String) {
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let use_wand = self.wand_mask.is_some();
        let (w, h) = (r.width as usize, r.height as usize);
        let mask = if use_wand {
            let Some(m) = self.active_wand_mask() else {
                *status = "Extract to Layer: click an image with Magic Wand first".into();
                return;
            };
            m
        } else {
            let mut m = mask_from_rgba(&r.rgba, w, h, self.opts.threshold, self.opts.invert);
            for (slot, &c) in m.iter_mut().zip(&r.consumed) {
                if c {
                    *slot = false;
                }
            }
            m
        };
        let fill = self.fill_holes && !outer_base;
        let (punch_mask, paths) = if fill {
            let mut solid = fill_interior_holes(&mask, w, h, self.max_hole_px);
            // Pixels already extracted stay open, so a ring never covers a piece cut earlier.
            for (slot, &c) in solid.iter_mut().zip(&r.consumed) {
                if c {
                    *slot = false;
                }
            }
            let paths = trace_soft_mask(&solid, w, h, &TraceOptions { outer_only: false, ..self.opts });
            (solid, paths)
        } else if use_wand {
            (mask.clone(), self.trace_wand(outer_base))
        } else {
            (mask.clone(), self.trace(outer_base))
        };
        let (layer_name, color) = if outer_base {
            ("Layer — Shadow Base".to_owned(), Rgba::rgb(0x38, 0x38, 0x42))
        } else {
            let rgb = sample_average_rgb(&r.rgba, w, h, &mask).unwrap_or([0xD0, 0x30, 0x30]);
            let name = format!("Layer — {} #{:02X}{:02X}{:02X}", color_name(rgb), rgb[0], rgb[1], rgb[2]);
            (name, Rgba::rgb(rgb[0], rgb[1], rgb[2]))
        };
        let target = if append_active {
            ExtractTarget::Append(active)
        } else {
            match self.extract_target {
                TargetChoice::NewLayer => ExtractTarget::NewLayer,
                TargetChoice::ActiveLayer => ExtractTarget::Append(active),
                TargetChoice::MatchingColor => {
                    editor.layer_matching_color(color, MATCH_TOLERANCE).map_or(ExtractTarget::NewLayer, ExtractTarget::Append)
                }
            }
        };
        let opts = ExtractOptions { target, dilate_px: usize::from(self.dilate_extract), base: outer_base, punch: !outer_base };
        match editor.extract_with(id, &paths, (r.width, r.height), &punch_mask, &layer_name, color, opts) {
            Ok((layer, _)) => {
                let dest = editor.doc.layer(layer).map_or(layer_name.clone(), |l| l.name.clone());
                *status = format!("Extracted {} contour(s) to {dest}", paths.len());
                canvas.trace_preview.clear();
                canvas.clear_wand_overlay();
                self.clear_wand_selection();
                self.raster_sig = 0; // force reload with updated consumed_mask
                self.dirty = true;
                self.select_requested = true;
            }
            Err(e) => *status = format!("Extract to Layer: {e}"),
        }
    }

    fn image_utility_ui(&mut self, ui: &mut Ui, editor: &mut Editor, id: ObjectId, status: &mut String) {
        let has_consumed = matches!(editor.doc.find(id).map(|o| &o.kind), Some(ObjectKind::Image(img)) if img.consumed_mask.is_some());
        ui.horizontal_wrapped(|ui| {
            if has_consumed && ui.button("Reset Extracted Mask").clicked() {
                if let Err(e) = editor.reset_image_consumed_mask(id) {
                    *status = format!("Reset Extracted Mask: {e}");
                } else {
                    self.raster_sig = 0;
                    self.dirty = true;
                    *status = "Restored all extracted pixels on source image".into();
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Knockout White Background")
                .on_hover_text("Make the outer near-white background transparent so it never covers the mat or layers beneath")
                .clicked()
            {
                self.knockout(editor, id, Some(status));
            }
            ui.checkbox(&mut self.auto_knockout, "Auto").on_hover_text("Knock out the outer white background as soon as an image is picked");
        });
        labeled_slider(ui, "White tolerance", egui::Slider::new(&mut self.knockout_tolerance, 0..=80));
    }

    /// The Image Effects panel: interactive crop and non-destructive color adjustments of the
    /// selected image. The original pixels, the extracted mask and the vector layers are never touched.
    pub fn effects_ui(&mut self, ui: &mut Ui, editor: &mut Editor, canvas: &mut Canvas, status: &mut String) {
        let Some(id) = canvas.crop_image.or_else(|| Self::target(editor)) else {
            ui.weak("Select a placed image to crop it or adjust its colors.");
            return;
        };
        let Some((has_crop, mut adj, size_px)) = (match editor.doc.find(id).map(|o| &o.kind) {
            Some(ObjectKind::Image(img)) => Some((img.crop_rect.is_some(), img.adjustments, (f64::from(img.width_px), f64::from(img.height_px)))),
            _ => None,
        }) else {
            ui.weak("Select a placed image to crop it or adjust its colors.");
            return;
        };
        let cropping = canvas.crop_image == Some(id);

        ui.label("Crop");
        ui.horizontal_wrapped(|ui| {
            if cropping {
                if ui.button("Apply Crop").on_hover_text("Keep the rectangle (Enter). One undo step.").clicked() {
                    *status = match canvas.apply_crop(editor) {
                        Ok(true) => "Image crop applied".into(),
                        Ok(false) => "Crop unchanged".into(),
                        Err(e) => format!("Crop Image: {e}"),
                    };
                }
                if ui.button("Cancel").on_hover_text("Discard the rectangle (Esc)").clicked() {
                    canvas.cancel_crop();
                    *status = "Crop cancelled".into();
                }
            } else if ui
                .button("Crop Image")
                .on_hover_text("Drag a rectangle on the image, then adjust its corners and edges")
                .clicked()
            {
                canvas.begin_crop(editor, id);
                *status = "Drag on the image to draw a crop rectangle; drag the amber handles to adjust. Enter applies, Esc cancels".into();
            }
            if ui.add_enabled(has_crop, egui::Button::new("Reset Crop")).on_hover_text("Show the whole image again").clicked() {
                match editor.set_image_crop(id, None) {
                    Ok(()) => *status = "Image crop reset".into(),
                    Err(e) => *status = format!("Reset Crop: {e}"),
                }
                if cropping {
                    canvas.begin_crop(editor, id);
                }
            }
        });
        if let Some([u0, v0, u1, v1]) = canvas.pending_crop() {
            ui.weak(format!(
                "Crop {} × {} px. Drag on the image for a new rectangle, or drag a corner or edge handle. Enter applies, Esc cancels.",
                ((u1 - u0) * size_px.0).round(),
                ((v1 - v0) * size_px.1).round()
            ));
        }

        ui.separator();
        ui.label("Color");
        let range = -ss_geom::adjust::ADJUST_RANGE..=ss_geom::adjust::ADJUST_RANGE;
        let responses = [
            labeled_slider(ui, "Saturation", egui::Slider::new(&mut adj.saturation, range.clone())),
            labeled_slider(ui, "Contrast", egui::Slider::new(&mut adj.contrast, range.clone())),
            labeled_slider(ui, "Brightness", egui::Slider::new(&mut adj.brightness, range)),
        ];
        if responses.iter().any(egui::Response::changed) {
            if self.adjust_before.is_none() {
                self.adjust_before = Some(editor.doc.clone());
            }
            editor.set_image_adjustments_live(id, adj);
        }
        let pointer_down = ui.input(|i| i.pointer.any_down());
        let settled = responses.iter().any(|r| r.drag_stopped() || r.lost_focus())
            || (!pointer_down && !responses.iter().any(|r| r.dragged() || r.has_focus()));
        if settled && let Some(before) = self.adjust_before.take() {
            let was = match before.find(id).map(|o| &o.kind) {
                Some(ObjectKind::Image(img)) => img.adjustments,
                _ => adj,
            };
            if was != adj.clamped() {
                editor.commit_edit("Image Adjustments", before);
            }
        }
        let identity = adj.is_identity();
        if ui
            .add_enabled(!identity, egui::Button::new("Reset Adjustments"))
            .on_hover_text("Back to the original colors. Adjustments change what the canvas, Magic Wand and tracer see; the image data itself is untouched.")
            .clicked()
        {
            if let Some(before) = self.adjust_before.take() {
                editor.commit_edit("Image Adjustments", before);
            }
            match editor.reset_image_adjustments(id) {
                Ok(()) => *status = "Image adjustments reset".into(),
                Err(e) => *status = format!("Reset Adjustments: {e}"),
            }
        }

        if self.source == Some(id) && self.ensure_raster(editor, id) {
            self.refresh_stale_preview(ui.ctx(), editor, canvas);
        }
    }

    /// Tool Options for the Magic Wand: only how a click selects. Everything shared with Auto-Trace
    /// (smoothing, extraction, knockout, tracing) lives once in the Auto-Trace & Magic Wand panel.
    pub fn wand_ui(&mut self, ui: &mut Ui, editor: &Editor, canvas: &mut Canvas) {
        let mut changed = false;
        let mut reselect = false;
        reselect |= labeled_slider(ui, "Tolerance", egui::Slider::new(&mut self.wand_opts.tolerance, 0.0..=100.0)).changed();
        let tip = "Eyedropper: click a color on the image to select everything close to it";
        if ui.selectable_label(self.eyedropper_armed, "Eyedropper").on_hover_text(tip).clicked() {
            self.eyedropper_armed = !self.eyedropper_armed;
        }
        if self.eyedropper_armed {
            ui.weak("Click the image to pick the target color.");
        }
        if let Some(c) = self.wand_reference_color() {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 3.0, egui::Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]));
                ui.label(format!("Target {}", hex_color(c)));
            });
        }
        egui::ComboBox::from_id_salt("wand-sample").selected_text(self.wand_opts.sample.label()).show_ui(ui, |ui| {
            for s in WandSample::ALL {
                reselect |= ui.selectable_value(&mut self.wand_opts.sample, s, s.label()).changed();
            }
        });
        reselect |= ui.checkbox(&mut self.wand_opts.contiguous, "Contiguous (flood fill)").changed();
        changed |= ui.checkbox(&mut self.wand_invert, "Invert Selection").changed();
        if reselect && !self.wand_seeds.is_empty() {
            self.recompute_wand_mask();
        }
        changed |= reselect;
        if ui.button("Clear Selection").clicked() {
            self.clear_wand_selection();
            canvas.clear_wand_overlay();
            canvas.trace_preview.clear();
            self.contours = 0;
        }
        if changed && self.wand_mask.is_some() {
            self.update_wand_preview(ui.ctx(), editor, canvas);
        }
        ui.weak("Shift+click adds · Alt+click subtracts");
    }

    /// The selected image, if exactly one placed image is selected.
    fn target(editor: &Editor) -> Option<ObjectId> {
        let [id] = editor.selection.as_slice() else { return None };
        matches!(editor.doc.find(*id)?.kind, ObjectKind::Image(_)).then_some(*id)
    }

    fn update_preview(&mut self, editor: &Editor, canvas: &mut Canvas) {
        canvas.trace_preview.clear();
        self.contours = 0;
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let Some(m) = editor.trace_transform(id, (r.width, r.height)) else { return };
        let paths = self.trace(self.preview_outer);
        self.contours = paths.len();
        canvas.trace_preview = paths
            .iter()
            .flat_map(|p| flatten(&ops::transformed(p, m), 0.05))
            .map(|l| l.points)
            .collect();
    }

    fn commit(&mut self, editor: &mut Editor, layer: LayerId, canvas: &mut Canvas, outer_only: bool, status: &mut String) {
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let paths = self.trace(outer_only);
        let name = if outer_only { "Trace Outer Edge" } else { "Trace" };
        match editor.add_trace(id, layer, &paths, (r.width, r.height), name) {
            Ok(_) => {
                *status = format!("{name}: placed {} contour(s) on the active layer", paths.len());
                canvas.trace_preview.clear();
                // The new cut path is selected now; the preview returns when the image is selected again.
                self.source = None;
            }
            Err(e) => *status = format!("{name}: {e}"),
        }
    }

    /// The single panel shared by Auto-Trace (threshold) and the Magic Wand (color selection).
    pub fn ui(&mut self, ui: &mut Ui, editor: &mut Editor, layer: LayerId, canvas: &mut Canvas, status: &mut String) {
        let Some(id) = Self::target(editor) else {
            ui.weak("Select one placed image, or click one with the Magic Wand (W).");
            if self.source.take().is_some() || !canvas.trace_preview.is_empty() {
                canvas.trace_preview.clear();
                self.raster = None;
                self.contours = 0;
            }
            return;
        };
        if !self.prepare(editor, id) {
            ui.weak("This image could not be read for tracing.");
            return;
        }
        self.refresh_stale_preview(ui.ctx(), editor, canvas);
        self.image_utility_ui(ui, editor, id, status);
        ui.separator();

        let use_wand = self.wand_mask.is_some();
        let mut changed = false;
        if use_wand {
            let n = self.active_wand_mask().map_or(0, |m| m.iter().filter(|&&b| b).count());
            ui.label(format!("Source: Magic Wand selection ({n} px, {} contour(s))", self.contours));
        } else {
            ui.label("Source: image threshold. Opaque images trace their dark areas; images with transparency trace their opaque shape.");
            changed |= labeled_slider(ui, "Threshold", egui::Slider::new(&mut self.opts.threshold, 1..=254)).changed();
            changed |= ui
                .add(egui::DragValue::new(&mut self.opts.min_area_px).range(0.0..=10_000.0).speed(0.5).prefix("Ignore specks under ").suffix(" px²"))
                .changed();
            changed |= ui.checkbox(&mut self.opts.invert, "Invert (trace the light areas)").changed();
        }
        changed |= labeled_slider(ui, "Image smoothing (Scale)", egui::Slider::new(&mut self.opts.blur_sigma, 0.0..=4.0))
            .on_hover_text("Gaussian pre-smoothing (px) before contour extraction to clean low-res/JPEG noise")
            .changed();
        changed |= labeled_slider(ui, "Corner smoothing", egui::Slider::new(&mut self.opts.smoothing, 0.0..=1.0)).changed();
        ui.horizontal_wrapped(|ui| {
            if !use_wand {
                changed |= ui.checkbox(&mut self.live_preview, "Preview").changed();
            }
            changed |= ui.selectable_value(&mut self.preview_outer, false, "All lines").changed();
            changed |= ui.selectable_value(&mut self.preview_outer, true, "Outer edge").changed();
        });
        if use_wand {
            if changed {
                self.update_wand_preview(ui.ctx(), editor, canvas);
            }
        } else if changed || self.dirty {
            self.dirty = false;
            if self.live_preview {
                self.update_preview(editor, canvas);
            } else {
                canvas.trace_preview.clear();
                self.contours = 0;
            }
        }
        if !use_wand && self.live_preview {
            ui.weak(format!("{} contour(s) in the preview", self.contours));
        }

        ui.separator();
        ui.label("Paper layers");
        egui::ComboBox::from_id_salt("extract-target").selected_text(self.extract_target.label()).show_ui(ui, |ui| {
            for t in [TargetChoice::NewLayer, TargetChoice::ActiveLayer, TargetChoice::MatchingColor] {
                ui.selectable_value(&mut self.extract_target, t, t.label());
            }
        });
        ui.checkbox(&mut self.dilate_extract, "Dilate mask (1 px) on Extract");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.fill_holes, "Fill interior holes")
                .on_hover_text("Close pinholes inside each extracted piece. Holes larger than Max hole stay as cut-outs. Uncheck to keep every hole.");
            ui.add_enabled(
                self.fill_holes,
                egui::DragValue::new(&mut self.max_hole_px).range(0..=100_000).speed(2.0).prefix("Max hole (px) ").suffix(" px"),
            )
            .on_hover_text("Largest enclosed gap, in traced-image pixels, that is still filled. Bigger regions such as eyes, mouths or an outline ring stay hollow.");
        });
        let shift = ui.input(|i| i.modifiers.shift);
        let can_extract = !use_wand || self.wand_mask.is_some();
        ui.add_enabled_ui(can_extract, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button("Extract to Layer")
                    .on_hover_text("Fill the pieces with their sampled color as a paper layer and punch them out of the image. Shift+click appends to the active layer.")
                    .clicked()
                {
                    self.commit_extract(editor, layer, canvas, false, shift, status);
                }
                if ui
                    .button("Extract Outer Base Layer")
                    .on_hover_text("Create a solid shadowbox backing layer from the outer silhouette, under the other layers. The source image is left untouched.")
                    .clicked()
                {
                    self.commit_extract(editor, layer, canvas, true, shift, status);
                }
            });
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui.button("Trace").on_hover_text("Create every cut line shown in the preview").clicked() {
                if use_wand {
                    self.commit_wand(editor, layer, canvas, false, status);
                } else {
                    self.commit(editor, layer, canvas, false, status);
                }
            }
            if ui.button("Trace Outer Edge").on_hover_text("Create only the outermost cut lines").clicked() {
                if use_wand {
                    self.commit_wand(editor, layer, canvas, true, status);
                } else {
                    self.commit(editor, layer, canvas, true, status);
                }
            }
            if ui
                .button("Trace & Detach")
                .on_hover_text("Create the outer cut line and remove the exterior background from the image")
                .clicked()
            {
                self.commit_detach(editor, layer, canvas, use_wand, status);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::decode_image;
    use ss_doc::{Document, ImageAdjustments, Object};
    use ss_geom::{Point, Shape};

    const RED: [u8; 4] = [210, 30, 30, 255];
    const BLUE: [u8; 4] = [20, 60, 200, 255];

    /// 24×24 px white page: red square (4..10) with an enclosed white 2×2 core, blue square (14..20).
    fn catalog() -> (Editor, ObjectId) {
        let mut rgba = vec![255u8; 24 * 24 * 4];
        let mut paint = |x0: usize, x1: usize, c: [u8; 4]| {
            for y in x0..x1 {
                for x in x0..x1 {
                    rgba[(y * 24 + x) * 4..][..4].copy_from_slice(&c);
                }
            }
        };
        paint(4, 10, RED);
        paint(14, 20, BLUE);
        for y in 6..8 {
            for x in 6..8 {
                rgba[(y * 24 + x) * 4..][..4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let png = encode_png(rgba, 24, 24).unwrap();
        let img = ImageData::from_png(png, ss_geom::Rect::new(0.0, 0.0, 24.0, 24.0)).unwrap();
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        // A vector shape that already sits under the image on the mat.
        ed.add(Object::path("Under", layer, ss_geom::Rect::new(0.0, 0.0, 24.0, 24.0).to_path(0.0)));
        let id = ed.add(Object::image("Catalog", layer, img));
        ed.select_only(id);
        (ed, id)
    }

    /// 24×24 px: left half golden yellow, right half a slightly shaded chalk yellow.
    fn shaded_halves() -> (Editor, ObjectId) {
        let rgba: Vec<u8> = (0..24 * 24).flat_map(|i| if i % 24 < 12 { [245, 205, 80, 255] } else { [232, 192, 76, 255] }).collect();
        let png = encode_png(rgba, 24, 24).unwrap();
        let img = ImageData::from_png(png, ss_geom::Rect::new(0.0, 0.0, 24.0, 24.0)).unwrap();
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        let id = ed.add(Object::image("Shaded", layer, img));
        ed.select_only(id);
        (ed, id)
    }

    fn wand_count(panel: &TracePanel) -> usize {
        panel.active_wand_mask().map_or(0, |m| m.iter().filter(|&&b| b).count())
    }

    #[test]
    fn changing_tolerance_re_evaluates_every_click_without_losing_the_selection() {
        let (mut ed, _) = shaded_halves();
        let ctx = egui::Context::default();
        let mut canvas = Canvas::default();
        let mut panel = TracePanel::default();
        panel.wand_opts.tolerance = 2.0;
        let mut status = String::new();
        panel.handle_wand_click(&ctx, Point::new(2.0, 2.0), false, false, &mut ed, &mut canvas, &mut status);
        assert_eq!(wand_count(&panel), 12 * 24, "{status}");

        // Shift+click on the other half: both halves are now selected through two recorded clicks.
        panel.handle_wand_click(&ctx, Point::new(20.0, 2.0), true, false, &mut ed, &mut canvas, &mut status);
        assert_eq!(wand_count(&panel), 24 * 24);
        assert_eq!(panel.wand_seeds.len(), 2);

        // A plain click starts over, then loosening the tolerance grows the same selection live.
        panel.handle_wand_click(&ctx, Point::new(2.0, 2.0), false, false, &mut ed, &mut canvas, &mut status);
        assert_eq!(panel.wand_seeds.len(), 1);
        assert_eq!(wand_count(&panel), 12 * 24);
        panel.wand_opts.tolerance = 8.0;
        panel.recompute_wand_mask();
        assert_eq!(wand_count(&panel), 24 * 24, "chalk shade joins at the looser tolerance");
        panel.wand_opts.tolerance = 2.0;
        panel.recompute_wand_mask();
        assert_eq!(wand_count(&panel), 12 * 24, "and leaves again when tightened");

        panel.clear_wand_selection();
        assert!(!panel.has_wand_selection() && panel.wand_seeds.is_empty());
    }

    #[test]
    fn eyedropper_fixes_the_target_color_for_the_next_click_only() {
        let (mut ed, _) = catalog();
        let ctx = egui::Context::default();
        let mut canvas = Canvas::default();
        let mut panel = TracePanel::default();
        let mut status = String::new();

        panel.handle_wand_click(&ctx, Point::new(5.0, 5.0), false, false, &mut ed, &mut canvas, &mut status);
        assert_eq!(panel.wand_seeds[0].picked, None);
        assert_eq!(panel.wand_reference_color(), Some(RED), "the swatch shows the clicked color");

        panel.eyedropper_armed = true;
        panel.handle_wand_click(&ctx, Point::new(15.0, 15.0), false, false, &mut ed, &mut canvas, &mut status);
        assert!(!panel.eyedropper_armed, "the eyedropper is one-shot");
        assert_eq!(panel.wand_seeds[0].picked, Some(BLUE));
        assert_eq!(panel.wand_reference_color(), Some(BLUE));
        assert_eq!(wand_count(&panel), 36);
        assert!(status.contains("#143CC8"), "{status}");

        // The picked color is fixed: the global selection follows it, not the seed pixel.
        panel.wand_opts.contiguous = false;
        panel.recompute_wand_mask();
        assert_eq!(wand_count(&panel), 36);
        panel.wand_opts.tolerance = 100.0;
        panel.recompute_wand_mask();
        assert_eq!(wand_count(&panel), 24 * 24);
    }

    #[test]
    fn wand_clicks_are_forgotten_with_the_selection() {
        let (mut ed, _) = catalog();
        let ctx = egui::Context::default();
        let mut canvas = Canvas::default();
        let mut panel = TracePanel::default();
        let mut status = String::new();
        panel.handle_wand_click(&ctx, Point::new(5.0, 5.0), false, false, &mut ed, &mut canvas, &mut status);
        assert_eq!(panel.wand_seeds.len(), 1);
        panel.reset();
        assert!(panel.wand_seeds.is_empty() && !panel.has_wand_selection());
        // Alt+click with nothing selected behaves like a fresh click rather than a no-op.
        panel.handle_wand_click(&ctx, Point::new(5.0, 5.0), false, true, &mut ed, &mut canvas, &mut status);
        assert!(panel.has_wand_selection());
        assert_eq!(panel.wand_seeds[0].mode, WandMode::Replace);
    }

    fn alpha_at(ed: &Editor, id: ObjectId, x: usize, y: usize) -> u8 {
        let Some(ObjectKind::Image(img)) = ed.doc.find(id).map(|o| &o.kind) else { panic!("not an image") };
        decode_image(img).unwrap().pixels[y * 24 + x].a()
    }

    #[test]
    fn knockout_makes_only_the_exterior_white_transparent() {
        let (mut ed, id) = catalog();
        assert_eq!(alpha_at(&ed, id, 0, 0), 255, "opaque white page before knockout");
        let mut panel = TracePanel::default();
        assert!(panel.knockout(&mut ed, id, None));
        assert_eq!(alpha_at(&ed, id, 0, 0), 0);
        assert_eq!(alpha_at(&ed, id, 23, 12), 0);
        assert_eq!(alpha_at(&ed, id, 5, 5), 255, "artwork stays");
        assert_eq!(alpha_at(&ed, id, 6, 6), 255, "enclosed white stays");
        assert_eq!(alpha_at(&ed, id, 12, 12), 0, "white between pieces is exterior");
        // Nothing left to remove the second time.
        assert!(!panel.knockout(&mut ed, id, None));
        ed.undo();
        assert_eq!(alpha_at(&ed, id, 0, 0), 255);
    }

    #[test]
    fn auto_knockout_runs_once_per_image_and_respects_undo() {
        let (mut ed, id) = catalog();
        let mut panel = TracePanel::default();
        assert!(panel.prepare(&mut ed, id));
        assert_eq!(alpha_at(&ed, id, 0, 0), 255, "off by default");

        panel.auto_knockout = true;
        assert!(panel.prepare(&mut ed, id));
        assert_eq!(alpha_at(&ed, id, 0, 0), 0);
        ed.undo();
        assert!(panel.prepare(&mut ed, id));
        assert_eq!(alpha_at(&ed, id, 0, 0), 255, "an undone automatic knockout is not redone");
    }

    #[test]
    fn extract_builds_filled_paper_layers_above_a_pinned_source() {
        let (mut ed, id) = catalog();
        let layer = ed.doc.default_layer();
        let ctx = egui::Context::default();
        let mut canvas = Canvas::default();
        let mut panel = TracePanel { auto_knockout: true, ..TracePanel::default() };
        let mut status = String::new();

        // Magic Wand click on the red square, then Extract to a new layer.
        panel.handle_wand_click(&ctx, Point::new(5.0, 5.0), false, false, &mut ed, &mut canvas, &mut status);
        assert!(panel.has_wand_selection(), "{status}");
        panel.commit_extract(&mut ed, layer, &mut canvas, false, false, &mut status);
        assert!(status.starts_with("Extracted"), "{status}");

        let red = ed.doc.objects.iter().find(|o| o.name.contains("Red")).expect("red paper shape");
        let fill = red.style.fill.expect("paper shapes are filled");
        assert_eq!(fill.a, 255, "opaque cardstock, not a ghost outline");
        assert!(fill.r > 150 && fill.g < 80 && fill.b < 80);
        assert!(red.style.stroke.r < fill.r && red.style.stroke_width_mm > 0.0, "thin darker cut outline");
        assert_ne!(red.layer, layer);
        assert_eq!(ed.doc.index_of(id), Some(0), "source image pinned below vector layers");
        assert!(ed.doc.index_of(red.id) > ed.doc.index_of(id));
        assert_eq!(alpha_at(&ed, id, 0, 0), 0, "auto-knockout hid the white page");
        assert_eq!(alpha_at(&ed, id, 5, 5), 0, "extracted pixels are punched out");
        assert_eq!(alpha_at(&ed, id, 15, 15), 255, "other colors remain");
        let layers_after_red = ed.doc.layers.len();

        // Shift+Extract appends the blue piece to the active layer instead of adding one.
        panel.handle_wand_click(&ctx, Point::new(15.0, 15.0), false, false, &mut ed, &mut canvas, &mut status);
        panel.commit_extract(&mut ed, layer, &mut canvas, false, true, &mut status);
        assert_eq!(ed.doc.layers.len(), layers_after_red);
        let blue = ed.doc.objects.iter().find(|o| o.name.contains("Blue")).expect("blue paper shape");
        assert_eq!(blue.layer, layer);
        assert!(blue.style.fill.is_some_and(|c| c.b > 150));
        assert_eq!(ed.doc.index_of(id), Some(0));
    }

    fn subpath_count(ed: &Editor, name_part: &str) -> usize {
        let o = ed.doc.objects.iter().find(|o| o.name.contains(name_part)).expect("extracted shape");
        let ObjectKind::Path { path, .. } = &o.kind else { panic!("not a path") };
        ops::subpaths(path).len()
    }

    #[test]
    fn fill_interior_holes_makes_solid_pieces_and_off_keeps_the_ring() {
        let ctx = egui::Context::default();
        for (fill, subpaths, core_alpha) in [(true, 1, 0), (false, 2, 255)] {
            let (mut ed, id) = catalog();
            let layer = ed.doc.default_layer();
            let mut canvas = Canvas::default();
            let mut panel = TracePanel { fill_holes: fill, dilate_extract: false, opts: TraceOptions { min_area_px: 0.0, ..TraceOptions::default() }, ..TracePanel::default() };
            let mut status = String::new();
            panel.handle_wand_click(&ctx, Point::new(5.0, 5.0), false, false, &mut ed, &mut canvas, &mut status);
            panel.commit_extract(&mut ed, layer, &mut canvas, false, false, &mut status);
            assert!(status.starts_with("Extracted"), "{status}");
            assert_eq!(subpath_count(&ed, "Red"), subpaths, "fill_holes = {fill}");
            assert_eq!(alpha_at(&ed, id, 6, 6), core_alpha, "fill_holes = {fill}");
            assert_eq!(alpha_at(&ed, id, 5, 5), 0);
            assert!(panel.take_select_request(), "extraction hands over to the Select tool");
            assert!(!panel.take_select_request());
            assert_eq!(ed.selection.len(), 1);
            assert_ne!(ed.selection[0], id, "the new shape is selected, not the source image");
        }
    }

    #[test]
    fn fill_interior_holes_is_off_by_default() {
        assert!(!TracePanel::default().fill_holes);
    }

    #[test]
    fn max_hole_limit_keeps_large_holes_hollow_while_filling_small_ones() {
        let ctx = egui::Context::default();
        // The red square's enclosed white core is 4 px: filled at limit 4, kept hollow at limit 3.
        for (limit, subpaths, core_alpha) in [(4, 1, 0), (3, 2, 255)] {
            let (mut ed, id) = catalog();
            let layer = ed.doc.default_layer();
            let mut canvas = Canvas::default();
            let mut panel = TracePanel { fill_holes: true, max_hole_px: limit, dilate_extract: false, opts: TraceOptions { min_area_px: 0.0, ..TraceOptions::default() }, ..TracePanel::default() };
            let mut status = String::new();
            panel.handle_wand_click(&ctx, Point::new(5.0, 5.0), false, false, &mut ed, &mut canvas, &mut status);
            panel.commit_extract(&mut ed, layer, &mut canvas, false, false, &mut status);
            assert!(status.starts_with("Extracted"), "{status}");
            assert_eq!(subpath_count(&ed, "Red"), subpaths, "max hole = {limit}");
            assert_eq!(alpha_at(&ed, id, 6, 6), core_alpha, "max hole = {limit}");
        }
    }

    #[test]
    fn outer_base_leaves_the_source_image_whole() {
        let (mut ed, id) = catalog();
        let layer = ed.doc.default_layer();
        let mut canvas = Canvas::default();
        let mut panel = TracePanel { auto_knockout: true, ..TracePanel::default() };
        let mut status = String::new();
        assert!(panel.prepare(&mut ed, id));
        panel.commit_extract(&mut ed, layer, &mut canvas, true, false, &mut status);
        assert!(status.starts_with("Extracted"), "{status}");
        let base = ed.doc.objects.iter().find(|o| o.name.contains("Shadow Base")).expect("base layer shape");
        assert!(ed.doc.index_of(base.id) > ed.doc.index_of(id));
        for (x, y) in [(5, 5), (6, 6), (15, 15)] {
            assert_eq!(alpha_at(&ed, id, x, y), 255, "pixel {x},{y} must survive");
        }
        assert!(panel.take_select_request());
    }

    #[test]
    fn moving_the_image_refreshes_the_trace_preview_raster() {
        let (mut ed, id) = catalog();
        let mut panel = TracePanel::default();
        assert!(panel.prepare(&mut ed, id));
        panel.dirty = false;
        assert!(panel.prepare(&mut ed, id));
        assert!(!panel.dirty, "an unchanged image keeps its preview");
        ed.doc.find_mut(id).unwrap().transform = ss_geom::Affine::translate((10.0, 0.0));
        assert!(panel.prepare(&mut ed, id));
        assert!(panel.dirty, "a moved image must redraw the pink preview");
    }

    fn consumed_count(panel: &TracePanel) -> usize {
        panel.raster.as_ref().map_or(0, |r| r.consumed.iter().filter(|&&c| c).count())
    }

    #[test]
    fn color_adjustments_reload_the_raster_and_keep_the_wand_clicks() {
        let (mut ed, id) = catalog();
        let ctx = egui::Context::default();
        let mut canvas = Canvas::default();
        let mut panel = TracePanel::default();
        let mut status = String::new();
        panel.handle_wand_click(&ctx, Point::new(5.0, 5.0), false, false, &mut ed, &mut canvas, &mut status);
        let red_only = wand_count(&panel);
        let original_len = match ed.doc.find(id).map(|o| &o.kind) {
            Some(ObjectKind::Image(img)) => img.encoded.len(),
            _ => panic!("image"),
        };
        assert_eq!(red_only, 32, "the red ring without its white core: {status}");
        assert_eq!(panel.raster.as_ref().unwrap().rgba[(5 * 24 + 5) * 4..][..4], RED);

        // Contrast -100 flattens every color to one gray, so the same click now fills the page.
        ed.set_image_adjustments(id, ImageAdjustments { contrast: -100.0, ..ImageAdjustments::default() }).unwrap();
        panel.sync_adjustments(&ctx, &ed, &mut canvas);
        assert_eq!(panel.wand_seeds.len(), 1, "the click is kept, not cleared");
        assert_eq!(wand_count(&panel), 24 * 24);
        assert!(panel.has_wand_selection());
        let r = panel.raster.as_ref().unwrap();
        assert_eq!(r.rgba[(5 * 24 + 5) * 4..][..4], r.rgba[..4], "the tracer sees the adjusted pixels");
        let Some(ObjectKind::Image(img)) = ed.doc.find(id).map(|o| &o.kind) else { panic!("image") };
        let shown = decode_image(img).unwrap();
        assert_eq!(shown.pixels[5 * 24 + 5], shown.pixels[0], "so does the canvas texture");
        assert_eq!(img.encoded.len(), original_len, "the stored image data is never rewritten");

        // Undo brings the original colors and the original selection straight back.
        ed.undo();
        panel.sync_adjustments(&ctx, &ed, &mut canvas);
        assert_eq!(wand_count(&panel), red_only);
        assert_eq!(panel.raster.as_ref().unwrap().rgba[(5 * 24 + 5) * 4..][..4], RED);
        ed.redo();
        panel.sync_adjustments(&ctx, &ed, &mut canvas);
        assert_eq!(wand_count(&panel), 24 * 24);

        // Moving the image is not a color change: that still starts a fresh selection.
        ed.doc.find_mut(id).unwrap().transform = ss_geom::Affine::translate((10.0, 0.0));
        assert!(panel.prepare(&mut ed, id));
        assert!(panel.wand_seeds.is_empty());
    }

    #[test]
    fn adjustments_crop_and_extraction_stay_aligned_through_undo_redo() {
        let (mut ed, id) = catalog();
        let layer = ed.doc.default_layer();
        let ctx = egui::Context::default();
        let mut canvas = Canvas::default();
        let mut panel = TracePanel { dilate_extract: false, ..TracePanel::default() };
        let mut status = String::new();
        let adj = ImageAdjustments { saturation: -30.0, contrast: 10.0, brightness: 0.0 };
        ed.set_image_adjustments(id, adj).unwrap();
        ed.set_image_crop(id, Some([0.0, 0.0, 0.5, 0.5])).unwrap();
        assert!(panel.prepare(&mut ed, id));
        assert_eq!((panel.raster.as_ref().unwrap().width, panel.raster.as_ref().unwrap().height), (12, 12), "the crop shapes the raster");

        panel.handle_wand_click(&ctx, Point::new(5.0, 5.0), false, false, &mut ed, &mut canvas, &mut status);
        assert!(panel.has_wand_selection(), "{status}");
        panel.commit_extract(&mut ed, layer, &mut canvas, false, false, &mut status);
        assert!(status.starts_with("Extracted"), "{status}");
        assert!(panel.prepare(&mut ed, id));
        let extracted = consumed_count(&panel);
        assert!(extracted >= 32, "the red ring is punched out of the cropped raster ({extracted})");
        let r = panel.raster.as_ref().unwrap();
        assert!(r.consumed.iter().zip(r.rgba.chunks(4)).all(|(&c, px)| !c || px[3] == 0), "consumed pixels are transparent");
        let Some(ObjectKind::Image(img)) = ed.doc.find(id).map(|o| &o.kind) else { panic!("image") };
        assert_eq!((img.adjustments, img.crop_rect), (adj, Some([0.0, 0.0, 0.5, 0.5])));
        assert_eq!(img.consumed_mask.as_ref().map(Vec::len), Some(24 * 24));
        assert_eq!(alpha_at(&ed, id, 5, 5), 0, "the canvas texture punches the same pixels");

        // Changing the colors later leaves the extracted pixels exactly where they were.
        ed.set_image_adjustments(id, ImageAdjustments { saturation: 50.0, ..adj }).unwrap();
        assert!(panel.prepare(&mut ed, id));
        assert_eq!(consumed_count(&panel), extracted);

        ed.undo();
        ed.undo();
        assert!(panel.prepare(&mut ed, id));
        assert_eq!(consumed_count(&panel), 0, "undoing the extraction restores its pixels");
        let Some(ObjectKind::Image(img)) = ed.doc.find(id).map(|o| &o.kind) else { panic!("image") };
        assert_eq!((img.adjustments, img.crop_rect), (adj, Some([0.0, 0.0, 0.5, 0.5])));
        assert_eq!(alpha_at(&ed, id, 5, 5), 255);

        ed.redo();
        ed.redo();
        assert!(panel.prepare(&mut ed, id));
        assert_eq!(consumed_count(&panel), extracted, "redo brings the same pixels back");
    }
    /// Runs each drawer's content inside the real drawer shell at a window of `screen_w` px and
    /// returns the names of drawers whose rows spill past the horizontal edges of the scroll area.
    fn drawers_overflowing(screen_w: f32) -> Vec<String> {
        use crate::app::{DRAWER_DEFAULT_WIDTH, show_drawer};
        use crate::shell::DockPanel;
        let mut bad = Vec::new();
        let panels = [
            DockPanel::PageSetup,
            DockPanel::Properties,
            DockPanel::ImageEffects,
            DockPanel::TraceWand,
            DockPanel::Replicate,
            DockPanel::Layers,
            DockPanel::ToolOptions,
        ];
        for panel in panels {
            let (mut ed, id) = catalog();
            let layer = ed.doc.default_layer();
            let mut active = layer;
            let mut canvas = Canvas::default();
            let mut tp = TracePanel::default();
            tp.wand_opts.tolerance = 20.0;
            let mut settings = ss_config::Settings::default();
            let mut mat = ss_doc::CuttingMat::default();
            let (mut actions, mut status) = (Vec::new(), String::new());
            let ctx = egui::Context::default();
            let mut worst: Option<(f32, f32)> = None;
            let mut drawer_w = 0.0;
            for _ in 0..3 {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(screen_w, 900.0))),
                    ..Default::default()
                };
                let out = ctx.run_ui(raw, |ui| {
                    show_drawer(ui, panel.label(), |ui| {
                        drawer_w = ui.max_rect().width();
                        match panel {
                            DockPanel::PageSetup => {
                                crate::panels::page(ui, &mut ed, &mut settings, &mut mat, &mut actions, &mut status);
                            }
                            DockPanel::Properties => {
                                let b = Some(ss_geom::Rect::new(0.0, 0.0, 24.0, 24.0));
                                crate::panels::properties(ui, &mut ed, b, ss_config::Units::Mm, &mut actions, &mut status);
                            }
                            DockPanel::ImageEffects => tp.effects_ui(ui, &mut ed, &mut canvas, &mut status),
                            DockPanel::TraceWand => {
                                tp.wand_ui(ui, &ed, &mut canvas);
                                ui.separator();
                                tp.ui(ui, &mut ed, layer, &mut canvas, &mut status);
                            }
                            DockPanel::Replicate => crate::panels::replicate(ui, &mut ed, ss_config::Units::Mm, &mut crate::panels::NestOptions::default(), &mut status),
                            DockPanel::Layers => crate::panels::layers(ui, &mut ed, &mut active),
                            DockPanel::ToolOptions => canvas.edit_points_ui(ui, &mut ed, &mut status),
                        }
                        let (used, clip) = (ui.min_rect(), ui.clip_rect());
                        worst = Some((clip.left() - used.left(), used.right() - clip.right()));
                    });
                });
                out.drop_without_applying_deltas();
            }
            let _ = id;
            assert!((drawer_w - (DRAWER_DEFAULT_WIDTH - 20.0)).abs() < 40.0, "{panel:?} drawer is {drawer_w} px wide at {screen_w}");
            if let Some((left, right)) = worst
                && (left > 0.5 || right > 0.5)
            {
                bad.push(format!("{} (left {left:.1}, right {right:.1})", panel.label()));
            }
        }
        bad
    }

    #[test]
    fn every_drawer_fits_inside_its_scroll_area_at_narrow_and_wide_windows() {
        for w in [1024.0, 1920.0] {
            let bad = drawers_overflowing(w);
            assert!(bad.is_empty(), "drawers overflow at {w} px: {bad:?}");
        }
    }
}
