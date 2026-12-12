//! Modify commands beyond weld/subtract/intersect (Subtract All, Crop, Divide), Simplify Path on
//! the whole selection, Match Style, text-on-path placement, guides and Nest Selected on Mat.
//! Each command is one undo step.

use ss_geom::boolean::{self, BoolOp};
use ss_geom::fit::FitOptions;
use ss_geom::nodes::NodePath;
use ss_geom::{Affine, BezPath, FillRule, Point, Polygon, Rect, Vec2, ops};

use crate::editor::{EditError, Editor};
use crate::model::*;

/// Gap left between objects that did not fit on the mat and are parked beside it, mm.
const PARK_GAP_MM: f64 = 10.0;

fn polys_to_path(polys: &[Polygon]) -> BezPath {
    boolean::polygons_to_path(polys, Some(FitOptions::default()))
}

/// The same object with `path` (page coordinates) as its geometry.
fn reshaped(o: &Object, path: BezPath) -> Object {
    let mut n = Object::path(o.name.clone(), o.layer, path);
    n.id = o.id;
    n.style = o.style.clone();
    n.cut = o.cut;
    n.visible = o.visible;
    n
}

/// Gives `o` and, for a group, every shape inside it `style`. Images keep theirs.
fn restyle(o: &mut Object, style: &Style) {
    match &mut o.kind {
        ObjectKind::Image(_) => {}
        ObjectKind::Group { children } => {
            o.style = style.clone();
            for c in children {
                restyle(c, style);
            }
        }
        _ => o.style = style.clone(),
    }
}

fn node_count(path: &BezPath) -> usize {
    NodePath::from_bez(path).subs.iter().map(|s| s.nodes.len()).sum()
}

impl Editor {
    /// Selected objects in z-order that can take part in a shape boolean (images cannot).
    fn shape_selection(&self) -> Vec<&Object> {
        self.selected().into_iter().filter(|o| !matches!(o.kind, ObjectKind::Image(_))).collect()
    }

    fn require_shapes(&self, n: usize) -> Result<Vec<(ObjectId, BezPath)>, EditError> {
        let shapes: Vec<(ObjectId, BezPath)> = self.shape_selection().iter().map(|o| (o.id, ops::combine(&o.page_paths()))).collect();
        match shapes.len() {
            0 if self.selection.is_empty() => Err(EditError::EmptySelection),
            k if k < n => Err(EditError::NeedMore(n)),
            _ => Ok(shapes),
        }
    }

    /// Subtract All: the frontmost selected shape cuts its outline out of every selected shape
    /// behind it and stays in place. Shapes that are cut away completely are removed. Returns how
    /// many shapes behind it changed.
    pub fn subtract_all(&mut self) -> Result<usize, EditError> {
        let shapes = self.require_shapes(2)?;
        let (top_id, top) = shapes.last().cloned().ok_or(EditError::EmptySelection)?;
        let tol = self.tolerance;
        let results: Vec<(ObjectId, BezPath)> = shapes[..shapes.len() - 1]
            .iter()
            .map(|(id, p)| (*id, polys_to_path(&boolean::subtract(p, std::slice::from_ref(&top), FillRule::EvenOdd, tol))))
            .collect();
        self.apply("Subtract All", |d, sel| {
            let mut changed = 0;
            for (id, path) in &results {
                let Some(i) = d.index_of(*id) else { continue };
                if path.elements().is_empty() {
                    d.objects.remove(i);
                } else {
                    d.objects[i] = reshaped(&d.objects[i], path.clone());
                }
                changed += 1;
            }
            sel.retain(|id| d.index_of(*id).is_some());
            if !sel.contains(&top_id) {
                sel.push(top_id);
            }
            Ok(changed)
        })
    }

    /// Crop: keeps only the parts of the shapes behind the frontmost selected shape that lie
    /// inside it. The frontmost shape is used up; shapes entirely outside it are removed.
    pub fn crop(&mut self) -> Result<usize, EditError> {
        let shapes = self.require_shapes(2)?;
        let (top_id, top) = shapes.last().cloned().ok_or(EditError::EmptySelection)?;
        let tol = self.tolerance;
        let results: Vec<(ObjectId, BezPath)> = shapes[..shapes.len() - 1]
            .iter()
            .map(|(id, p)| {
                let polys = boolean::boolean(std::slice::from_ref(p), std::slice::from_ref(&top), BoolOp::Intersect, FillRule::EvenOdd, tol);
                (*id, polys_to_path(&polys))
            })
            .collect();
        if results.iter().all(|(_, p)| p.elements().is_empty()) {
            return Err(EditError::NotApplicable("The front shape does not overlap anything behind it"));
        }
        self.apply("Crop", |d, sel| {
            sel.clear();
            for (id, path) in &results {
                let Some(i) = d.index_of(*id) else { continue };
                if path.elements().is_empty() {
                    d.objects.remove(i);
                } else {
                    d.objects[i] = reshaped(&d.objects[i], path.clone());
                    sel.push(*id);
                }
            }
            d.objects.retain(|o| o.id != top_id);
            Ok(sel.len())
        })
    }

    /// Divide: cuts the selected shapes along each other's outlines into pieces that do not
    /// overlap. Each piece takes the style of the frontmost shape that covered it. Returns the
    /// number of pieces.
    pub fn divide(&mut self) -> Result<usize, EditError> {
        let shapes = self.require_shapes(2)?;
        let paths: Vec<BezPath> = shapes.iter().map(|(_, p)| p.clone()).collect();
        let pieces = boolean::divide_all(&paths, self.tolerance);
        if pieces.is_empty() {
            return Err(EditError::EmptyResult);
        }
        let owners: Vec<Object> = shapes.iter().filter_map(|(id, _)| self.doc.find(*id).cloned()).collect();
        let ids: Vec<ObjectId> = shapes.iter().map(|(id, _)| *id).collect();
        self.apply("Divide", |d, sel| {
            let at = d.objects.iter().position(|o| ids.contains(&o.id)).ok_or(EditError::EmptySelection)?;
            d.objects.retain(|o| !ids.contains(&o.id));
            sel.clear();
            let mut made: Vec<Object> = Vec::with_capacity(pieces.len());
            for (owner, poly) in &pieces {
                let src = &owners[*owner];
                let mut o = reshaped(src, polys_to_path(std::slice::from_ref(poly)));
                o.id = uuid::Uuid::new_v4();
                sel.push(o.id);
                made.push(o);
            }
            let n = made.len();
            let at = at.min(d.objects.len());
            d.objects.splice(at..at, made);
            Ok(n)
        })
    }

    /// Node counts `(before, after)` that Simplify Path at `tolerance_mm` would give the selected
    /// paths, without changing anything.
    pub fn simplify_preview(&self, tolerance_mm: f64) -> Option<(usize, usize)> {
        let mut any = false;
        let (mut before, mut after) = (0, 0);
        for o in self.selected() {
            if let ObjectKind::Path { path, .. } = &o.kind {
                any = true;
                before += node_count(path);
                after += node_count(&ss_geom::nodes::simplify_path(path, tolerance_mm));
            }
        }
        any.then_some((before, after))
    }

    /// Simplify Path on every selected path: refits each outline with fewer points, keeping
    /// curves as curves and staying within `tolerance_mm` of the original. Returns the total
    /// `(before, after)` node counts.
    pub fn simplify_selected(&mut self, tolerance_mm: f64) -> Result<(usize, usize), EditError> {
        if self.selection.is_empty() {
            return Err(EditError::EmptySelection);
        }
        let mut edits = Vec::new();
        let (mut before, mut after) = (0, 0);
        for o in self.selected() {
            if let ObjectKind::Path { path, .. } = &o.kind {
                let simple = ss_geom::nodes::simplify_path(path, tolerance_mm);
                if simple.elements().is_empty() {
                    continue;
                }
                before += node_count(path);
                after += node_count(&simple);
                edits.push((o.id, simple));
            }
        }
        if edits.is_empty() {
            return Err(EditError::NotApplicable("Simplify Path needs at least one selected path"));
        }
        self.apply("Simplify Path", |d, _| {
            for (id, path) in edits {
                if let Some(ObjectKind::Path { path: p, .. }) = d.find_mut(id).map(|o| &mut o.kind) {
                    *p = SharedPath::new(path);
                }
            }
            Ok((before, after))
        })
    }

    /// Gives every selected object `style` (fill, line color and width, dashes) as one step.
    /// Returns how many objects were restyled; images have no style and are skipped.
    pub fn match_style(&mut self, style: &Style, exclude: Option<ObjectId>) -> Result<usize, EditError> {
        let targets: Vec<ObjectId> = self
            .selected()
            .iter()
            .filter(|o| Some(o.id) != exclude && !matches!(o.kind, ObjectKind::Image(_)))
            .map(|o| o.id)
            .collect();
        if targets.is_empty() {
            return Err(EditError::EmptySelection);
        }
        self.apply("Match Style", |d, _| {
            for id in &targets {
                if let Some(o) = d.find_mut(*id) {
                    restyle(o, style);
                }
            }
            Ok(targets.len())
        })
    }

    /// Replaces a text object's settings, outlines and placement in one step (used by Fit Text to
    /// Path, its options and Release from Path).
    pub fn set_text_layout(&mut self, id: ObjectId, label: &str, data: TextData, outlines: BezPath, transform: Affine) -> Result<(), EditError> {
        if !matches!(self.doc.find(id).map(|o| &o.kind), Some(ObjectKind::Text { .. })) {
            return Err(EditError::NotApplicable("the object is not a text object"));
        }
        self.apply(label, |d, _| {
            let o = d.find_mut(id).ok_or(EditError::EmptySelection)?;
            o.transform = transform;
            o.kind = ObjectKind::Text { data, outlines: SharedPath::new(outlines) };
            Ok(())
        })
    }

    /// The selected `(text, path)` pair Fit Text to Path works on: exactly one of each.
    pub fn text_path_pair(&self) -> Option<(ObjectId, ObjectId)> {
        let [a, b] = self.selected()[..] else { return None };
        match (&a.kind, &b.kind) {
            (ObjectKind::Text { .. }, ObjectKind::Path { .. }) => Some((a.id, b.id)),
            (ObjectKind::Path { .. }, ObjectKind::Text { .. }) => Some((b.id, a.id)),
            _ => None,
        }
    }

    /// Fit Text to Path before layout: the selected text's settings with the selected path's
    /// outline, in the text's own coordinates, as its baseline, plus the text's id and transform.
    /// Offsets and flip carry over when the text already sat on a path. The path is left alone.
    pub fn fit_text_to_path_data(&self) -> Result<(ObjectId, TextData, Affine), EditError> {
        let (tid, pid) = self.text_path_pair().ok_or(EditError::NotApplicable("Select one text object and one path"))?;
        let (text, path) = (self.doc.find(tid).ok_or(EditError::EmptySelection)?, self.doc.find(pid).ok_or(EditError::EmptySelection)?);
        if text.transform.determinant().abs() < 1e-12 {
            return Err(EditError::NotApplicable("the text is squashed flat"));
        }
        let ObjectKind::Text { data, .. } = &text.kind else { return Err(EditError::NotApplicable("the object is not a text object")) };
        let guide = ops::transformed(&ops::combine(&path.page_paths()), text.transform.inverse());
        let mut data = data.clone();
        data.path = Some(match &data.path {
            Some(old) => TextPath { guide: SharedPath::new(guide), ..old.clone() },
            None => TextPath::new(guide),
        });
        Ok((tid, data, text.transform))
    }

    pub fn add_guide(&mut self, guide: Guide) -> Result<(), EditError> {
        if !guide.position_mm.is_finite() {
            return Err(EditError::Invalid("guide position must be a number"));
        }
        self.apply("Add Guide", |d, _| {
            d.guides.push(guide);
            Ok(())
        })
    }

    /// Moves guide `index`, or removes it with `None`.
    pub fn set_guide(&mut self, index: usize, guide: Option<Guide>) -> Result<(), EditError> {
        if index >= self.doc.guides.len() {
            return Err(EditError::NotApplicable("no such guide"));
        }
        let label = if guide.is_some() { "Move Guide" } else { "Remove Guide" };
        self.apply(label, |d, _| {
            match guide {
                Some(g) => d.guides[index] = g,
                None => {
                    d.guides.remove(index);
                }
            }
            Ok(())
        })
    }

    pub fn clear_guides(&mut self) -> Result<(), EditError> {
        if self.doc.guides.is_empty() {
            return Err(EditError::NotApplicable("there are no guides"));
        }
        self.apply("Clear Guides", |d, _| {
            d.guides.clear();
            Ok(())
        })
    }

    /// The part of the page that can be cut: inside the cut border.
    pub fn nest_area(&self) -> Rect {
        let p = &self.doc.page;
        let m = p.margin_mm.clamp(0.0, p.width_mm.min(p.height_mm) / 2.0 - 0.5).max(0.0);
        Rect::new(m, m, p.width_mm - m, p.height_mm - m)
    }

    /// Nest Selected on Mat: packs the selected objects' bounding boxes inside the cut border,
    /// `padding_mm` apart and clear of registration marks, turning pieces by 90° when allowed
    /// and that helps. Objects that do not fit are parked in a column to the right of the page.
    /// Returns `(placed, selected)`.
    pub fn nest_selected(&mut self, padding_mm: f64, allow_rotate: bool) -> Result<(usize, usize), EditError> {
        let items: Vec<(ObjectId, Rect)> = self.selected().iter().filter(|o| !o.locked).filter_map(|o| Some((o.id, o.bounds()?))).collect();
        if items.is_empty() {
            return Err(EditError::EmptySelection);
        }
        let area = self.nest_area();
        let page = self.doc.page.clone();
        let obstacles = page.registration.map(|m| m.keep_out(&page, 0.0)).unwrap_or_default();
        let sizes: Vec<(f64, f64)> = items.iter().map(|(_, b)| (b.width(), b.height())).collect();
        let placements = ss_geom::nest::nest(&sizes, area, padding_mm, allow_rotate, &obstacles);
        let placed = placements.iter().filter(|p| p.is_some()).count();
        if placed == 0 {
            return Err(EditError::NotApplicable("None of the selected objects fit inside the cut border"));
        }
        let mut moves = Vec::with_capacity(items.len());
        let mut park_y = 0.0;
        for ((id, b), p) in items.iter().zip(&placements) {
            let m = match p {
                Some(p) if p.rotated => {
                    let c = b.center();
                    let turn = Affine::translate(c.to_vec2()) * Affine::rotate(std::f64::consts::FRAC_PI_2) * Affine::translate(-c.to_vec2());
                    let turned = Point::new(c.x - b.height() / 2.0, c.y - b.width() / 2.0);
                    Affine::translate(Vec2::new(p.x - turned.x, p.y - turned.y)) * turn
                }
                Some(p) => Affine::translate(Vec2::new(p.x - b.x0, p.y - b.y0)),
                None => {
                    let m = Affine::translate(Vec2::new(page.width_mm + PARK_GAP_MM - b.x0, park_y - b.y0));
                    park_y += b.height() + padding_mm.max(1.0);
                    m
                }
            };
            moves.push((*id, m));
        }
        self.apply("Nest", |d, _| {
            for (id, m) in moves {
                if let Some(o) = d.find_mut(id) {
                    o.transform = m * o.transform;
                }
            }
            Ok((placed, items.len()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_geom::Shape;

    fn square(ed: &mut Editor, x: f64, y: f64, s: f64) -> ObjectId {
        let l = ed.doc.default_layer();
        ed.add(Object::path("sq", l, Rect::new(x, y, x + s, y + s).to_path(0.0)))
    }

    fn area_of(ed: &Editor, id: ObjectId) -> f64 {
        ed.doc.find(id).unwrap().page_paths().iter().map(|p| p.area().abs()).sum()
    }

    #[test]
    fn subtract_all_cuts_every_shape_behind_the_front_one_and_keeps_it() {
        let mut ed = Editor::new(Document::default());
        let a = square(&mut ed, 0.0, 0.0, 10.0);
        let b = square(&mut ed, 20.0, 0.0, 10.0);
        let far = square(&mut ed, 100.0, 100.0, 10.0);
        let inside = square(&mut ed, 41.0, 1.0, 3.0);
        let top = ed.add(Object::path("cutter", ed.doc.default_layer(), Rect::new(5.0, -5.0, 45.0, 5.0).to_path(0.0)));
        ed.doc.find_mut(a).unwrap().style = Style::paper(Rgba::rgb(0, 200, 0));
        ed.selection = vec![top, a, b, far, inside];
        assert_eq!(ed.subtract_all(), Ok(4));
        assert!((area_of(&ed, a) - 75.0).abs() < 1e-6, "{}", area_of(&ed, a));
        assert!((area_of(&ed, b) - 50.0).abs() < 1e-6);
        assert!((area_of(&ed, far) - 100.0).abs() < 1e-6, "a shape the cutter misses is unchanged");
        assert!(ed.doc.find(inside).is_none(), "a shape cut away completely is removed");
        assert!((area_of(&ed, top) - 400.0).abs() < 1e-6, "the front shape stays");
        assert_eq!(ed.doc.find(a).unwrap().style.fill, Some(Rgba::rgb(0, 200, 0)), "pieces keep their own style");
        assert!(ed.selection.contains(&top) && ed.selection.contains(&a));
        assert_eq!(ed.undo().as_deref(), Some("Subtract All"));
        assert_eq!(ed.doc.objects.len(), 5);
        assert!((area_of(&ed, a) - 100.0).abs() < 1e-6);
        ed.select_only(a);
        assert_eq!(ed.subtract_all(), Err(EditError::NeedMore(2)));
    }

    #[test]
    fn crop_keeps_only_the_overlap_with_the_front_shape() {
        let mut ed = Editor::new(Document::default());
        let a = square(&mut ed, 0.0, 0.0, 10.0);
        let b = square(&mut ed, 8.0, 8.0, 10.0);
        let outside = square(&mut ed, 100.0, 0.0, 5.0);
        let top = square(&mut ed, 5.0, 5.0, 10.0);
        ed.selection = vec![a, b, outside, top];
        assert_eq!(ed.crop(), Ok(2));
        assert!((area_of(&ed, a) - 25.0).abs() < 1e-6);
        assert!((area_of(&ed, b) - 49.0).abs() < 1e-6);
        assert!(ed.doc.find(top).is_none() && ed.doc.find(outside).is_none());
        assert_eq!(ed.selection.len(), 2);
        assert_eq!(ed.undo().as_deref(), Some("Crop"));
        assert_eq!(ed.doc.objects.len(), 4);
        let miss = square(&mut ed, 200.0, 200.0, 5.0);
        ed.selection = vec![a, miss];
        assert!(ed.crop().is_err());
        assert_eq!(ed.history.undo_label(), Some("Add"), "a refused crop records nothing");
    }

    #[test]
    fn divide_splits_overlaps_into_separate_pieces_in_one_step() {
        let mut ed = Editor::new(Document::default());
        let a = square(&mut ed, 0.0, 0.0, 10.0);
        let b = square(&mut ed, 5.0, 5.0, 10.0);
        ed.doc.find_mut(b).unwrap().style = Style::paper(Rgba::rgb(10, 20, 200));
        let keep = square(&mut ed, 100.0, 0.0, 5.0);
        ed.selection = vec![a, b];
        assert_eq!(ed.divide(), Ok(3));
        assert_eq!(ed.doc.objects.len(), 4);
        let mut areas: Vec<f64> = ed.selection.iter().map(|id| area_of(&ed, *id)).collect();
        areas.sort_by(f64::total_cmp);
        assert!((areas[0] - 25.0).abs() < 1e-6 && (areas[1] - 75.0).abs() < 1e-6 && (areas[2] - 75.0).abs() < 1e-6, "{areas:?}");
        let blue = ed.selected().iter().filter(|o| o.style.fill == Some(Rgba::rgb(10, 20, 200))).count();
        assert_eq!(blue, 2, "the overlap takes the front shape's style");
        assert_eq!(ed.doc.objects.last().map(|o| o.id), Some(keep), "pieces stay where the shapes were in the stack");
        assert_eq!(ed.undo().as_deref(), Some("Divide"));
        assert_eq!(ed.doc.objects.len(), 3);
    }

    #[test]
    fn simplify_selected_previews_and_reduces_points_in_one_step() {
        let mut ed = Editor::new(Document::default());
        let l = ed.doc.default_layer();
        let circle = ss_geom::kurbo::Circle::new((50.0, 50.0), 20.0);
        let mut dense = BezPath::new();
        for i in 0..=200 {
            let a = std::f64::consts::TAU * i as f64 / 200.0;
            let p = circle.center + Vec2::new(a.cos(), a.sin()) * circle.radius;
            if i == 0 { dense.move_to(p) } else { dense.line_to(p) }
        }
        dense.close_path();
        let a = ed.add(Object::path("dense", l, dense.clone()));
        let b = ed.add(Object::path("dense2", l, ops::transformed(&dense, Affine::translate((100.0, 0.0)))));
        ed.selection = vec![a, b];
        let (before, after) = ed.simplify_preview(0.05).unwrap();
        assert!(before >= 400 && after < before / 10, "{before} → {after}");
        let coarse = ed.simplify_preview(0.5).unwrap().1;
        assert!(coarse <= after, "a larger tolerance never keeps more points");
        assert_eq!(ed.history.undo_label(), Some("Add"), "previewing changes nothing");
        assert_eq!(ed.simplify_selected(0.05), Ok((before, after)));
        let curves = ed.doc.find(a).unwrap().page_paths()[0].elements().iter().filter(|e| matches!(e, ss_geom::PathEl::CurveTo(..))).count();
        assert!(curves > 0, "curves stay curves");
        let r = ed.doc.find(a).unwrap().bounds().unwrap();
        assert!((r.width() - 40.0).abs() < 0.2, "the shape stays within tolerance: {r:?}");
        assert_eq!(ed.undo().as_deref(), Some("Simplify Path"));
        assert_eq!(ed.simplify_preview(0.05).unwrap().0, before);
    }

    #[test]
    fn match_style_restyles_the_selection_once() {
        let mut ed = Editor::new(Document::default());
        let a = square(&mut ed, 0.0, 0.0, 10.0);
        let b = square(&mut ed, 20.0, 0.0, 10.0);
        let style = Style { stroke: Rgba::BLUE, stroke_width_mm: 1.0, fill: Some(Rgba::rgb(1, 2, 3)), dash_mm: vec![2.0, 1.0], ..Style::default() };
        ed.selection = vec![a, b];
        assert_eq!(ed.match_style(&style, Some(b)), Ok(1));
        assert_eq!(ed.doc.find(a).unwrap().style, style);
        assert_ne!(ed.doc.find(b).unwrap().style, style, "the source is left alone");
        assert_eq!(ed.undo().as_deref(), Some("Match Style"));
        ed.selection.clear();
        assert_eq!(ed.match_style(&style, None), Err(EditError::EmptySelection));
    }

    #[test]
    fn fit_text_to_path_takes_the_path_into_the_text_coordinates() {
        let mut ed = Editor::new(Document::default());
        let l = ed.doc.default_layer();
        let mut line = BezPath::new();
        line.move_to((10.0, 50.0));
        line.line_to((110.0, 50.0));
        let pid = ed.add(Object::path("guide", l, line));
        let mut t = Object::text(l, TextData { text: "Hi".into(), font_family: "Hack".into(), ..TextData::default() }, BezPath::new());
        t.transform = Affine::translate((5.0, 5.0)) * Affine::scale(2.0);
        let tid = ed.add(t);
        ed.selection = vec![pid];
        assert!(ed.fit_text_to_path_data().is_err(), "needs a text and a path");
        ed.selection = vec![pid, tid];
        assert_eq!(ed.text_path_pair(), Some((tid, pid)));
        let (id, data, m) = ed.fit_text_to_path_data().unwrap();
        assert_eq!(id, tid);
        let guide = &data.path.as_ref().unwrap().guide;
        let start = m * match guide.elements()[0] {
            ss_geom::PathEl::MoveTo(p) => p,
            _ => unreachable!(),
        };
        assert!(start.distance(Point::new(10.0, 50.0)) < 1e-9, "the guide lands on the path once the text transform applies");
        let mut data2 = data.clone();
        data2.path.as_mut().unwrap().start_offset_mm = 7.0;
        ed.set_text_layout(tid, "Fit Text to Path", data2, BezPath::new(), m).unwrap();
        let (_, again, _) = ed.fit_text_to_path_data().unwrap();
        assert_eq!(again.path.unwrap().start_offset_mm, 7.0, "refitting keeps the offsets");
        assert!(ed.doc.find(pid).is_some(), "the path stays");
        assert_eq!(ed.undo().as_deref(), Some("Fit Text to Path"));
    }

    #[test]
    fn match_style_reaches_shapes_inside_groups() {
        let mut ed = Editor::new(Document::default());
        let a = square(&mut ed, 0.0, 0.0, 10.0);
        let b = square(&mut ed, 20.0, 0.0, 10.0);
        ed.selection = vec![a, b];
        ed.group_selected().unwrap();
        let style = Style::paper(Rgba::rgb(0, 0, 200));
        ed.match_style(&style, None).unwrap();
        let ObjectKind::Group { children } = &ed.selected()[0].kind else { panic!("group") };
        assert!(children.iter().all(|c| c.style == style));
    }

    #[test]
    fn guides_are_undoable_document_edits() {
        let mut ed = Editor::new(Document::default());
        ed.add_guide(Guide { vertical: true, position_mm: 25.0 }).unwrap();
        ed.add_guide(Guide { vertical: false, position_mm: 40.0 }).unwrap();
        ed.set_guide(0, Some(Guide { vertical: true, position_mm: 30.0 })).unwrap();
        assert_eq!(ed.doc.guides[0].position_mm, 30.0);
        ed.set_guide(1, None).unwrap();
        assert_eq!(ed.doc.guides.len(), 1);
        assert!(ed.set_guide(5, None).is_err());
        assert_eq!(ed.undo().as_deref(), Some("Remove Guide"));
        assert_eq!(ed.undo().as_deref(), Some("Move Guide"));
        ed.clear_guides().unwrap();
        assert!(ed.doc.guides.is_empty());
        assert!(ed.clear_guides().is_err());
        ed.undo();
        let json = ed.doc.to_json().unwrap();
        assert_eq!(Document::from_json(&json).unwrap().guides, ed.doc.guides, "guides are saved with the project");
    }

    #[test]
    fn nest_packs_inside_the_cut_border_and_parks_what_does_not_fit() {
        let mut ed = Editor::new(Document::default());
        let mut ids = Vec::new();
        for i in 0..6 {
            ids.push(square(&mut ed, 400.0 + i as f64 * 3.0, 50.0, 60.0));
        }
        let big = ed.add(Object::path("big", ed.doc.default_layer(), Rect::new(0.0, 0.0, 400.0, 20.0).to_path(0.0)));
        let long = ed.add(Object::path("long", ed.doc.default_layer(), Rect::new(0.0, 0.0, 30.0, 280.0).to_path(0.0)));
        ed.selection = ids.iter().copied().chain([big, long]).collect();
        let (placed, total) = ed.nest_selected(3.0, true).unwrap();
        assert_eq!((placed, total), (7, 8), "everything but the 400 mm bar fits a 12 × 12 in mat");
        let area = ed.nest_area();
        let rects: Vec<Rect> = ed.selection.iter().filter(|id| **id != big).map(|id| ed.doc.find(*id).unwrap().bounds().unwrap()).collect();
        for (i, a) in rects.iter().enumerate() {
            assert!(a.x0 >= area.x0 - 1e-6 && a.y0 >= area.y0 - 1e-6 && a.x1 <= area.x1 + 1e-6 && a.y1 <= area.y1 + 1e-6, "{a:?}");
            for b in &rects[i + 1..] {
                let gap = (b.x0 - a.x1).max(a.x0 - b.x1).max((b.y0 - a.y1).max(a.y0 - b.y1));
                assert!(gap >= 3.0 - 1e-6, "{a:?} {b:?}");
            }
        }
        let parked = ed.doc.find(big).unwrap().bounds().unwrap();
        assert!(parked.x0 > ed.doc.page.width_mm, "the piece that does not fit waits beside the mat");
        assert_eq!(ed.undo().as_deref(), Some("Nest"));
        assert!((ed.doc.find(ids[0]).unwrap().bounds().unwrap().x0 - 400.0).abs() < 1e-9);
        ed.selection = vec![big];
        assert!(ed.nest_selected(3.0, true).is_err());
    }

    #[test]
    fn nest_keeps_registration_marks_clear() {
        let mut ed = Editor::new(Document::default());
        ed.set_registration(Some(RegMarks::default())).unwrap();
        let ids: Vec<_> = (0..4).map(|i| square(&mut ed, 500.0, i as f64 * 30.0, 25.0)).collect();
        ed.selection = ids.clone();
        ed.nest_selected(2.0, false).unwrap();
        let keep_out = ed.doc.page.registration.unwrap().keep_out(&ed.doc.page, 0.0);
        for id in ids {
            let b = ed.doc.find(id).unwrap().bounds().unwrap();
            for k in &keep_out {
                let gap = (b.x0 - k.x1).max(k.x0 - b.x1).max((b.y0 - k.y1).max(k.y0 - b.y1));
                assert!(gap >= 2.0 - 1e-6, "{b:?} is too close to the mark {k:?}");
            }
        }
    }
}
