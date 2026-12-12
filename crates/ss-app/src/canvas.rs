//! Drawing canvas: mat and page, objects, selection handles and the drawing tools.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use egui::{Color32, Key, PointerButton, Pos2, Sense, Shape, Stroke, StrokeKind, pos2, vec2};
use ss_config::{Settings, Units};
use ss_doc::{CutAction, Document, Editor, Guide, ImageData, LayerId, Object, ObjectId, ObjectKind, RegMarks, Style, ToolGesture, ToolState};
use ss_geom::fit::{FitOptions, fit_contour};
use ss_geom::flatten::{Polyline, flatten};
use ss_geom::nodes::{HandleSide, NodeId, NodePath, Pick};
use ss_geom::tools::{self as geom_tools, BrushShape};
use ss_geom::{Affine, BezPath, Point, Rect, Shape as _, Vec2};

use crate::app::Action;
use crate::cursors::{CursorState, ResizeAxis, Target, cursor_icon, drag_axis, handle_axis};
pub use ss_doc::Tool;
use ss_doc::CuttingMat;

const RENDER_TOLERANCE: f64 = 0.02;
const HANDLE_HALF: f32 = 4.0;
const ROTATE_OFFSET: f32 = 22.0;
const PICK_PX: f64 = 5.0;
pub const DEFAULT_ERASER_RADIUS_MM: f64 = 2.5;
const MIN_ZOOM: f32 = 0.02;
const MAX_ZOOM: f32 = 400.0;
/// Points per mm at 100 % (96 dpi).
pub const ACTUAL_SIZE_ZOOM: f32 = 96.0 / 25.4;
pub const SELECTION_COLOR: Color32 = Color32::from_rgb(0x1e, 0x88, 0xe5);
const OVERLAY_COLOR: Color32 = Color32::from_rgb(0x00, 0xa0, 0x50);
/// Larger images are downscaled before upload; GPUs commonly cap texture sides at 8192.
const MAX_TEXTURE_SIDE: u32 = 4096;
/// Scale handles as fractions of the selection box, clockwise from the top-left corner.
const HANDLES: [(f64, f64); 8] = [(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (1.0, 0.5), (1.0, 1.0), (0.5, 1.0), (0.0, 1.0), (0.0, 0.5)];

pub fn tool_key(tool: Tool) -> Key {
    match tool {
        Tool::Select => Key::V,
        Tool::EditPoints => Key::A,
        Tool::Rectangle => Key::R,
        Tool::Ellipse => Key::E,
        Tool::Line => Key::L,
        Tool::RoundedRect => Key::U,
        Tool::Polygon => Key::G,
        Tool::Polyline => Key::O,
        Tool::Pen => Key::P,
        Tool::Freehand => Key::F,
        Tool::Text => Key::T,
        Tool::Knife => Key::K,
        Tool::Eraser => Key::X,
        Tool::MagicWand => Key::W,
        Tool::StyleEyedropper => Key::I,
    }
}

/// Width of the rulers along the top and left edges of the canvas, in points.
pub const RULER_PX: f32 = 18.0;
/// How close (points) the pointer must be to grab a guide.
const GUIDE_PICK_PX: f32 = 4.0;
/// How close (points) a moved edge or center must come to a target before smart snapping pulls it in.
const SMART_SNAP_PX: f64 = 6.0;
const GUIDE_COLOR: Color32 = Color32::from_rgb(0x00, 0xb4, 0xd8);
const SNAP_COLOR: Color32 = Color32::from_rgb(0xe0, 0x20, 0xc0);

/// One mark on a ruler. `level` 0 is a labeled major tick, 1 a half step, 2 a minor tick.
#[derive(Debug, Clone, PartialEq)]
pub struct RulerTick {
    pub mm: f64,
    pub level: u8,
    pub label: Option<String>,
}

fn trim_number(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// Ticks for a ruler spanning `from_mm..=to_mm` at `px_per_mm`, and the unit its labels are in.
/// Labeled ticks stay at least about 50 points apart: millimeter rulers count in mm when zoomed in
/// and switch to cm once a label step reaches 10 mm; inch rulers subdivide down to 1/16 in.
pub fn ruler_ticks(units: Units, px_per_mm: f64, from_mm: f64, to_mm: f64) -> (Vec<RulerTick>, &'static str) {
    let px = px_per_mm.max(1e-6);
    let (majors, unit_mm, subdivisions): (&[f64], f64, &[usize]) = match units {
        Units::Inch => (&[0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 6.0, 12.0, 24.0, 48.0, 96.0], 25.4, &[16, 8, 4, 2, 1]),
        Units::Mm => (&[1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0], 1.0, &[10, 5, 2, 1]),
    };
    let major = majors.iter().map(|m| m * unit_mm).find(|m| m * px >= 50.0).unwrap_or(majors[majors.len() - 1] * unit_mm);
    let sub = subdivisions.iter().copied().find(|&n| major / n as f64 * px >= 6.0).unwrap_or(1);
    let (label_mm, unit) = match units {
        Units::Inch => (25.4, "in"),
        Units::Mm if major >= 10.0 => (10.0, "cm"),
        Units::Mm => (1.0, "mm"),
    };
    let step = major / sub as f64;
    let (lo, hi) = (from_mm.min(to_mm), from_mm.max(to_mm));
    let (k0, k1) = ((lo / step).floor() as i64, (hi / step).ceil() as i64);
    let mut ticks = Vec::new();
    if k1 - k0 > 20_000 {
        return (ticks, unit);
    }
    for k in k0..=k1 {
        let mm = k as f64 * step;
        let sub_i = sub as i64;
        let level = if k.rem_euclid(sub_i) == 0 {
            0
        } else if sub % 2 == 0 && k.rem_euclid(sub_i / 2) == 0 {
            1
        } else {
            2
        };
        let label = (level == 0).then(|| trim_number(mm / label_mm));
        ticks.push(RulerTick { mm, level, label });
    }
    (ticks, unit)
}

/// Smart snapping for a move: the smallest shift (at most `tol` per axis) that puts the left edge,
/// center or right edge of `moving` on one of `xs`, and its top, middle or bottom on one of `ys`.
/// Returns the shift and the x and y lines snapped to.
pub fn smart_snap(moving: Rect, xs: &[f64], ys: &[f64], tol: f64) -> (Vec2, Option<f64>, Option<f64>) {
    let best = |edges: [f64; 3], targets: &[f64]| -> Option<(f64, f64)> {
        let mut found: Option<(f64, f64)> = None;
        for e in edges {
            for &t in targets {
                let d = t - e;
                if d.abs() <= tol && found.is_none_or(|(bd, _)| d.abs() < bd.abs()) {
                    found = Some((d, t));
                }
            }
        }
        found
    };
    let c = moving.center();
    let x = best([moving.x0, c.x, moving.x1], xs);
    let y = best([moving.y0, c.y, moving.y1], ys);
    (Vec2::new(x.map_or(0.0, |v| v.0), y.map_or(0.0, |v| v.0)), x.map(|v| v.1), y.map(|v| v.1))
}

/// A Pen tool point: an anchor with optional Bézier handles (page mm).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenNode {
    pub pos: Point,
    pub hin: Option<Point>,
    pub hout: Option<Point>,
}

/// The path through Pen `nodes`: straight where neither end has a handle, cubic otherwise.
pub fn pen_path(nodes: &[PenNode], closed: bool) -> BezPath {
    let mut p = BezPath::new();
    let Some(first) = nodes.first() else { return p };
    p.move_to(first.pos);
    let seg = |p: &mut BezPath, a: &PenNode, b: &PenNode| {
        if a.hout.is_none() && b.hin.is_none() {
            p.line_to(b.pos);
        } else {
            p.curve_to(a.hout.unwrap_or(a.pos), b.hin.unwrap_or(b.pos), b.pos);
        }
    };
    for w in nodes.windows(2) {
        seg(&mut p, &w[0], &w[1]);
    }
    if closed && nodes.len() >= 2 {
        seg(&mut p, &nodes[nodes.len() - 1], first);
        p.close_path();
    }
    p
}

/// The style the Style Eyedropper copies from `o`: its own, or for a group its first shape's.
fn style_source(o: &Object) -> Option<Style> {
    match &o.kind {
        ObjectKind::Path { .. } | ObjectKind::Text { .. } => Some(o.style.clone()),
        ObjectKind::Group { children } => children.iter().find_map(style_source),
        ObjectKind::Image(_) => None,
    }
}

/// A guide being dragged out of a ruler (`index` is `None`) or moved.
#[derive(Debug, Clone, Copy, PartialEq)]
struct GuideDrag {
    index: Option<usize>,
    vertical: bool,
    pos_mm: f64,
}

/// Screen position = canvas center + `offset` + document mm × `zoom`.
#[derive(Debug, Clone, Copy)]
pub struct View {
    /// Offset in screen points from the canvas center to document `(0, 0)`.
    pub offset: egui::Vec2,
    pub zoom: f32,
}

impl Default for View {
    fn default() -> Self {
        Self { offset: vec2(-150.0, -150.0), zoom: 2.0 }
    }
}

impl View {
    pub fn to_screen(self, center: Pos2, p: Point) -> Pos2 {
        pos2(center.x + self.offset.x + p.x as f32 * self.zoom, center.y + self.offset.y + p.y as f32 * self.zoom)
    }

    pub fn to_doc(self, center: Pos2, s: Pos2) -> Point {
        Point::new(f64::from((s.x - center.x - self.offset.x) / self.zoom), f64::from((s.y - center.y - self.offset.y) / self.zoom))
    }

    fn fit(&mut self, canvas: egui::Rect, r: Rect) {
        let margin = 28.0;
        let w = (canvas.width() - 2.0 * margin).max(20.0);
        let h = (canvas.height() - 2.0 * margin).max(20.0);
        self.zoom = (w / r.width().max(1.0) as f32).min(h / r.height().max(1.0) as f32).clamp(MIN_ZOOM, MAX_ZOOM);
        let c = r.center();
        self.offset = vec2(-c.x as f32 * self.zoom, -c.y as f32 * self.zoom);
    }

    fn zoom_at(&mut self, center: Pos2, at: Pos2, factor: f32) {
        let d = self.to_doc(center, at);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.offset = at - center - vec2(d.x as f32 * self.zoom, d.y as f32 * self.zoom);
    }
}

/// Saved pan/zoom of a document tab.
#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    pub view: View,
    auto_fit: Option<Rect>,
}

struct Cached {
    key: u64,
    lines: Vec<Polyline>,
    bbox: Option<Rect>,
    fill_verts: Vec<Point>,
    fill_indices: Vec<u32>,
}

#[derive(Debug, Clone, Copy)]
enum Handle {
    Scale(usize),
    Rotate,
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    None,
    Marquee { start: Point },
    Move { start: Point, bounds: Option<Rect> },
    Scale { anchor: Point, start: Point, sx_on: bool, sy_on: bool },
    Rotate { center: Point, start_angle: f64 },
    Create { start: Point },
    Freehand,
}

/// A point or handle being dragged with Edit Points. The document is edited live and the whole
/// drag is recorded as one undo step on release.
struct NodeEdit {
    id: ObjectId,
    pick: Pick,
    nodes: NodePath,
    inverse: Affine,
    grab: Vec2,
    before: Document,
    moved: bool,
}

pub struct Canvas {
    pub view: View,
    pub mat: CuttingMat,
    pending_fit: Option<Rect>,
    /// Kept set while the user has not manually panned or zoomed, so viewport resizes re-fit.
    auto_fit: Option<Rect>,
    last_rect: egui::Rect,
    drag: Drag,
    /// Live transform of the selection while dragging; committed as one undo step on release.
    preview: Affine,
    current: Point,
    points: Vec<Point>,
    cache: HashMap<ObjectId, Cached>,
    pub cursor_mm: Option<Point>,
    /// Tool paths reported by the virtual cutter, drawn on top of the design.
    pub overlay: Vec<Vec<Point>>,
    /// Uploaded image textures by content fingerprint; `None` when the image could not be decoded.
    textures: HashMap<u64, Option<egui::TextureHandle>>,
    /// Eraser brush half-size in mm and shape; session-only tool options.
    pub eraser_radius_mm: f64,
    pub eraser_shape: BrushShape,
    /// Edit Points: the selected node of the single selected path.
    selected_node: Option<(ObjectId, NodeId)>,
    node_drag: Option<NodeEdit>,
    /// Nodes explicitly toggled to Corner while their handles are still collinear.
    corner_nodes: HashSet<(ObjectId, usize, usize)>,
    /// Simplify tolerance (mm) for Edit Points Tool Options.
    pub simplify_tolerance_mm: f64,
    /// Auto-Trace preview contours in page mm, drawn over the design.
    pub trace_preview: Vec<Vec<Point>>,
    /// Pending Magic Wand click: `(pos_mm, shift_add, alt_subtract)`.
    pub wand_click: Option<(Point, bool, bool)>,
    wand_overlay: Option<(ObjectId, egui::TextureHandle)>,
    /// Active interactive Crop Image target (draggable edge/corner handles).
    pub crop_image: Option<ObjectId>,
    /// The crop rectangle being drawn, as UV of the whole image; the document only changes on Apply.
    crop_pending: Option<[f64; 4]>,
    crop_drag: Option<CropDrag>,
    /// Pan and zoom only: set in Send mode, where the design is shown but not edited.
    pub view_only: bool,
    /// Rounded Rectangle corner radius, mm.
    pub corner_radius_mm: f64,
    /// Polygon / Star: number of corners or tips, star shape, and the inner radius as a fraction.
    pub polygon_sides: usize,
    pub polygon_star: bool,
    pub star_inner_ratio: f64,
    /// Style picked up by the Style Eyedropper with nothing selected; used for new shapes.
    pub new_shape_style: Option<Style>,
    /// Pen tool points placed so far, and whether the last one's handles are being dragged out.
    pen: Vec<PenNode>,
    pen_dragging: bool,
    /// Shift held while drawing a polygon: keep a corner pointing straight up.
    shape_shift: bool,
    guide_drag: Option<GuideDrag>,
    /// The current press started on a ruler.
    ruler_press: bool,
    /// Smart snapping: candidate x and y lines for the move in progress, and the ones in use.
    snap_xs: Vec<f64>,
    snap_ys: Vec<f64>,
    snap_lines: (Option<f64>, Option<f64>),
}

/// What the pointer is doing while the crop rectangle is edited.
#[derive(Debug, Clone, Copy)]
enum CropDrag {
    /// Moving one of the eight edge and corner handles.
    Handle(usize),
    /// Drawing a fresh rectangle from the press point.
    New { anchor: (f64, f64), prior: [f64; 4] },
}

/// Smallest crop side, as a fraction of the image.
const MIN_CROP_SPAN: f64 = 0.02;

/// The crop rectangle `[u0, v0, u1, v1]` after the pointer moved to `(u, v)` (both in `0..=1`).
fn drag_crop_rect(drag: CropDrag, current: [f64; 4], (u, v): (f64, f64)) -> [f64; 4] {
    match drag {
        CropDrag::Handle(idx) => {
            let (fx, fy) = HANDLES[idx];
            let [mut u0, mut v0, mut u1, mut v1] = current;
            if fx == 0.0 {
                u0 = u.min(u1 - MIN_CROP_SPAN);
            } else if fx == 1.0 {
                u1 = u.max(u0 + MIN_CROP_SPAN);
            }
            if fy == 0.0 {
                v0 = v.min(v1 - MIN_CROP_SPAN);
            } else if fy == 1.0 {
                v1 = v.max(v0 + MIN_CROP_SPAN);
            }
            [u0.max(0.0), v0.max(0.0), u1.min(1.0), v1.min(1.0)]
        }
        CropDrag::New { anchor, prior } => {
            let r = [anchor.0.min(u), anchor.1.min(v), anchor.0.max(u), anchor.1.max(v)];
            if r[2] - r[0] >= MIN_CROP_SPAN && r[3] - r[1] >= MIN_CROP_SPAN { r } else { prior }
        }
    }
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            view: View::default(),
            mat: CuttingMat::default(),
            pending_fit: None,
            auto_fit: None,
            last_rect: egui::Rect::NOTHING,
            drag: Drag::None,
            preview: Affine::IDENTITY,
            current: Point::ZERO,
            points: Vec::new(),
            cache: HashMap::new(),
            cursor_mm: None,
            overlay: Vec::new(),
            textures: HashMap::new(),
            eraser_radius_mm: DEFAULT_ERASER_RADIUS_MM,
            eraser_shape: BrushShape::Round,
            selected_node: None,
            node_drag: None,
            corner_nodes: HashSet::new(),
            simplify_tolerance_mm: 0.2,
            trace_preview: Vec::new(),
            wand_click: None,
            wand_overlay: None,
            crop_image: None,
            crop_pending: None,
            crop_drag: None,
            view_only: false,
            corner_radius_mm: 3.0,
            polygon_sides: 6,
            polygon_star: false,
            star_inner_ratio: 0.5,
            new_shape_style: None,
            pen: Vec::new(),
            pen_dragging: false,
            shape_shift: false,
            guide_drag: None,
            ruler_press: false,
            snap_xs: Vec::new(),
            snap_ys: Vec::new(),
            snap_lines: (None, None),
        }
    }
}

fn content_key(o: &Object, h: &mut DefaultHasher) {
    (o.style.fill.is_some() || o.style.fill_gradient.is_some() || o.style.fill_pattern.is_some()).hash(h);
    for c in o.transform.as_coeffs() {
        c.to_bits().hash(h);
    }
    match &o.kind {
        ObjectKind::Path { path, .. } | ObjectKind::Text { outlines: path, .. } => {
            (Arc::as_ptr(&path.0) as usize).hash(h);
            path.elements().len().hash(h);
        }
        ObjectKind::Group { children } => {
            children.len().hash(h);
            for c in children {
                content_key(c, h);
            }
        }
        ObjectKind::Image(img) => {
            img.rect.map(f64::to_bits).hash(h);
            img.crop_rect.map(|c| c.map(f64::to_bits)).hash(h);
            img.adjustments.key().hash(h);
        }
    }
}

fn transform_rect(m: Affine, r: Rect) -> Rect {
    let pts = [Point::new(r.x0, r.y0), Point::new(r.x1, r.y0), Point::new(r.x1, r.y1), Point::new(r.x0, r.y1)].map(|p| m * p);
    pts[1..].iter().fold(Rect::from_points(pts[0], pts[0]), |acc, p| acc.union_pt(*p))
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.x0 <= b.x1 && b.x0 <= a.x1 && a.y0 <= b.y1 && b.y0 <= a.y1
}

fn seg_distance(p: Point, a: Point, b: Point) -> f64 {
    let ab = b - a;
    let len2 = ab.hypot2();
    let t = if len2 == 0.0 { 0.0 } else { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) };
    p.distance(a.lerp(b, t))
}

fn inside(p: Point, poly: &[Point]) -> bool {
    let mut c = false;
    let mut j = poly.len().wrapping_sub(1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            c = !c;
        }
        j = i;
    }
    c
}

/// Cheap identity for an embedded image. Hashing every byte each frame would be too slow for
/// multi-megabyte photos, so only the length and samples from the start, middle and end are used.
fn bytes_key(b: &[u8], w: u32, h_px: u32) -> u64 {
    let mut h = DefaultHasher::new();
    (b.len(), w, h_px).hash(&mut h);
    let mid = b.len() / 2;
    b[..b.len().min(1024)].hash(&mut h);
    b[mid.saturating_sub(512)..(mid + 512).min(b.len())].hash(&mut h);
    b[b.len().saturating_sub(4096)..].hash(&mut h);
    h.finish()
}

fn image_key(img: &ImageData) -> u64 {
    let mut h = DefaultHasher::new();
    bytes_key(&img.encoded, img.width_px, img.height_px).hash(&mut h);
    img.adjustments.key().hash(&mut h);
    if let Some(mask) = &img.consumed_mask {
        mask.len().hash(&mut h);
        let consumed = mask.iter().filter(|&&v| v >= 128).count();
        consumed.hash(&mut h);
        let step = (mask.len() / 256).max(1);
        for &b in mask.iter().step_by(step) {
            b.hash(&mut h);
        }
    }
    h.finish()
}

fn decode_bytes(encoded: &[u8]) -> Option<egui::ColorImage> {
    let mut decoded = image::load_from_memory(encoded).ok()?;
    if decoded.width() > MAX_TEXTURE_SIDE || decoded.height() > MAX_TEXTURE_SIDE {
        decoded = decoded.thumbnail(MAX_TEXTURE_SIDE, MAX_TEXTURE_SIDE);
    }
    let rgba = decoded.to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

/// Full-resolution RGBA of `img` with its adjustments applied (before crop and consumed mask),
/// shared through the image's own cache. Returns the pixel size alongside.
pub(crate) fn adjusted_full_rgba(img: &ImageData) -> Option<(Arc<Vec<u8>>, usize, usize)> {
    let (w, h) = (img.width_px as usize, img.height_px as usize);
    let rgba = img.adjusted_rgba(|| {
        let d = image::load_from_memory(&img.encoded).ok()?.to_rgba8();
        ((d.width() as usize, d.height() as usize) == (w, h)).then(|| d.into_raw())
    })?;
    Some((rgba, w, h))
}

pub(crate) fn decode_image(img: &ImageData) -> Option<egui::ColorImage> {
    let oversize = img.width_px > MAX_TEXTURE_SIDE || img.height_px > MAX_TEXTURE_SIDE;
    let mut rgba = if oversize {
        let mut decoded = image::load_from_memory(&img.encoded).ok()?.thumbnail(MAX_TEXTURE_SIDE, MAX_TEXTURE_SIDE).to_rgba8();
        img.adjustments.apply(decoded.as_mut());
        decoded
    } else {
        let (adjusted, w, h) = adjusted_full_rgba(img)?;
        image::RgbaImage::from_raw(w as u32, h as u32, adjusted.as_ref().clone())?
    };
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    if let Some(mask) = &img.consumed_mask {
        ss_geom::trace::apply_consumed_mask_to_rgba(rgba.as_mut(), w, h, mask, img.width_px as usize, img.height_px as usize);
    }
    Some(egui::ColorImage::from_rgba_unmultiplied([w, h], rgba.as_raw()))
}

/// The three registration marks as axis-aligned filled rectangles (page mm).
fn regmark_rects(m: &RegMarks, page: &ss_doc::Page) -> [Rect; 5] {
    let a = m.area(page);
    let (l, t, s) = (m.length_mm, m.thickness_mm, m.square_mm);
    [
        Rect::new(a.x0, a.y0, a.x0 + s, a.y0 + s),
        Rect::new(a.x1 - l, a.y0, a.x1, a.y0 + t),
        Rect::new(a.x1 - t, a.y0, a.x1, a.y0 + l),
        Rect::new(a.x0, a.y1 - l, a.x0 + t, a.y1),
        Rect::new(a.x0, a.y1 - t, a.x0 + l, a.y1),
    ]
}

/// The Knife cut for a finished or in-progress drag: a straight line (Shift snaps it to 45°), or
/// the freehand path with Ctrl held.
fn knife_cut_points(gesture: &ToolGesture, mods: egui::Modifiers) -> Vec<Point> {
    if mods.ctrl {
        return gesture.points.clone();
    }
    let end = if mods.shift { geom_tools::snap_angle(gesture.start, gesture.current) } else { gesture.current };
    vec![gesture.start, end]
}

pub fn color32(c: ss_doc::Rgba) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

impl Canvas {
    /// Combined page and cutting-mat bounds in document mm for fitting into the viewport.
    pub fn fit_rect(&self, page: Rect) -> Rect {
        match self.mat.size_mm() {
            Some((w, h)) => page.union(Rect::new(-8.0, -20.0, w + 8.0, h + 8.0)),
            None => page,
        }
    }

    /// Starts interactive cropping of image `id`. The rectangle starts at the current crop.
    pub fn begin_crop(&mut self, editor: &Editor, id: ObjectId) {
        let uv = match editor.doc.find(id).map(|o| &o.kind) {
            Some(ObjectKind::Image(img)) => img.crop_uv(),
            _ => return,
        };
        self.crop_image = Some(id);
        self.crop_pending = Some(uv);
        self.crop_drag = None;
    }

    /// Leaves crop mode without touching the document.
    pub fn cancel_crop(&mut self) {
        self.crop_image = None;
        self.crop_pending = None;
        self.crop_drag = None;
    }

    /// The rectangle (UV of the whole image) that Apply Crop would use, while cropping.
    pub fn pending_crop(&self) -> Option<[f64; 4]> {
        self.crop_image.and(self.crop_pending)
    }

    /// Applies the drawn rectangle as one undoable "Crop Image" edit and leaves crop mode.
    /// Returns whether the crop changed.
    pub fn apply_crop(&mut self, editor: &mut Editor) -> Result<bool, String> {
        let (Some(id), Some(pending)) = (self.crop_image, self.crop_pending) else { return Ok(false) };
        self.cancel_crop();
        let Some(ObjectKind::Image(img)) = editor.doc.find(id).map(|o| &o.kind) else { return Ok(false) };
        let full = pending.iter().zip([0.0, 0.0, 1.0, 1.0]).all(|(a, b)| (a - b).abs() < 1e-6);
        let target = (!full).then_some(pending);
        let same = match (img.crop_rect, target) {
            (None, None) => true,
            (Some(a), Some(b)) => a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9),
            _ => false,
        };
        if same {
            return Ok(false);
        }
        editor.set_image_crop(id, target).map_err(|e| e.to_string())?;
        Ok(true)
    }

    pub fn fit_to(&mut self, r: Rect) {
        self.pending_fit = Some(r);
        self.auto_fit = Some(r);
    }

    /// The pan/zoom state, so a document tab can be left and re-entered where it was.
    pub fn viewport(&self) -> Viewport {
        Viewport { view: self.view, auto_fit: self.auto_fit }
    }

    pub fn set_viewport(&mut self, v: Viewport) {
        self.view = v.view;
        self.auto_fit = v.auto_fit;
        self.pending_fit = None;
    }

    /// Drops everything that belongs to the document being left: gestures, tool-path overlay,
    /// trace preview, Magic Wand highlight and the crop handles.
    pub fn reset_for_document_switch(&mut self) {
        self.cancel_interaction();
        self.selected_node = None;
        self.corner_nodes.clear();
        self.overlay.clear();
        self.trace_preview.clear();
        self.clear_wand_overlay();
        self.cancel_crop();
        self.wand_click = None;
    }

    /// Zooms around the center of the canvas.
    pub fn zoom_by(&mut self, factor: f32) {
        self.auto_fit = None;
        if self.last_rect.is_positive() {
            let r = self.last_rect;
            self.view.zoom_at(r.center(), r.center(), factor);
        }
    }

    pub fn zoom_actual(&mut self) {
        let f = ACTUAL_SIZE_ZOOM / self.view.zoom;
        self.zoom_by(f);
    }

    pub fn cancel_interaction(&mut self) {
        self.drag = Drag::None;
        self.preview = Affine::IDENTITY;
        self.points.clear();
        self.node_drag = None;
        self.pen.clear();
        self.pen_dragging = false;
        self.guide_drag = None;
        self.snap_lines = (None, None);
    }

    /// Adds a newly drawn shape in the style picked by the Style Eyedropper, if any.
    fn add_shape(&self, editor: &mut Editor, name: &str, layer: LayerId, path: BezPath) -> ObjectId {
        let mut o = Object::path(name, layer, path);
        if let Some(s) = &self.new_shape_style {
            o.style = s.clone();
        }
        editor.add(o)
    }

    /// Style Eyedropper click at `p`: copies the style of the shape there onto the rest of the
    /// selection as one undo step, or, with nothing else selected, makes it the style of new
    /// shapes. Clicking empty space with nothing selected goes back to the default style.
    pub fn eyedropper_click(&mut self, editor: &mut Editor, p: Point) -> String {
        self.refresh_cache(editor);
        let tol = PICK_PX / f64::from(self.view.zoom);
        let Some(src) = self.pick(editor, p, tol) else {
            if editor.selection.is_empty() && self.new_shape_style.take().is_some() {
                return "New shapes use the default style again".into();
            }
            return "Click a shape to copy its style".into();
        };
        let Some(style) = editor.doc.find(src).and_then(style_source) else { return "Images have no style to copy".into() };
        if editor.selection.iter().any(|id| *id != src) {
            match editor.match_style(&style, Some(src)) {
                Ok(n) => format!("Copied the style onto {n} object(s)"),
                Err(e) => e.to_string(),
            }
        } else {
            self.new_shape_style = Some(style);
            "New shapes will use this style; click empty space to go back to the default".into()
        }
    }

    /// Commits a finished guide drag: adds, moves or (when dropped back on a ruler) removes it.
    fn commit_guide_drag(editor: &mut Editor, g: GuideDrag, remove: bool, status: &mut String) {
        let guide = Guide { vertical: g.vertical, position_mm: g.pos_mm };
        let r = match (g.index, remove) {
            (None, true) => return,
            (None, false) => editor.add_guide(guide),
            (Some(i), true) => editor.set_guide(i, None),
            (Some(i), false) => editor.set_guide(i, Some(guide)),
        };
        if let Err(e) = r {
            *status = e.to_string();
        }
    }

    /// The guide within reach of screen point `s`.
    fn guide_at(&self, editor: &Editor, origin: Pos2, s: Pos2) -> Option<usize> {
        let p0 = self.view.to_screen(origin, Point::ZERO);
        editor
            .doc
            .guides
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let at = if g.vertical { p0.x + g.position_mm as f32 * self.view.zoom - s.x } else { p0.y + g.position_mm as f32 * self.view.zoom - s.y };
                (i, at.abs())
            })
            .filter(|(_, d)| *d <= GUIDE_PICK_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// The ruler under screen point `s`: `Some(true)` for the left one (which makes vertical
    /// guides), `Some(false)` for the top one.
    fn ruler_at(rect: egui::Rect, s: Pos2) -> Option<bool> {
        let top = s.y < rect.top() + RULER_PX && s.x >= rect.left() + RULER_PX;
        let left = s.x < rect.left() + RULER_PX && s.y >= rect.top() + RULER_PX;
        if top {
            Some(false)
        } else if left {
            Some(true)
        } else {
            None
        }
    }

    /// Whether screen point `s` lies on either ruler or the corner box between them.
    fn in_rulers(rect: egui::Rect, s: Pos2) -> bool {
        rect.contains(s) && (s.x < rect.left() + RULER_PX || s.y < rect.top() + RULER_PX)
    }

    /// Whether a Select-tool press at `s` would grab a selection handle or an object.
    fn select_grabs(&self, editor: &Editor, origin: Pos2, s: Pos2) -> bool {
        self.bounds_of(&editor.selection).and_then(|b| self.handle_at(origin, b, s)).is_some()
            || self.pick(editor, self.view.to_doc(origin, s), PICK_PX / f64::from(self.view.zoom)).is_some()
    }

    /// Smart-snapping targets: page edges and centers, guides, and the bounding-box edges and
    /// centers of every visible object that is not selected.
    fn snap_targets(&self, editor: &Editor, settings: &Settings) -> (Vec<f64>, Vec<f64>) {
        let page = &editor.doc.page;
        let mut xs = vec![0.0, page.width_mm / 2.0, page.width_mm];
        let mut ys = vec![0.0, page.height_mm / 2.0, page.height_mm];
        if settings.show_guides {
            for g in &editor.doc.guides {
                if g.vertical { xs.push(g.position_mm) } else { ys.push(g.position_mm) }
            }
        }
        for o in editor.doc.visible_objects().filter(|o| !editor.selection.contains(&o.id)) {
            if let Some(b) = self.cache.get(&o.id).and_then(|c| c.bbox) {
                xs.extend([b.x0, b.center().x, b.x1]);
                ys.extend([b.y0, b.center().y, b.y1]);
            }
        }
        (xs, ys)
    }

    /// Abandons a point drag in progress and restores the document to how it was before it began.
    pub fn abort_node_drag(&mut self, editor: &mut Editor) {
        if let Some(edit) = self.node_drag.take()
            && edit.moved
        {
            editor.doc = edit.before;
        }
    }

    /// The selected node if it still exists and its path is still the only selection.
    fn valid_node(&self, editor: &Editor) -> Option<(ObjectId, NodeId)> {
        let (id, node) = self.selected_node?;
        let (sole, _) = Self::sole_path(editor)?;
        (sole == id && editor.path_nodes(id)?.node(node).is_some()).then_some((id, node))
    }

    /// Deletes the selected Edit Points node. Returns whether a node was selected (even if it
    /// could not be deleted), so the caller does not delete the whole object instead.
    pub fn delete_selected_node(&mut self, editor: &mut Editor, status: &mut String) -> bool {
        let Some((id, node)) = self.valid_node(editor) else { return false };
        let subs_before = editor.path_nodes(id).map_or(0, |np| np.subs.len());
        match editor.delete_path_node(id, node) {
            Ok(()) => {
                self.selected_node = None;
                let subs_after = editor.path_nodes(id).map_or(0, |np| np.subs.len());
                *status = if subs_after < subs_before { "Deleted the hole (its last points were removed)" } else { "Deleted point" }.into();
            }
            Err(e) => *status = e.to_string(),
        }
        true
    }

    pub fn break_selected_node(&mut self, editor: &mut Editor, status: &mut String) {
        let Some((id, node)) = self.valid_node(editor) else { return };
        match editor.break_path_node(id, node) {
            Ok(ep) => {
                self.selected_node = Some((id, ep));
                *status = "Broke path at selected point".into();
            }
            Err(e) => *status = e.to_string(),
        }
    }

    pub fn set_selected_node_smooth(&mut self, editor: &mut Editor, smooth: bool, status: &mut String) {
        let Some((id, node)) = self.valid_node(editor) else { return };
        match editor.set_node_smooth(id, node, smooth) {
            Ok(()) => {
                if smooth {
                    self.corner_nodes.remove(&(id, node.sub, node.index));
                } else {
                    self.corner_nodes.insert((id, node.sub, node.index));
                }
                *status = if smooth { "Set point to Smooth" } else { "Set point to Corner" }.into();
            }
            Err(e) => *status = e.to_string(),
        }
    }

    pub fn set_selected_segment_curved(&mut self, editor: &mut Editor, curved: bool, status: &mut String) {
        let Some((id, node)) = self.valid_node(editor) else { return };
        match editor.set_segment_curved(id, node, curved) {
            Ok(()) => *status = if curved { "Converted segment to Curve" } else { "Converted segment to Flat" }.into(),
            Err(e) => *status = e.to_string(),
        }
    }

    pub fn simplify_selected_path(&mut self, editor: &mut Editor, status: &mut String) {
        let Some((id, _)) = Self::sole_path(editor) else { return };
        match editor.simplify_path(id, self.simplify_tolerance_mm) {
            Ok((before, after)) => {
                self.selected_node = None;
                *status = format!("Simplified path: {before} → {after} points");
            }
            Err(e) => *status = e.to_string(),
        }
    }

    /// Point Editing toolbar controls rendered inside Tool Options.
    pub fn edit_points_ui(&mut self, ui: &mut egui::Ui, editor: &mut Editor, status: &mut String) {
        let Some((id, _)) = Self::sole_path(editor) else {
            ui.weak("Select one ungrouped path to edit its points.");
            return;
        };
        let valid = self.valid_node(editor).map(|(_, n)| n);
        let nodes = editor.path_nodes(id);
        let is_smooth = valid
            .and_then(|n| {
                (!self.corner_nodes.contains(&(id, n.sub, n.index)))
                    .then(|| nodes.as_ref()?.node(n).map(|nd| nd.smooth))
                    .flatten()
            })
            .unwrap_or(false);
        let seg_curved = valid.and_then(|n| nodes.as_ref()?.segment_is_curved(n));

        ui.add_enabled_ui(valid.is_some(), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Break Path").on_hover_text("Split the path at the selected point").clicked() {
                    self.break_selected_node(editor, status);
                }
                if ui.button("Delete Point").on_hover_text("Delete the selected point (Delete / Backspace)").clicked() {
                    self.delete_selected_node(editor, status);
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.selectable_label(!is_smooth, "Corner").on_hover_text("Independent sharp-corner handles").clicked() {
                    self.set_selected_node_smooth(editor, false, status);
                }
                if ui.selectable_label(is_smooth, "Smooth").on_hover_text("Collinear smooth handles").clicked() {
                    self.set_selected_node_smooth(editor, true, status);
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(seg_curved == Some(true), egui::Button::new("Make Flat"))
                    .on_hover_text("Convert the red segment to a straight line")
                    .clicked()
                {
                    self.set_selected_segment_curved(editor, false, status);
                }
                if ui
                    .add_enabled(seg_curved == Some(false), egui::Button::new("Make Curve"))
                    .on_hover_text("Convert the red segment to a Bézier curve")
                    .clicked()
                {
                    self.set_selected_segment_curved(editor, true, status);
                }
            });
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Simplify").on_hover_text("Reduce redundant points within tolerance").clicked() {
                self.simplify_selected_path(editor, status);
            }
            ui.add(egui::DragValue::new(&mut self.simplify_tolerance_mm).range(0.02..=5.0).speed(0.02).suffix(" mm"));
        });
    }

    /// The single selected, ungrouped path and its transform.
    fn sole_path(editor: &Editor) -> Option<(ObjectId, Affine)> {
        let [id] = editor.selection.as_slice() else { return None };
        let o = editor.doc.find(*id)?;
        (matches!(o.kind, ObjectKind::Path { .. }) && !o.locked && o.transform.determinant().abs() > 1e-12).then_some((*id, o.transform))
    }

    /// Union of the cached bounds of `ids` (fast, no re-flattening).
    pub fn bounds_of(&self, ids: &[ObjectId]) -> Option<Rect> {
        ids.iter().filter_map(|id| self.cache.get(id)?.bbox).reduce(|a, b| a.union(b))
    }

    fn refresh_cache(&mut self, editor: &Editor) {
        let mut seen = HashSet::with_capacity(editor.doc.objects.len());
        for o in &editor.doc.objects {
            let mut h = DefaultHasher::new();
            content_key(o, &mut h);
            let key = h.finish();
            seen.insert(o.id);
            if self.cache.get(&o.id).is_some_and(|c| c.key == key) {
                continue;
            }
            let lines: Vec<Polyline> = o.page_paths().iter().flat_map(|p| flatten(p, RENDER_TOLERANCE)).collect();
            let bbox = lines
                .iter()
                .flat_map(|l| l.points.iter())
                .fold(None::<Rect>, |acc, p| Some(acc.map_or(Rect::from_points(*p, *p), |r| r.union_pt(*p))));
            let (mut fill_verts, mut fill_indices) = (Vec::new(), Vec::new());
            if o.style.fill.is_some() || o.style.fill_gradient.is_some() || o.style.fill_pattern.is_some() {
                for p in o.page_paths() {
                    let (v, idx) = ss_geom::triangulate::triangulate_path(&p, o.fill_rule(), RENDER_TOLERANCE);
                    let base = fill_verts.len() as u32;
                    fill_verts.extend(v);
                    fill_indices.extend(idx.into_iter().map(|i| base + i));
                }
            }
            self.cache.insert(o.id, Cached { key, lines, bbox, fill_verts, fill_indices });
        }
        if self.cache.len() != seen.len() {
            self.cache.retain(|id, _| seen.contains(id));
        }
    }

    /// Uploads textures for the background, every visible image, and pattern fills, and drops unused ones.
    fn refresh_textures(&mut self, ctx: &egui::Context, editor: &Editor) {
        let mut images: Vec<&ImageData> = editor.doc.background.iter().collect();
        let mut patterns = Vec::new();
        for o in editor.doc.visible_objects() {
            images.extend(o.page_images().into_iter().map(|(img, _)| img));
            if let Some(pat) = &o.style.fill_pattern {
                patterns.push(pat);
            }
        }
        let mut used = HashSet::with_capacity(images.len() + patterns.len());
        for img in images {
            let key = image_key(img);
            used.insert(key);
            self.textures.entry(key).or_insert_with(|| {
                decode_image(img).map(|ci| ctx.load_texture(format!("image-{key:x}"), ci, egui::TextureOptions::LINEAR))
            });
        }
        for pat in patterns {
            let key = bytes_key(&pat.encoded, pat.width_px, pat.height_px);
            used.insert(key);
            self.textures.entry(key).or_insert_with(|| {
                let opts = egui::TextureOptions {
                    wrap_mode: egui::TextureWrapMode::Repeat,
                    ..egui::TextureOptions::LINEAR
                };
                decode_bytes(&pat.encoded).map(|ci| ctx.load_texture(format!("pattern-{key:x}"), ci, opts))
            });
        }
        self.textures.retain(|k, _| used.contains(k));
    }

    pub fn set_wand_overlay(&mut self, ctx: &egui::Context, id: ObjectId, width: u32, height: u32, rgba: Vec<u8>) {
        let img = egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
        let tex = ctx.load_texture("wand-mask", img, egui::TextureOptions::NEAREST);
        self.wand_overlay = Some((id, tex));
    }

    pub fn clear_wand_overlay(&mut self) {
        self.wand_overlay = None;
    }

    fn textured_quad_uv(&self, origin: Pos2, tex_id: egui::TextureId, r: Rect, uv: [f64; 4], m: Affine, tint: Color32) -> Shape {
        let corners = [(r.x0, r.y0), (r.x1, r.y0), (r.x1, r.y1), (r.x0, r.y1)].map(|(x, y)| self.view.to_screen(origin, m * Point::new(x, y)));
        let [u0, v0, u1, v1] = [uv[0] as f32, uv[1] as f32, uv[2] as f32, uv[3] as f32];
        let uvs = [pos2(u0, v0), pos2(u1, v0), pos2(u1, v1), pos2(u0, v1)];
        let mut mesh = egui::Mesh::with_texture(tex_id);
        for (pos, uv_pt) in corners.into_iter().zip(uvs) {
            mesh.vertices.push(egui::epaint::Vertex { pos, uv: uv_pt, color: tint });
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        Shape::mesh(mesh)
    }

    fn textured_quad(&self, origin: Pos2, tex_id: egui::TextureId, r: Rect, m: Affine) -> Shape {
        self.textured_quad_uv(origin, tex_id, r, [0.0, 0.0, 1.0, 1.0], m, Color32::WHITE)
    }

    fn image_shape(&self, origin: Pos2, img: &ImageData, m: Affine) -> Option<Shape> {
        let tex = self.textures.get(&image_key(img))?.as_ref()?;
        Some(self.textured_quad_uv(origin, tex.id(), img.visible_placement(), img.crop_uv(), m, Color32::WHITE))
    }

    /// Topmost visible, unlocked object under `p`.
    fn pick(&self, editor: &Editor, p: Point, tol: f64) -> Option<ObjectId> {
        let objs: Vec<&Object> = editor.doc.visible_objects().collect();
        objs.into_iter()
            .rev()
            .filter(|o| !o.locked && !editor.doc.layer(o.layer).is_some_and(|l| l.locked))
            .find(|o| {
                let Some(c) = self.cache.get(&o.id) else { return false };
                if !c.bbox.is_some_and(|b| b.inflate(tol, tol).contains(p)) {
                    return false;
                }
                let on_outline = c.lines.iter().any(|l| {
                    let n = l.points.len();
                    let segs = if l.closed { n } else { n - 1 };
                    (0..segs).any(|i| seg_distance(p, l.points[i], l.points[(i + 1) % n]) <= tol)
                });
                // Closed outlines count as solid even without a fill, so unfilled cut shapes can be
                // grabbed from the inside. Even-odd parity keeps a compound path's holes empty.
                on_outline || c.lines.iter().filter(|l| l.closed && inside(p, &l.points)).count() % 2 == 1
            })
            .map(|o| o.id)
    }

    fn snap(&self, p: Point, s: &Settings) -> Point {
        if s.snap_to_grid && s.grid_spacing_mm > 0.0 {
            let g = s.grid_spacing_mm;
            Point::new((p.x / g).round() * g, (p.y / g).round() * g)
        } else {
            p
        }
    }

    /// The crop handle (index into `HANDLES`) under screen point `s`, for the crop rectangle
    /// `pending` (UV of the whole image) of an image placed at `full_rect` with `transform`.
    fn crop_handle_hit(&self, full_rect: Rect, pending: [f64; 4], transform: Affine, origin: Pos2, s: Pos2) -> Option<usize> {
        HANDLES.iter().position(|&(fx, fy)| {
            let local = Point::new(
                full_rect.x0 + full_rect.width() * (pending[0] + (pending[2] - pending[0]) * fx),
                full_rect.y0 + full_rect.height() * (pending[1] + (pending[3] - pending[1]) * fy),
            );
            self.view.to_screen(origin, transform * local).distance(s) <= PICK_PX as f32 + 3.0
        })
    }

    /// What the cursor is over, or what an active drag holds, for choosing the mouse cursor.
    fn cursor_target(&self, editor: &Editor, tool: Tool, origin: Pos2, hover: Option<Pos2>) -> Target {
        if let Some(cid) = self.crop_image {
            let Some(o) = editor.doc.find(cid) else { return Target::Nothing };
            let ObjectKind::Image(img) = &o.kind else { return Target::Nothing };
            let pending = self.crop_pending.unwrap_or_else(|| img.crop_uv());
            return match self.crop_drag {
                Some(CropDrag::Handle(i)) => Target::Resize(handle_axis(i)),
                Some(CropDrag::New { .. }) => Target::CropArea,
                None => match hover.and_then(|s| self.crop_handle_hit(img.placement(), pending, o.transform, origin, s)) {
                    Some(i) => Target::Resize(handle_axis(i)),
                    None => Target::CropArea,
                },
            };
        }
        if self.node_drag.is_some() {
            return Target::Node;
        }
        match self.drag {
            Drag::Move { .. } => return Target::Movable,
            Drag::Scale { anchor, start, sx_on, sy_on } => return Target::Resize(drag_axis((anchor.x, anchor.y), (start.x, start.y), sx_on, sy_on)),
            Drag::Rotate { .. } => return Target::Rotate,
            _ => {}
        }
        let Some(s) = hover else { return Target::Nothing };
        let tol = PICK_PX / f64::from(self.view.zoom);
        match tool {
            Tool::Select => {
                match self.bounds_of(&editor.selection).and_then(|b| self.handle_at(origin, b, s)) {
                    Some(Handle::Scale(i)) => Target::Resize(handle_axis(i)),
                    Some(Handle::Rotate) => Target::Rotate,
                    None => {
                        let p = self.view.to_doc(origin, s);
                        if self.pick(editor, p, tol).is_some() { Target::Movable } else { Target::Nothing }
                    }
                }
            }
            Tool::EditPoints => {
                let p = self.view.to_doc(origin, s);
                let on_node = Self::sole_path(editor).is_some_and(|(id, m)| {
                    let inv = m.inverse();
                    let selected = self.selected_node.filter(|(sid, _)| *sid == id).map(|(_, n)| n);
                    editor.path_nodes(id).is_some_and(|nodes| nodes.pick(inv * p, tol * inv.determinant().abs().sqrt(), selected).is_some())
                });
                if on_node { Target::Node } else { Target::Nothing }
            }
            _ => Target::Nothing,
        }
    }

    fn handle_at(&self, origin: Pos2, b: Rect, s: Pos2) -> Option<Handle> {
        let top = self.view.to_screen(origin, Point::new(b.center().x, b.y0));
        if (top - vec2(0.0, ROTATE_OFFSET)).distance(s) <= HANDLE_HALF + 3.0 {
            return Some(Handle::Rotate);
        }
        HANDLES.iter().position(|&(fx, fy)| {
            let h = self.view.to_screen(origin, Point::new(b.x0 + b.width() * fx, b.y0 + b.height() * fy));
            (h.x - s.x).abs() <= HANDLE_HALF + 2.0 && (h.y - s.y).abs() <= HANDLE_HALF + 2.0
        })
        .map(Handle::Scale)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        editor: &mut Editor,
        tool_state: &mut ToolState,
        settings: &Settings,
        layer: LayerId,
        actions: &mut Vec<Action>,
        status: &mut String,
    ) {
        let tool = tool_state.active();
        let (resp, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let rect = resp.rect;
        let resized = self.last_rect.is_positive() && (rect.size() - self.last_rect.size()).length_sq() > 0.25;
        self.last_rect = rect;
        let origin = rect.center();
        if let Some(r) = self.pending_fit.take() {
            self.view.fit(rect, r);
        } else if resized && let Some(r) = self.auto_fit {
            self.view.fit(rect, r);
        }
        self.refresh_cache(editor);
        self.refresh_textures(ui.ctx(), editor);

        // View: wheel pans, Ctrl+wheel or pinch zooms, middle drag or Space+drag pans.
        let (scroll, zoom_delta, mods, press, space, typing) = ui.input(|i| {
            (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers, i.pointer.press_origin(), i.key_down(Key::Space), false)
        });
        let typing = typing || ui.ctx().egui_wants_keyboard_input();
        if let Some(h) = resp.hover_pos() {
            if zoom_delta != 1.0 {
                self.auto_fit = None;
                self.view.zoom_at(origin, h, zoom_delta);
            } else if scroll != egui::Vec2::ZERO {
                self.auto_fit = None;
                self.view.offset += scroll;
            }
        }
        let panning = resp.dragged_by(PointerButton::Middle)
            || ((space && !typing || self.view_only) && resp.dragged_by(PointerButton::Primary));
        if panning {
            self.auto_fit = None;
            self.view.offset += resp.drag_delta();
        }
        self.cursor_mm = resp.hover_pos().map(|p| self.view.to_doc(origin, p));

        if !typing {
            let (esc, enter) = ui.input(|i| (i.key_pressed(Key::Escape), i.key_pressed(Key::Enter)));
            if esc {
                if self.crop_image.is_some() {
                    self.cancel_crop();
                    *status = "Crop cancelled".into();
                } else if tool == Tool::Pen && !self.pen.is_empty() {
                    self.finish_pen(editor, layer, false);
                } else if matches!(self.drag, Drag::None) && self.points.is_empty() && self.guide_drag.is_none() {
                    editor.selection.clear();
                }
                self.abort_node_drag(editor);
                self.cancel_interaction();
                tool_state.cancel();
            }
            if enter {
                if self.crop_image.is_some() {
                    *status = match self.apply_crop(editor) {
                        Ok(true) => "Image crop applied".into(),
                        Ok(false) => "Crop unchanged".into(),
                        Err(e) => format!("Crop Image: {e}"),
                    };
                } else if tool == Tool::Polyline {
                    self.finish_polyline(editor, layer, false);
                } else if tool == Tool::Pen {
                    self.finish_pen(editor, layer, false);
                }
            }
        }

        if !panning && !(space && !typing) && !self.view_only {
            let pointer_doc = resp.interact_pointer_pos().map(|p| self.view.to_doc(origin, p));
            let press_doc = press.map(|p| self.view.to_doc(origin, p));
            let mut completed = None;

            if resp.drag_started_by(PointerButton::Primary)
                && let Some(p) = press_doc
            {
                tool_state.press(p);
            }
            if resp.dragged_by(PointerButton::Primary)
                && let Some(p) = pointer_doc
            {
                tool_state.drag(p);
            }
            if resp.drag_stopped_by(PointerButton::Primary) {
                if let Some(p) = pointer_doc.or(press_doc) {
                    completed = tool_state.release(p);
                }
            } else if resp.clicked()
                && let Some(p) = pointer_doc.or(press_doc)
            {
                tool_state.press(p);
                completed = tool_state.release(p);
            }

            // Presses on a ruler never reach the tools; a drag from one pulls out a guide.
            let (primary_pressed, pointer_idle, press_at) =
                ui.input(|i| (i.pointer.primary_pressed(), !i.pointer.any_down() && !i.pointer.any_released(), i.pointer.interact_pos()));
            if primary_pressed {
                self.ruler_press = settings.show_rulers && press_at.is_some_and(|s| Self::in_rulers(rect, s));
            } else if pointer_idle {
                self.ruler_press = false;
            }
            let guides_on = settings.show_guides;
            if guides_on
                && self.crop_image.is_none()
                && self.guide_drag.is_none()
                && resp.drag_started_by(PointerButton::Primary)
                && let Some(ps) = press
            {
                let pd = self.view.to_doc(origin, ps);
                if settings.show_rulers
                    && let Some(vertical) = Self::ruler_at(rect, ps)
                {
                    self.guide_drag = Some(GuideDrag { index: None, vertical, pos_mm: if vertical { pd.x } else { pd.y } });
                } else if tool == Tool::Select
                    && !self.ruler_press
                    && !self.select_grabs(editor, origin, ps)
                    && let Some(i) = self.guide_at(editor, origin, ps)
                {
                    let g = editor.doc.guides[i];
                    self.guide_drag = Some(GuideDrag { index: Some(i), vertical: g.vertical, pos_mm: g.position_mm });
                }
            }
            let mut skip_tools = self.ruler_press;
            if let Some(mut g) = self.guide_drag {
                skip_tools = true;
                if let Some(pd) = pointer_doc {
                    let pd = self.snap(pd, settings);
                    g.pos_mm = if g.vertical { pd.x } else { pd.y };
                }
                self.guide_drag = Some(g);
                if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                    self.guide_drag = None;
                    let at = ui.input(|i| i.pointer.latest_pos());
                    let remove = at.is_none_or(|s| !rect.contains(s) || (settings.show_rulers && Self::in_rulers(rect, s)));
                    Self::commit_guide_drag(editor, g, remove, status);
                    *status = match (g.index, remove) {
                        (None, true) => "Guide not added".into(),
                        (_, true) => "Removed guide".into(),
                        (None, false) => "Added guide (drag it back onto a ruler to remove it)".into(),
                        (Some(_), false) => std::mem::take(status),
                    };
                }
            }

            if !skip_tools
                && resp.double_clicked()
                && let Some(s) = resp.interact_pointer_pos()
            {
                let p = self.view.to_doc(origin, s);
                if tool == Tool::EditPoints || tool == Tool::Pen || tool == Tool::Polyline {
                    // Handled by the tool: delete a point, leave the mode, or finish the path.
                } else if tool == Tool::Select
                    && guides_on
                    && !self.select_grabs(editor, origin, s)
                    && let Some(i) = self.guide_at(editor, origin, s)
                {
                    Self::commit_guide_drag(editor, GuideDrag { index: Some(i), vertical: false, pos_mm: 0.0 }, true, status);
                    *status = "Removed guide".into();
                } else if let Some(id) = self.pick(editor, p, PICK_PX / f64::from(self.view.zoom))
                    && matches!(editor.doc.find(id).map(|o| &o.kind), Some(ObjectKind::Path { .. }))
                {
                    editor.select_only(id);
                    actions.push(Action::SetTool(Tool::EditPoints));
                }
            }

            if skip_tools {
                // A ruler press or guide drag owns the pointer.
            } else if let Some(cid) = self.crop_image {
                if let Some((full_rect, cur_uv, transform)) = editor.doc.find(cid).and_then(|o| match &o.kind {
                    ObjectKind::Image(img) => Some((img.placement(), img.crop_uv(), o.transform)),
                    _ => None,
                }) {
                    let pending = *self.crop_pending.get_or_insert(cur_uv);
                    let usable = transform.determinant().abs() > 1e-12 && full_rect.width() > 0.0 && full_rect.height() > 0.0;
                    let to_uv = |pd: Point| -> (f64, f64) {
                        let local = transform.inverse() * pd;
                        (((local.x - full_rect.x0) / full_rect.width()).clamp(0.0, 1.0), ((local.y - full_rect.y0) / full_rect.height()).clamp(0.0, 1.0))
                    };
                    if usable
                        && resp.drag_started_by(PointerButton::Primary)
                        && let Some(ps) = press
                    {
                        let hit = self.crop_handle_hit(full_rect, pending, transform, origin, ps);
                        self.crop_drag = match (hit, press_doc) {
                            (Some(idx), _) => Some(CropDrag::Handle(idx)),
                            (None, Some(pd)) => Some(CropDrag::New { anchor: to_uv(pd), prior: pending }),
                            _ => None,
                        };
                    }
                    if usable
                        && resp.dragged_by(PointerButton::Primary)
                        && let Some(drag) = self.crop_drag
                        && let Some(pd) = pointer_doc
                    {
                        self.crop_pending = Some(drag_crop_rect(drag, pending, to_uv(pd)));
                    }
                    if resp.drag_stopped_by(PointerButton::Primary) && self.crop_drag.take().is_some() {
                        *status = "Crop rectangle set. Press Enter or Apply Crop to keep it, Esc to cancel".into();
                    }
                } else {
                    self.cancel_crop();
                }
            } else {
            match tool {
                Tool::Select => self.select_tool(&resp, editor, origin, mods, press, press_doc, pointer_doc, settings, status),
                Tool::EditPoints => self.edit_points_tool(&resp, editor, press_doc, pointer_doc, actions, status),
                Tool::Rectangle | Tool::RoundedRect | Tool::Ellipse | Tool::Polygon | Tool::Line => {
                    self.shape_tool(tool, &resp, editor, mods, press_doc, pointer_doc, settings, layer);
                }
                Tool::Polyline => self.polyline_tool(&resp, editor, origin, pointer_doc, settings, layer),
                Tool::Pen => self.pen_tool(&resp, editor, origin, press_doc, pointer_doc, settings, layer),
                Tool::StyleEyedropper => {
                    if resp.clicked()
                        && let Some(p) = pointer_doc
                    {
                        *status = self.eyedropper_click(editor, p);
                    }
                }
                Tool::Freehand => self.freehand_tool(&resp, editor, origin, press_doc, pointer_doc, layer),
                Tool::Text => {
                    if resp.clicked()
                        && let Some(p) = pointer_doc
                    {
                        let p = self.snap(p, settings);
                        actions.push(Action::NewText(p.x, p.y));
                    }
                }
                Tool::Knife | Tool::Eraser => self.finish_vector_tool(tool, &resp, completed.as_ref(), editor, mods, status),
                Tool::MagicWand => {
                    if resp.clicked()
                        && let Some(p) = pointer_doc
                    {
                        self.wand_click = Some((p, mods.shift, mods.alt));
                    }
                }
            }
            }
        }

        if resp.hovered() || resp.dragged() {
            let mut state = CursorState {
                tool,
                view_only: self.view_only,
                space_held: space && !typing,
                panning,
                dragging: resp.dragged_by(PointerButton::Primary),
                target: self.cursor_target(editor, tool, origin, resp.hover_pos()),
            };
            let guide_axis = |vertical: bool| Target::Resize(if vertical { ResizeAxis::Horizontal } else { ResizeAxis::Vertical });
            if let Some(g) = self.guide_drag {
                state.target = guide_axis(g.vertical);
            } else if tool == Tool::Select
                && settings.show_guides
                && !self.view_only
                && state.target == Target::Nothing
                && let Some(h) = resp.hover_pos()
                && let Some(i) = self.guide_at(editor, origin, h)
            {
                state.target = guide_axis(editor.doc.guides[i].vertical);
            }
            let over_ruler = settings.show_rulers && self.guide_drag.is_none() && resp.hover_pos().is_some_and(|h| Self::in_rulers(rect, h));
            ui.ctx().set_cursor_icon(if over_ruler && !panning { egui::CursorIcon::Default } else { cursor_icon(state) });
        }

        self.paint(&painter, rect, origin, editor, settings, tool, tool_state.gesture());
        let has_node = tool == Tool::EditPoints && self.valid_node(editor).is_some();
        let mut node_cmd = None;
        resp.context_menu(|ui| {
            if has_node {
                for (label, cmd) in [
                    ("Delete Point", 0u8),
                    ("Break Path", 1),
                    ("Corner", 2),
                    ("Smooth", 3),
                    ("Make Flat", 4),
                    ("Make Curve", 5),
                ] {
                    if ui.button(label).clicked() {
                        node_cmd = Some(cmd);
                        ui.close();
                    }
                }
                ui.separator();
            }
            context_menu(ui, editor, actions);
        });
        match node_cmd {
            Some(0) => {
                self.delete_selected_node(editor, status);
            }
            Some(1) => self.break_selected_node(editor, status),
            Some(2) => self.set_selected_node_smooth(editor, false, status),
            Some(3) => self.set_selected_node_smooth(editor, true, status),
            Some(4) => self.set_selected_segment_curved(editor, false, status),
            Some(5) => self.set_selected_segment_curved(editor, true, status),
            _ => {}
        }
    }

    /// Knife and Eraser act when the drag ends: one undoable edit on every unlocked shape it touches.
    fn finish_vector_tool(
        &mut self,
        tool: Tool,
        resp: &egui::Response,
        completed: Option<&ToolGesture>,
        editor: &mut Editor,
        mods: egui::Modifiers,
        status: &mut String,
    ) {
        if !(resp.drag_stopped_by(PointerButton::Primary) || resp.clicked()) {
            return;
        }
        let Some(gesture) = completed else {
            *status = format!("{} drag ended without coordinates; document unchanged", tool.label());
            return;
        };
        let result = match tool {
            Tool::Knife => editor.knife_cut(&knife_cut_points(gesture, mods)).map(|n| format!("Knife split {n} shape(s)")),
            Tool::Eraser => editor
                .erase_with_brush(&gesture.points, self.eraser_radius_mm, self.eraser_shape)
                .map(|n| format!("Eraser changed {n} shape(s)")),
            _ => return,
        };
        *status = result.unwrap_or_else(|e| format!("{}: {e}", tool.label()));
    }

    /// Edit Points: drag nodes and curve handles, click a line to add a point, double-click a
    /// point to delete it (Delete/Backspace are handled by the app), double-click elsewhere to
    /// leave the mode. Drags edit the document live and commit one undo step on release.
    fn edit_points_tool(
        &mut self,
        resp: &egui::Response,
        editor: &mut Editor,
        press_doc: Option<Point>,
        pointer_doc: Option<Point>,
        actions: &mut Vec<Action>,
        status: &mut String,
    ) {
        let tol_page = PICK_PX / f64::from(self.view.zoom);

        if let Some(mut edit) = self.node_drag.take() {
            let mut keep = true;
            if resp.dragged_by(PointerButton::Primary)
                && let Some(p) = pointer_doc
            {
                let target = edit.inverse * p + edit.grab;
                match edit.pick {
                    Pick::Anchor(n) => edit.nodes.move_anchor(n, target),
                    Pick::Handle(n, side) => edit.nodes.move_handle(n, side, target),
                }
                edit.moved = true;
                editor.set_path_live(edit.id, edit.nodes.to_bez());
            }
            if resp.drag_stopped_by(PointerButton::Primary) {
                keep = false;
                if edit.moved {
                    let label = if matches!(edit.pick, Pick::Anchor(_)) { "Move Point" } else { "Adjust Curve" };
                    editor.commit_edit(label, std::mem::take(&mut edit.before));
                }
            }
            if keep {
                self.node_drag = Some(edit);
            }
            return;
        }

        let sole = Self::sole_path(editor);
        let local_tol = |inv: Affine| tol_page * inv.determinant().abs().sqrt();

        if resp.double_clicked()
            && let Some(p) = pointer_doc
        {
            if let Some((id, m)) = sole {
                let inv = m.inverse();
                if let Some(Pick::Anchor(n)) = editor.path_nodes(id).and_then(|nodes| nodes.pick(inv * p, local_tol(inv), None)) {
                    match editor.delete_path_node(id, n) {
                        Ok(()) => *status = "Deleted point".into(),
                        Err(e) => *status = e.to_string(),
                    }
                    self.selected_node = None;
                    return;
                }
            }
            actions.push(Action::SetTool(Tool::Select));
            return;
        }

        let started = resp.drag_started_by(PointerButton::Primary);
        if !(started || resp.clicked()) {
            return;
        }
        let Some(p) = press_doc.or(pointer_doc) else { return };

        if let Some((id, m)) = sole
            && let Some(mut nodes) = editor.path_nodes(id)
        {
            let inv = m.inverse();
            let tol = local_tol(inv);
            let local = inv * p;
            let selected = self.selected_node.filter(|(sid, _)| *sid == id).map(|(_, n)| n);
            let mut pick = nodes.pick(local, tol, selected);
            if pick.is_none()
                && let Ok(n) = editor.insert_path_node(id, local, tol)
            {
                nodes = editor.path_nodes(id).unwrap_or(nodes);
                pick = Some(Pick::Anchor(n));
                *status = "Added point".into();
            }
            if let Some(pick) = pick {
                let node_id = match pick {
                    Pick::Anchor(n) | Pick::Handle(n, _) => n,
                };
                self.selected_node = Some((id, node_id));
                if started {
                    for &(cid, sub, idx) in &self.corner_nodes {
                        if cid == id
                            && let Some(s) = nodes.subs.get_mut(sub)
                            && let Some(nd) = s.nodes.get_mut(idx)
                        {
                            nd.smooth = false;
                        }
                    }
                    let held = nodes.node(node_id).and_then(|n| match pick {
                        Pick::Anchor(_) => Some(n.pos),
                        Pick::Handle(_, HandleSide::In) => n.hin,
                        Pick::Handle(_, HandleSide::Out) => n.hout,
                    });
                    self.node_drag = Some(NodeEdit {
                        id,
                        pick,
                        nodes,
                        inverse: inv,
                        grab: held.map_or(Vec2::ZERO, |h| h - local),
                        before: editor.doc.clone(),
                        moved: false,
                    });
                }
                return;
            }
        }

        // Nothing under the pointer: pick another path, or clear the selection.
        self.selected_node = None;
        match self.pick(editor, p, tol_page).filter(|id| matches!(editor.doc.find(*id).map(|o| &o.kind), Some(ObjectKind::Path { .. }))) {
            Some(id) => {
                editor.select_only(id);
                *status = "Edit Points: drag a point or handle; click a line to add a point; Delete removes the selected point".into();
            }
            None => {
                editor.selection.clear();
                *status = "Edit Points needs one ungrouped path; click a path to edit its points".into();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn select_tool(
        &mut self,
        resp: &egui::Response,
        editor: &mut Editor,
        origin: Pos2,
        mods: egui::Modifiers,
        press: Option<Pos2>,
        press_doc: Option<Point>,
        pointer_doc: Option<Point>,
        settings: &Settings,
        status: &mut String,
    ) {
        let tol = PICK_PX / f64::from(self.view.zoom);
        if resp.drag_started_by(PointerButton::Primary)
            && let (Some(ps), Some(pd)) = (press, press_doc)
        {
            let sel_bounds = self.bounds_of(&editor.selection);
            let handle = sel_bounds.and_then(|b| self.handle_at(origin, b, ps).map(|h| (b, h)));
            self.preview = Affine::IDENTITY;
            self.drag = match handle {
                Some((b, Handle::Scale(i))) => {
                    let (fx, fy) = HANDLES[i];
                    Drag::Scale {
                        anchor: Point::new(b.x0 + b.width() * (1.0 - fx), b.y0 + b.height() * (1.0 - fy)),
                        start: Point::new(b.x0 + b.width() * fx, b.y0 + b.height() * fy),
                        sx_on: fx != 0.5,
                        sy_on: fy != 0.5,
                    }
                }
                Some((b, Handle::Rotate)) => {
                    let c = b.center();
                    Drag::Rotate { center: c, start_angle: (pd.y - c.y).atan2(pd.x - c.x) }
                }
                None => match self.pick(editor, pd, tol) {
                    Some(id) => {
                        if !editor.selection.contains(&id) {
                            if mods.shift {
                                editor.toggle_select(id);
                            } else {
                                editor.select_only(id);
                            }
                        }
                        (self.snap_xs, self.snap_ys) = self.snap_targets(editor, settings);
                        Drag::Move { start: pd, bounds: self.bounds_of(&editor.selection) }
                    }
                    None => {
                        self.current = pd;
                        Drag::Marquee { start: pd }
                    }
                },
            };
        }

        if resp.dragged_by(PointerButton::Primary)
            && let Some(cur) = pointer_doc
        {
            match self.drag {
                Drag::Move { start, bounds } => {
                    let mut d = cur - start;
                    if mods.shift {
                        if d.x.abs() > d.y.abs() {
                            d.y = 0.0;
                        } else {
                            d.x = 0.0;
                        }
                    }
                    if settings.snap_to_grid && settings.grid_spacing_mm > 0.0 {
                        let g = settings.grid_spacing_mm;
                        d = Vec2::new((d.x / g).round() * g, (d.y / g).round() * g);
                    }
                    self.snap_lines = (None, None);
                    if settings.smart_snapping
                        && !mods.alt
                        && let Some(b) = bounds
                    {
                        let (shift, x, y) = smart_snap(b + d, &self.snap_xs, &self.snap_ys, SMART_SNAP_PX / f64::from(self.view.zoom));
                        if mods.shift && d.x == 0.0 {
                            d.y += shift.y;
                            self.snap_lines = (None, y);
                        } else if mods.shift && d.y == 0.0 {
                            d.x += shift.x;
                            self.snap_lines = (x, None);
                        } else {
                            d += shift;
                            self.snap_lines = (x, y);
                        }
                    }
                    self.preview = Affine::translate(d);
                }
                Drag::Scale { anchor, start, sx_on, sy_on } => {
                    let ratio = |c: f64, s: f64, a: f64| if (s - a).abs() < 1e-9 { 1.0 } else { (c - a) / (s - a) };
                    let mut sx = if sx_on { ratio(cur.x, start.x, anchor.x) } else { 1.0 };
                    let mut sy = if sy_on { ratio(cur.y, start.y, anchor.y) } else { 1.0 };
                    if !mods.shift && sx_on && sy_on {
                        let s = sx.abs().max(sy.abs());
                        sx = s.copysign(sx);
                        sy = s.copysign(sy);
                    }
                    let clamp = |v: f64| if v.abs() < 1e-4 { 1e-4f64.copysign(v) } else { v };
                    self.preview = Affine::translate(anchor.to_vec2())
                        * Affine::scale_non_uniform(clamp(sx), clamp(sy))
                        * Affine::translate(-anchor.to_vec2());
                }
                Drag::Rotate { center, start_angle } => {
                    let mut a = (cur.y - center.y).atan2(cur.x - center.x) - start_angle;
                    if mods.shift {
                        let step = 15f64.to_radians();
                        a = (a / step).round() * step;
                    }
                    self.preview = Affine::translate(center.to_vec2()) * Affine::rotate(a) * Affine::translate(-center.to_vec2());
                }
                Drag::Marquee { .. } => self.current = cur,
                _ => {}
            }
        }

        if resp.drag_stopped() {
            let label = match self.drag {
                Drag::Move { .. } => Some("Move"),
                Drag::Scale { .. } => Some("Scale"),
                Drag::Rotate { .. } => Some("Rotate"),
                Drag::Marquee { start } => {
                    let r = Rect::from_points(start, self.current);
                    editor.select_in_rect(r, mods.shift);
                    None
                }
                _ => None,
            };
            if let Some(label) = label
                && self.preview != Affine::IDENTITY
                && let Err(e) = editor.transform_selected(label, self.preview)
            {
                *status = e.to_string();
            }
            self.preview = Affine::IDENTITY;
            self.drag = Drag::None;
            self.snap_lines = (None, None);
        }

        if resp.clicked()
            && let Some(p) = pointer_doc
        {
            match (self.pick(editor, p, tol), mods.shift) {
                (Some(id), true) => editor.toggle_select(id),
                (Some(id), false) => editor.select_only(id),
                (None, false) => editor.selection.clear(),
                (None, true) => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_tool(
        &mut self,
        tool: Tool,
        resp: &egui::Response,
        editor: &mut Editor,
        mods: egui::Modifiers,
        press_doc: Option<Point>,
        pointer_doc: Option<Point>,
        settings: &Settings,
        layer: LayerId,
    ) {
        if resp.drag_started_by(PointerButton::Primary)
            && let Some(p) = press_doc
        {
            let p = self.snap(p, settings);
            self.drag = Drag::Create { start: p };
            self.current = p;
        }
        if resp.dragged_by(PointerButton::Primary)
            && let (Drag::Create { start }, Some(cur)) = (self.drag, pointer_doc)
        {
            let mut c = self.snap(cur, settings);
            self.shape_shift = mods.shift;
            if mods.shift && tool != Tool::Polygon {
                let d = c - start;
                c = if tool == Tool::Line {
                    let step = std::f64::consts::FRAC_PI_4;
                    let a = (d.y.atan2(d.x) / step).round() * step;
                    start + Vec2::new(a.cos(), a.sin()) * d.hypot()
                } else {
                    let s = d.x.abs().max(d.y.abs());
                    start + Vec2::new(s.copysign(d.x), s.copysign(d.y))
                };
            }
            self.current = c;
        }
        if resp.drag_stopped()
            && let Drag::Create { start } = self.drag
        {
            self.drag = Drag::None;
            if let Some((name, path)) = self.creation_path(tool, start, self.current) {
                self.add_shape(editor, name, layer, path);
            }
        }
    }

    fn creation_path(&self, tool: Tool, a: Point, b: Point) -> Option<(&'static str, BezPath)> {
        let r = Rect::from_points(a, b);
        match tool {
            Tool::Rectangle if r.width() > 0.05 && r.height() > 0.05 => Some(("Rectangle", r.to_path(0.01))),
            Tool::Ellipse if r.width() > 0.05 && r.height() > 0.05 => {
                Some(("Ellipse", ss_geom::kurbo::Ellipse::from_rect(r).to_path(0.001)))
            }
            Tool::RoundedRect if r.width() > 0.05 && r.height() > 0.05 => {
                Some(("Rounded Rectangle", ss_geom::shapes::rounded_rect(r, self.corner_radius_mm)))
            }
            Tool::Polygon if a.distance(b) > 0.05 => {
                let angle = if self.shape_shift { -std::f64::consts::FRAC_PI_2 } else { (b - a).atan2() };
                let radius = a.distance(b);
                Some(if self.polygon_star {
                    ("Star", ss_geom::shapes::star(a, radius, self.polygon_sides, self.star_inner_ratio, angle))
                } else {
                    ("Polygon", ss_geom::shapes::polygon(a, radius, self.polygon_sides, angle))
                })
            }
            Tool::Line if a.distance(b) > 0.05 => {
                let mut p = BezPath::new();
                p.move_to(a);
                p.line_to(b);
                Some(("Line", p))
            }
            _ => None,
        }
    }

    fn polyline_tool(
        &mut self,
        resp: &egui::Response,
        editor: &mut Editor,
        origin: Pos2,
        pointer_doc: Option<Point>,
        settings: &Settings,
        layer: LayerId,
    ) {
        if let Some(p) = resp.hover_pos() {
            self.current = self.snap(self.view.to_doc(origin, p), settings);
        }
        if resp.double_clicked() {
            self.finish_polyline(editor, layer, false);
        } else if resp.clicked()
            && let Some(p) = pointer_doc
        {
            let p = self.snap(p, settings);
            let near_first = self.points.first().is_some_and(|f| {
                self.view.to_screen(origin, *f).distance(self.view.to_screen(origin, p)) <= 8.0
            });
            if self.points.len() >= 3 && near_first {
                self.finish_polyline(editor, layer, true);
            } else if self.points.last().is_none_or(|l| l.distance(p) > 1e-6) {
                self.points.push(p);
            }
        }
    }

    fn finish_polyline(&mut self, editor: &mut Editor, layer: LayerId, closed: bool) {
        let pts = std::mem::take(&mut self.points);
        if pts.len() < 2 {
            return;
        }
        let mut p = BezPath::new();
        p.move_to(pts[0]);
        for q in &pts[1..] {
            p.line_to(*q);
        }
        if closed {
            p.close_path();
        }
        self.add_shape(editor, "Polyline", layer, p);
    }

    /// Pen: click for a corner point, press and drag to pull out symmetric curve handles, click
    /// the first point to close. Enter, Esc or a double-click finish an open path.
    #[allow(clippy::too_many_arguments)]
    fn pen_tool(
        &mut self,
        resp: &egui::Response,
        editor: &mut Editor,
        origin: Pos2,
        press_doc: Option<Point>,
        pointer_doc: Option<Point>,
        settings: &Settings,
        layer: LayerId,
    ) {
        if let Some(p) = resp.hover_pos() {
            self.current = self.snap(self.view.to_doc(origin, p), settings);
        }
        if resp.double_clicked() {
            self.finish_pen(editor, layer, false);
            return;
        }
        let v = self.view;
        let near_first = |pen: &[PenNode], p: Point| pen.len() >= 2 && v.to_screen(origin, pen[0].pos).distance(v.to_screen(origin, p)) <= 8.0;
        if resp.drag_started_by(PointerButton::Primary)
            && let Some(p) = press_doc
        {
            let p = self.snap(p, settings);
            if near_first(&self.pen, p) {
                self.finish_pen(editor, layer, true);
                return;
            }
            self.pen.push(PenNode { pos: p, hin: None, hout: None });
            self.pen_dragging = true;
        }
        if self.pen_dragging
            && resp.dragged_by(PointerButton::Primary)
            && let Some(c) = pointer_doc
            && let Some(n) = self.pen.last_mut()
        {
            if v.to_screen(origin, c).distance(v.to_screen(origin, n.pos)) >= 3.0 {
                n.hout = Some(c);
                n.hin = Some(n.pos + (n.pos - c));
            } else {
                (n.hin, n.hout) = (None, None);
            }
        }
        if resp.drag_stopped() {
            self.pen_dragging = false;
        } else if resp.clicked()
            && let Some(p) = pointer_doc
        {
            let p = self.snap(p, settings);
            if near_first(&self.pen, p) {
                self.finish_pen(editor, layer, true);
            } else if self.pen.last().is_none_or(|l| l.pos.distance(p) > 1e-6) {
                self.pen.push(PenNode { pos: p, hin: None, hout: None });
            }
        }
    }

    /// Adds the Pen path drawn so far (closed back to its first point with `closed`).
    fn finish_pen(&mut self, editor: &mut Editor, layer: LayerId, closed: bool) {
        let nodes = std::mem::take(&mut self.pen);
        self.pen_dragging = false;
        if nodes.len() < 2 {
            return;
        }
        self.add_shape(editor, "Pen Path", layer, pen_path(&nodes, closed));
    }

    /// Tool Options of the Rounded Rectangle, Polygon / Star and Style Eyedropper tools.
    pub fn shape_options_ui(&mut self, ui: &mut egui::Ui, tool: Tool, unit: Units) {
        let (f, suffix) = crate::app::units(unit);
        match tool {
            Tool::RoundedRect => {
                ui.horizontal(|ui| {
                    ui.label("Corner radius");
                    let mut r = self.corner_radius_mm * f;
                    if ui.add(egui::DragValue::new(&mut r).range(0.0..=(100.0 * f)).speed(0.1 * f).suffix(format!(" {suffix}"))).changed() {
                        self.corner_radius_mm = r / f;
                    }
                });
                ui.weak("Drag on the mat to draw; Shift makes a square.");
            }
            Tool::Polygon => {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.polygon_star, false, "Polygon");
                    ui.selectable_value(&mut self.polygon_star, true, "Star");
                });
                let label = if self.polygon_star { "Points" } else { "Sides" };
                crate::panels::labeled_slider(
                    ui,
                    label,
                    egui::Slider::new(&mut self.polygon_sides, ss_geom::shapes::MIN_POLYGON_SIDES..=ss_geom::shapes::MAX_POLYGON_SIDES),
                );
                ui.add_enabled_ui(self.polygon_star, |ui| {
                    crate::panels::labeled_slider(
                        ui,
                        "Inner radius",
                        egui::Slider::new(&mut self.star_inner_ratio, ss_geom::shapes::MIN_STAR_INNER_RATIO..=ss_geom::shapes::MAX_STAR_INNER_RATIO)
                            .fixed_decimals(2),
                    )
                    .on_hover_text("Inner corners as a fraction of the tip radius");
                });
                ui.weak("Drag out from the center; Shift keeps a corner pointing up.");
            }
            Tool::StyleEyedropper => {
                match &self.new_shape_style {
                    Some(s) => {
                        ui.horizontal(|ui| {
                            ui.label("New shapes:");
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(34.0, 18.0), Sense::hover());
                            let p = ui.painter();
                            if let Some(fill) = s.fill {
                                p.rect_filled(rect, 2.0, color32(fill));
                            }
                            p.rect_stroke(rect, 2.0, Stroke::new(2.0, color32(s.stroke)), StrokeKind::Inside);
                            if !s.dash_mm.is_empty() {
                                ui.weak("dashed");
                            }
                        });
                        if ui.button("Use default style").on_hover_text("New shapes go back to the default red cut line").clicked() {
                            self.new_shape_style = None;
                        }
                    }
                    None => {
                        ui.weak("New shapes use the default style.");
                    }
                }
                ui.weak("Select shapes, then click another shape to copy its fill, line and dashes onto them. With nothing selected, the picked style is used for new shapes.");
            }
            _ => {}
        }
    }

    fn freehand_tool(
        &mut self,
        resp: &egui::Response,
        editor: &mut Editor,
        origin: Pos2,
        press_doc: Option<Point>,
        pointer_doc: Option<Point>,
        layer: LayerId,
    ) {
        if resp.drag_started_by(PointerButton::Primary)
            && let Some(p) = press_doc
        {
            self.points = vec![p];
            self.drag = Drag::Freehand;
        }
        if resp.dragged_by(PointerButton::Primary)
            && matches!(self.drag, Drag::Freehand)
            && let Some(p) = pointer_doc
            && self.points.last().is_some_and(|l| l.distance(p) * f64::from(self.view.zoom) >= 1.5)
        {
            self.points.push(p);
        }
        if resp.drag_stopped() && matches!(self.drag, Drag::Freehand) {
            self.drag = Drag::None;
            let mut pts = std::mem::take(&mut self.points);
            if pts.len() < 2 {
                return;
            }
            let (f, l) = (pts[0], pts[pts.len() - 1]);
            let closed = pts.len() > 3 && self.view.to_screen(origin, f).distance(self.view.to_screen(origin, l)) <= 10.0;
            if closed {
                pts.pop();
            }
            let opts = FitOptions { max_error: (1.0 / f64::from(self.view.zoom)).clamp(0.05, 2.0), ..FitOptions::default() };
            self.add_shape(editor, "Freehand", layer, fit_contour(&pts, closed, &opts));
        }
    }

    fn screen_points(&self, origin: Pos2, pts: &[Point], m: Affine) -> Vec<Pos2> {
        let mut out: Vec<Pos2> = Vec::with_capacity(pts.len());
        for &p in pts {
            let s = self.view.to_screen(origin, m * p);
            if out.last().is_none_or(|l| l.distance_sq(s) >= 0.5) {
                out.push(s);
            }
        }
        out
    }

    /// Nodes of the edited path: dark gray squares, the selected one white with its blue handles
    /// and its outgoing segment in red.
    fn paint_nodes(&self, painter: &egui::Painter, origin: Pos2, nodes: &NodePath, m: Affine, selected: Option<NodeId>) {
        let v = self.view;
        let screen = |p: Point| v.to_screen(origin, m * p);
        let sel_stroke = Stroke::new(1.0, SELECTION_COLOR);
        for (si, sub) in nodes.subs.iter().enumerate() {
            if let Some(NodeId { sub: s, index }) = selected
                && s == si
                && let Some(a) = sub.nodes.get(index)
            {
                let next = if index + 1 < sub.nodes.len() { Some(index + 1) } else if sub.closed { Some(0) } else { None };
                if let Some(b) = next.and_then(|j| sub.nodes.get(j)) {
                    let mut seg = BezPath::new();
                    seg.move_to(a.pos);
                    if a.hout.is_none() && b.hin.is_none() {
                        seg.line_to(b.pos);
                    } else {
                        seg.curve_to(a.hout.unwrap_or(a.pos), b.hin.unwrap_or(b.pos), b.pos);
                    }
                    for l in flatten(&seg, RENDER_TOLERANCE) {
                        let pts: Vec<Pos2> = l.points.iter().map(|p| screen(*p)).collect();
                        painter.add(Shape::line(pts, Stroke::new(2.5, Color32::from_rgb(0xe0, 0x20, 0x20))));
                    }
                }
            }
            for (ni, n) in sub.nodes.iter().enumerate() {
                let is_sel = selected == Some(NodeId { sub: si, index: ni });
                let c = screen(n.pos);
                if is_sel {
                    for h in [n.hin, n.hout].into_iter().flatten() {
                        let hp = screen(h);
                        painter.line_segment([c, hp], Stroke::new(1.0, Color32::from_rgb(0x30, 0x60, 0xff)));
                        painter.circle_filled(hp, 3.5, Color32::from_rgb(0x30, 0x60, 0xff));
                        painter.circle_stroke(hp, 3.5, Stroke::new(1.0, Color32::WHITE));
                    }
                }
                let node = egui::Rect::from_center_size(c, vec2(7.0, 7.0));
                painter.rect_filled(node, 0.0, if is_sel { Color32::WHITE } else { Color32::from_gray(70) });
                painter.rect_stroke(node, 0.0, sel_stroke, StrokeKind::Inside);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        origin: Pos2,
        editor: &Editor,
        settings: &Settings,
        tool: Tool,
        gesture: Option<&ToolGesture>,
    ) {
        let v = self.view;
        let dark = painter.ctx().global_style().visuals.dark_mode;
        painter.rect_filled(rect, 0.0, if dark { Color32::from_gray(38) } else { Color32::from_gray(200) });

        let page = &editor.doc.page;
        if let Some((w, h)) = self.mat.size_mm() {
            let mat = egui::Rect::from_min_max(
                v.to_screen(origin, Point::new(-8.0, -20.0)),
                v.to_screen(origin, Point::new(w + 8.0, h + 8.0)),
            );
            painter.rect_filled(mat, 3.0, Color32::from_gray(145));
            painter.rect_stroke(mat, 3.0, Stroke::new(1.0, Color32::from_gray(100)), StrokeKind::Inside);
        }
        let pr = egui::Rect::from_min_max(v.to_screen(origin, Point::ZERO), v.to_screen(origin, Point::new(page.width_mm, page.height_mm)));
        painter.rect_filled(pr.translate(vec2(3.0, 3.0)), 0.0, Color32::from_black_alpha(70));
        painter.rect_filled(pr, 0.0, Color32::WHITE);
        if let Some(bg) = &editor.doc.background
            && let Some(s) = self.image_shape(origin, bg, Affine::IDENTITY)
        {
            painter.add(s);
        }
        if settings.show_grid && settings.grid_spacing_mm > 0.0 {
            let g = settings.grid_spacing_mm;
            if g as f32 * v.zoom >= 8.0 {
                let minor = Stroke::new(1.0, Color32::from_gray(232));
                let major = Stroke::new(1.0, Color32::from_gray(210));
                let nx = (page.width_mm / g).floor() as i64;
                let ny = (page.height_mm / g).floor() as i64;
                for k in 1..=nx {
                    let x = k as f64 * g;
                    let s = if k % 5 == 0 { major } else { minor };
                    painter.line_segment([v.to_screen(origin, Point::new(x, 0.0)), v.to_screen(origin, Point::new(x, page.height_mm))], s);
                }
                for k in 1..=ny {
                    let y = k as f64 * g;
                    let s = if k % 5 == 0 { major } else { minor };
                    painter.line_segment([v.to_screen(origin, Point::new(0.0, y)), v.to_screen(origin, Point::new(page.width_mm, y))], s);
                }
            }
        }
        if page.show_cut_border && page.margin_mm > 0.0 {
            let m = page.margin_mm;
            let corners = [(m, m), (page.width_mm - m, m), (page.width_mm - m, page.height_mm - m), (m, page.height_mm - m), (m, m)]
                .map(|(x, y)| v.to_screen(origin, Point::new(x, y)));
            painter.extend(Shape::dashed_line(&corners, Stroke::new(1.0, Color32::from_rgb(230, 80, 80)), 6.0, 4.0));
        }
        if let Some(marks) = &page.registration {
            for r in regmark_rects(marks, page) {
                let sr = egui::Rect::from_two_pos(v.to_screen(origin, Point::new(r.x0, r.y0)), v.to_screen(origin, Point::new(r.x1, r.y1)));
                // Keep hairline marks visible when zoomed out.
                painter.rect_filled(sr.expand2(vec2((1.0 - sr.width()).max(0.0) / 2.0, (1.0 - sr.height()).max(0.0) / 2.0)), 0.0, Color32::BLACK);
            }
        }
        painter.rect_stroke(pr, 0.0, Stroke::new(1.0, Color32::from_gray(120)), StrokeKind::Outside);

        let visible = Rect::from_points(v.to_doc(origin, rect.min), v.to_doc(origin, rect.max));
        let selected: HashSet<ObjectId> = editor.selection.iter().copied().collect();
        let mut shapes = Vec::new();
        for o in editor.doc.visible_objects() {
            let Some(c) = self.cache.get(&o.id) else { continue };
            let sel = selected.contains(&o.id);
            let m = if sel { self.preview } else { Affine::IDENTITY };
            let Some(bb) = c.bbox.map(|b| if sel { transform_rect(m, b) } else { b }) else { continue };
            if !overlaps(bb, visible) {
                continue;
            }
            for (img, im) in o.page_images() {
                shapes.extend(self.image_shape(origin, img, m * im));
            }
            if !c.fill_indices.is_empty() {
                if let Some(pat) = &o.style.fill_pattern
                    && let Some(Some(tex)) = self.textures.get(&bytes_key(&pat.encoded, pat.width_px, pat.height_px))
                {
                    let mut mesh = egui::Mesh::with_texture(tex.id());
                    // Page point -> texture coordinates (1.0 = one tile).
                    let to_uv = match pat.transform {
                        Some(t) => {
                            let (w, h) = (f64::from(pat.width_px.max(1)), f64::from(pat.height_px.max(1)));
                            Affine::scale_non_uniform(1.0 / w, 1.0 / h) * (o.transform * Affine::new(t)).inverse()
                        }
                        None => Affine::scale_non_uniform(1.0 / pat.tile_width_mm.max(1.0), 1.0 / pat.tile_height_mm.max(1.0)),
                    };
                    mesh.vertices.extend(c.fill_verts.iter().map(|&pt| {
                        let uv = to_uv * pt;
                        egui::epaint::Vertex { pos: v.to_screen(origin, m * pt), uv: pos2(uv.x as f32, uv.y as f32), color: Color32::WHITE }
                    }));
                    mesh.indices.extend_from_slice(&c.fill_indices);
                    shapes.push(Shape::mesh(mesh));
                } else if let Some(grad) = &o.style.fill_gradient
                    && !grad.stops.is_empty()
                    && let Some(raw_b) = c.bbox
                {
                    let mut mesh = egui::Mesh::default();
                    let center = raw_b.center();
                    let rad = grad.angle_deg.to_radians();
                    let dir = Vec2::new(rad.cos(), rad.sin());
                    let half_span = (raw_b.width() * dir.x.abs() + raw_b.height() * dir.y.abs()) * 0.5;
                    let radius = (raw_b.width().hypot(raw_b.height()) * 0.5).max(1e-6);
                    mesh.vertices.extend(c.fill_verts.iter().map(|&pt| {
                        let t = if grad.radial {
                            (pt.distance(center) / radius).clamp(0.0, 1.0)
                        } else if half_span > 1e-6 {
                            (((pt - center).dot(dir) / (2.0 * half_span)) + 0.5).clamp(0.0, 1.0)
                        } else {
                            0.5
                        };
                        egui::epaint::Vertex {
                            pos: v.to_screen(origin, m * pt),
                            uv: egui::epaint::WHITE_UV,
                            color: color32(grad.sample(t)),
                        }
                    }));
                    mesh.indices.extend_from_slice(&c.fill_indices);
                    shapes.push(Shape::mesh(mesh));
                } else if let Some(fill) = o.style.fill
                    && fill.a > 0
                {
                    let mut mesh = egui::Mesh::default();
                    let fc = color32(fill);
                    mesh.vertices.extend(c.fill_verts.iter().map(|&pt| egui::epaint::Vertex {
                        pos: v.to_screen(origin, m * pt),
                        uv: egui::epaint::WHITE_UV,
                        color: fc,
                    }));
                    mesh.indices.extend_from_slice(&c.fill_indices);
                    shapes.push(Shape::mesh(mesh));
                }
            }
            if sel || o.style.stroke.a > 0 {
                let color = if o.style.stroke.a == 0 {
                    SELECTION_COLOR
                } else if o.cut == CutAction::NoCut {
                    Color32::from_gray(150)
                } else {
                    color32(o.style.stroke)
                };
                let width = if sel {
                    1.8
                } else if o.style.stroke_width_mm > 0.0 {
                    (o.style.stroke_width_mm as f32 * v.zoom).max(1.0)
                } else {
                    1.0
                };
                let stroke = Stroke::new(width, color);
                let dash_pair: Option<(f32, f32)> = if !o.style.dash_mm.is_empty() {
                    let on = (o.style.dash_mm[0] as f32 * v.zoom).clamp(2.0, 40.0);
                    let off = (o.style.dash_mm.get(1).copied().unwrap_or(o.style.dash_mm[0]) as f32 * v.zoom).clamp(2.0, 40.0);
                    Some((on, off))
                } else if o.cut == CutAction::Perforate {
                    Some(((2.0 * v.zoom).clamp(2.0, 40.0), (1.0 * v.zoom).clamp(2.0, 40.0)))
                } else {
                    None
                };
                for l in &c.lines {
                    let mut pts = self.screen_points(origin, &l.points, m);
                    if pts.len() < 2 {
                        continue;
                    }
                    if let Some((on, off)) = dash_pair {
                        if l.closed {
                            pts.push(pts[0]);
                        }
                        shapes.extend(Shape::dashed_line(&pts, stroke, on, off));
                    } else {
                        shapes.push(if l.closed { Shape::closed_line(pts, stroke) } else { Shape::line(pts, stroke) });
                    }
                }
            }
        }
        for s in &self.overlay {
            let pts = self.screen_points(origin, s, Affine::IDENTITY);
            if pts.len() >= 2 {
                shapes.push(Shape::line(pts, Stroke::new(1.5, OVERLAY_COLOR)));
            }
        }
        painter.extend(shapes);

        let p0 = v.to_screen(origin, Point::ZERO);
        let axis_line = |vertical: bool, mm: f64, stroke: Stroke| {
            if vertical {
                let x = p0.x + mm as f32 * v.zoom;
                painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], stroke);
            } else {
                let y = p0.y + mm as f32 * v.zoom;
                painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], stroke);
            }
        };
        if settings.show_guides {
            for (i, g) in editor.doc.guides.iter().enumerate() {
                if self.guide_drag.is_none_or(|d| d.index != Some(i)) {
                    axis_line(g.vertical, g.position_mm, Stroke::new(1.0, GUIDE_COLOR));
                }
            }
            if let Some(d) = self.guide_drag {
                axis_line(d.vertical, d.pos_mm, Stroke::new(1.5, GUIDE_COLOR));
            }
        }
        let snap_stroke = Stroke::new(1.0, SNAP_COLOR);
        if let Some(x) = self.snap_lines.0 {
            axis_line(true, x, snap_stroke);
        }
        if let Some(y) = self.snap_lines.1 {
            axis_line(false, y, snap_stroke);
        }

        let sel_stroke = Stroke::new(1.0, SELECTION_COLOR);
        if tool == Tool::EditPoints
            && let Some((id, m)) = Self::sole_path(editor)
            && let Some(nodes) = editor.path_nodes(id)
        {
            self.paint_nodes(painter, origin, &nodes, m, self.valid_node(editor).map(|(_, n)| n));
        }
        if tool == Tool::Select
            && let Some(b) = self.bounds_of(&editor.selection).map(|b| transform_rect(self.preview, b))
        {
            let corners = [(b.x0, b.y0), (b.x1, b.y0), (b.x1, b.y1), (b.x0, b.y1), (b.x0, b.y0)]
                .map(|(x, y)| v.to_screen(origin, Point::new(x, y)));
            painter.extend(Shape::dashed_line(&corners, sel_stroke, 5.0, 3.0));
            let top = v.to_screen(origin, Point::new(b.center().x, b.y0));
            let rot = top - vec2(0.0, ROTATE_OFFSET);
            painter.line_segment([top, rot], sel_stroke);
            painter.circle_filled(rot, HANDLE_HALF + 1.0, Color32::WHITE);
            painter.circle_stroke(rot, HANDLE_HALF + 1.0, sel_stroke);
            for (fx, fy) in HANDLES {
                let c = v.to_screen(origin, Point::new(b.x0 + b.width() * fx, b.y0 + b.height() * fy));
                let r = egui::Rect::from_center_size(c, vec2(HANDLE_HALF * 2.0, HANDLE_HALF * 2.0));
                painter.rect_filled(r, 0.0, Color32::WHITE);
                painter.rect_stroke(r, 0.0, sel_stroke, StrokeKind::Inside);
            }
        }
        match self.drag {
            Drag::Marquee { start } => {
                let r = egui::Rect::from_two_pos(v.to_screen(origin, start), v.to_screen(origin, self.current));
                painter.rect_filled(r, 0.0, SELECTION_COLOR.gamma_multiply(0.12));
                painter.rect_stroke(r, 0.0, sel_stroke, StrokeKind::Inside);
            }
            Drag::Create { start } => {
                if let Some((_, path)) = self.creation_path(tool, start, self.current) {
                    for l in flatten(&path, RENDER_TOLERANCE) {
                        let pts = self.screen_points(origin, &l.points, Affine::IDENTITY);
                        painter.add(if l.closed { Shape::closed_line(pts, sel_stroke) } else { Shape::line(pts, sel_stroke) });
                    }
                }
            }
            Drag::Freehand => {
                painter.add(Shape::line(self.screen_points(origin, &self.points, Affine::IDENTITY), sel_stroke));
            }
            _ => {}
        }
        if let Some((wid, tex)) = &self.wand_overlay
            && let Some(obj) = editor.doc.find(*wid)
            && let ObjectKind::Image(img) = &obj.kind
        {
            painter.add(self.textured_quad(origin, tex.id(), img.visible_placement(), obj.transform));
        }
        if let Some(cid) = self.crop_image
            && let Some(obj) = editor.doc.find(cid)
            && let ObjectKind::Image(img) = &obj.kind
        {
            let fr = img.placement();
            let [u0, v0, u1, v1] = self.crop_pending.unwrap_or_else(|| img.crop_uv());
            let sub = Rect::new(fr.x0 + fr.width() * u0, fr.y0 + fr.height() * v0, fr.x0 + fr.width() * u1, fr.y0 + fr.height() * v1);
            if let Some(Some(tex)) = self.textures.get(&image_key(img)) {
                // Everything outside the rectangle is darkened; the inside is redrawn at full brightness.
                painter.add(self.textured_quad_uv(origin, tex.id(), fr, [0.0, 0.0, 1.0, 1.0], obj.transform, Color32::from_gray(70)));
                painter.add(self.textured_quad_uv(origin, tex.id(), sub, [u0, v0, u1, v1], obj.transform, Color32::WHITE));
            }
            let amber = Color32::from_rgb(0xff, 0xb0, 0x20);
            let at = |x: f64, y: f64| v.to_screen(origin, obj.transform * Point::new(x, y));
            let corners = [(sub.x0, sub.y0), (sub.x1, sub.y0), (sub.x1, sub.y1), (sub.x0, sub.y1), (sub.x0, sub.y0)].map(|(x, y)| at(x, y));
            painter.add(Shape::line(corners.to_vec(), Stroke::new(3.0, Color32::from_black_alpha(160))));
            painter.extend(Shape::dashed_line(&corners, Stroke::new(2.0, amber), 6.0, 4.0));
            let guide = Stroke::new(1.0, Color32::from_white_alpha(90));
            for t in [1.0 / 3.0, 2.0 / 3.0] {
                painter.line_segment([at(sub.x0 + sub.width() * t, sub.y0), at(sub.x0 + sub.width() * t, sub.y1)], guide);
                painter.line_segment([at(sub.x0, sub.y0 + sub.height() * t), at(sub.x1, sub.y0 + sub.height() * t)], guide);
            }
            for (fx, fy) in HANDLES {
                let p = at(sub.x0 + sub.width() * fx, sub.y0 + sub.height() * fy);
                let hr = egui::Rect::from_center_size(p, vec2(9.0, 9.0));
                painter.rect_filled(hr, 1.0, amber);
                painter.rect_stroke(hr, 1.0, Stroke::new(1.0, Color32::BLACK), StrokeKind::Inside);
            }
        }
        let wand_ants = self.wand_overlay.is_some();
        for line in &self.trace_preview {
            let mut pts = self.screen_points(origin, line, Affine::IDENTITY);
            if pts.len() >= 3 {
                if wand_ants {
                    pts.push(pts[0]);
                    painter.add(Shape::line(pts.clone(), Stroke::new(1.5, Color32::from_rgb(0x10, 0x20, 0x30))));
                    painter.extend(Shape::dashed_line(&pts, Stroke::new(1.5, Color32::from_rgb(0x30, 0xe8, 0xff)), 5.0, 5.0));
                } else {
                    painter.add(Shape::closed_line(pts, Stroke::new(1.5, Color32::from_rgb(0xd0, 0x30, 0xc0))));
                }
            }
        }
        if let Some(gesture) = gesture {
            let mods = painter.ctx().input(|i| i.modifiers);
            match tool {
                Tool::Knife => {
                    let cut = knife_cut_points(gesture, mods);
                    let pts = self.screen_points(origin, &cut, Affine::IDENTITY);
                    if cut.len() >= 2 && pts.len() >= 2 {
                        painter.add(Shape::line(pts, Stroke::new(2.0, Color32::RED)));
                    }
                }
                Tool::Eraser => {
                    let radius = self.eraser_radius_mm as f32 * v.zoom;
                    let ink = Color32::from_rgba_unmultiplied(230, 80, 80, 100);
                    let pts = self.screen_points(origin, &gesture.points, Affine::IDENTITY);
                    if pts.len() >= 2 {
                        painter.add(Shape::line(pts, Stroke::new(radius * 2.0, ink)));
                    }
                    let c = v.to_screen(origin, gesture.current);
                    match self.eraser_shape {
                        BrushShape::Round => {
                            painter.circle_filled(c, radius, ink);
                            painter.circle_stroke(c, radius, Stroke::new(1.0, Color32::RED));
                        }
                        BrushShape::Square => {
                            let r = egui::Rect::from_center_size(c, vec2(radius * 2.0, radius * 2.0));
                            painter.rect_filled(r, 0.0, ink);
                            painter.rect_stroke(r, 0.0, Stroke::new(1.0, Color32::RED), StrokeKind::Inside);
                        }
                    }
                }
                _ => {}
            }
        }
        if tool == Tool::Polyline && !self.points.is_empty() {
            let mut pts = self.screen_points(origin, &self.points, Affine::IDENTITY);
            pts.push(v.to_screen(origin, self.current));
            painter.add(Shape::line(pts, sel_stroke));
            painter.circle_stroke(v.to_screen(origin, self.points[0]), 6.0, sel_stroke);
        }
        if tool == Tool::Pen && !self.pen.is_empty() {
            let mut path = pen_path(&self.pen, false);
            if !self.pen_dragging
                && let Some(last) = self.pen.last()
            {
                match last.hout {
                    Some(h) => path.curve_to(h, self.current, self.current),
                    None => path.line_to(self.current),
                }
            }
            for l in flatten(&path, RENDER_TOLERANCE) {
                let pts = self.screen_points(origin, &l.points, Affine::IDENTITY);
                if pts.len() >= 2 {
                    painter.add(Shape::line(pts, sel_stroke));
                }
            }
            for n in &self.pen {
                let r = egui::Rect::from_center_size(v.to_screen(origin, n.pos), vec2(6.0, 6.0));
                painter.rect_filled(r, 0.0, Color32::WHITE);
                painter.rect_stroke(r, 0.0, sel_stroke, StrokeKind::Inside);
            }
            if let Some(n) = self.pen.last() {
                let c = v.to_screen(origin, n.pos);
                for h in [n.hin, n.hout].into_iter().flatten() {
                    let hp = v.to_screen(origin, h);
                    painter.line_segment([c, hp], Stroke::new(1.0, Color32::from_rgb(0x30, 0x60, 0xff)));
                    painter.circle_filled(hp, 3.0, Color32::from_rgb(0x30, 0x60, 0xff));
                }
            }
            painter.circle_stroke(v.to_screen(origin, self.pen[0].pos), 6.0, sel_stroke);
        }
        if settings.show_rulers {
            self.paint_rulers(painter, rect, origin, settings.units, dark);
        }
    }

    /// Rulers along the top and left edges, measured from the page's top-left corner, with a
    /// hairline at the pointer position.
    fn paint_rulers(&self, painter: &egui::Painter, rect: egui::Rect, origin: Pos2, units: Units, dark: bool) {
        let v = self.view;
        let (bg, fg) = if dark { (Color32::from_gray(50), Color32::from_gray(200)) } else { (Color32::from_gray(236), Color32::from_gray(70)) };
        let top = egui::Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + RULER_PX));
        let left = egui::Rect::from_min_max(rect.min, pos2(rect.left() + RULER_PX, rect.bottom()));
        painter.rect_filled(top, 0.0, bg);
        painter.rect_filled(left, 0.0, bg);
        let edge = Stroke::new(1.0, fg.gamma_multiply(0.5));
        painter.line_segment([pos2(rect.left(), top.bottom()), pos2(rect.right(), top.bottom())], edge);
        painter.line_segment([pos2(left.right(), rect.top()), pos2(left.right(), rect.bottom())], edge);
        let font = egui::FontId::proportional(9.0);
        let p0 = v.to_screen(origin, Point::ZERO);
        let (d0, d1) = (v.to_doc(origin, rect.min), v.to_doc(origin, rect.max));
        let lengths = [RULER_PX * 0.6, RULER_PX * 0.4, RULER_PX * 0.22];
        let tick = Stroke::new(1.0, fg);
        let (ticks, unit) = ruler_ticks(units, f64::from(v.zoom), d0.x, d1.x);
        for t in &ticks {
            let x = p0.x + t.mm as f32 * v.zoom;
            if x < left.right() || x > rect.right() {
                continue;
            }
            painter.line_segment([pos2(x, top.bottom() - lengths[t.level as usize]), pos2(x, top.bottom())], tick);
            if let Some(l) = &t.label {
                painter.text(pos2(x + 2.0, top.top() + 1.0), egui::Align2::LEFT_TOP, l, font.clone(), fg);
            }
        }
        let (ticks, _) = ruler_ticks(units, f64::from(v.zoom), d0.y, d1.y);
        for t in &ticks {
            let y = p0.y + t.mm as f32 * v.zoom;
            if y < top.bottom() || y > rect.bottom() {
                continue;
            }
            painter.line_segment([pos2(left.right() - lengths[t.level as usize], y), pos2(left.right(), y)], tick);
            if let Some(l) = &t.label {
                let galley = painter.layout_no_wrap(l.clone(), font.clone(), fg);
                painter.add(egui::epaint::TextShape::new(pos2(left.left() + 1.0, y - 2.0), galley, fg).with_angle(-std::f32::consts::FRAC_PI_2));
            }
        }
        if let Some(c) = self.cursor_mm {
            let s = v.to_screen(origin, c);
            let hair = Stroke::new(1.0, SELECTION_COLOR);
            if s.x > left.right() && s.x < rect.right() {
                painter.line_segment([pos2(s.x, top.top()), pos2(s.x, top.bottom())], hair);
            }
            if s.y > top.bottom() && s.y < rect.bottom() {
                painter.line_segment([pos2(left.left(), s.y), pos2(left.right(), s.y)], hair);
            }
        }
        let corner = egui::Rect::from_min_size(rect.min, vec2(RULER_PX, RULER_PX));
        painter.rect_filled(corner, 0.0, bg);
        painter.text(corner.center(), egui::Align2::CENTER_CENTER, unit, egui::FontId::proportional(8.0), fg);
    }
}

fn context_menu(ui: &mut egui::Ui, editor: &Editor, actions: &mut Vec<Action>) {
    let any = !editor.selection.is_empty();
    let many = editor.selection.len() >= 2;
    let items: [(&str, Action, bool); 12] = [
        ("Cut", Action::Cut, any),
        ("Copy", Action::Copy, any),
        ("Paste", Action::Paste, true),
        ("Duplicate", Action::Duplicate, any),
        ("Delete", Action::Delete, any),
        ("Group", Action::Group, many),
        ("Ungroup", Action::Ungroup, any),
        ("Weld", Action::Weld, many),
        ("Make Compound Path", Action::MakeCompound, many),
        ("Release Compound Path", Action::ReleaseCompound, any),
        ("Bring to front", Action::Reorder { front: true, all: true }, any),
        ("Send to back", Action::Reorder { front: false, all: true }, any),
    ];
    for (label, action, enabled) in items {
        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
            actions.push(action);
            ui.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers};
    use ss_geom::PathEl;

    /// Drives `Canvas::show` with synthetic pointer and key events on an 800 × 600 point screen.
    struct Harness {
        ctx: egui::Context,
        canvas: Canvas,
        ed: Editor,
        tools: ToolState,
        settings: Settings,
        time: f64,
        mods: Modifiers,
        status: String,
        actions: Vec<Action>,
    }

    impl Harness {
        fn new(tool: Tool) -> Self {
            let settings = Settings { snap_to_grid: false, ..Settings::default() };
            let mut tools = ToolState::default();
            tools.set_active(tool);
            let mut h = Self {
                ctx: egui::Context::default(),
                canvas: Canvas::default(),
                ed: Editor::new(Document::default()),
                tools,
                settings,
                time: 0.0,
                mods: Modifiers::NONE,
                status: String::new(),
                actions: Vec::new(),
            };
            h.frame(vec![]);
            h
        }

        fn frame_dt(&mut self, mut events: Vec<Event>, dt: f64) {
            self.time += dt;
            events.insert(0, Event::ModifiersChanged(self.mods));
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let layer = self.ed.doc.default_layer();
            let out = self.ctx.run_ui(raw, |ui| {
                self.canvas.show(ui, &mut self.ed, &mut self.tools, &self.settings, layer, &mut self.actions, &mut self.status);
            });
            out.drop_without_applying_deltas();
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.frame_dt(events, 0.2);
        }

        fn set_tool(&mut self, tool: Tool) {
            self.tools.set_active(tool);
            self.canvas.cancel_interaction();
        }

        fn at(&self, x: f64, y: f64) -> Pos2 {
            self.canvas.view.to_screen(self.canvas.last_rect.center(), Point::new(x, y))
        }

        fn button(&self, pos: Pos2, pressed: bool) -> Event {
            Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: self.mods }
        }

        fn press(&mut self, s: Pos2) {
            let e = self.button(s, true);
            self.frame(vec![Event::PointerMoved(s), e]);
        }

        fn move_to(&mut self, s: Pos2) {
            self.frame(vec![Event::PointerMoved(s)]);
        }

        fn release(&mut self, s: Pos2) {
            let e = self.button(s, false);
            self.frame(vec![Event::PointerMoved(s), e]);
        }

        fn click(&mut self, s: Pos2) {
            self.press(s);
            self.release(s);
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.press(from);
            self.move_to(from.lerp(to, 0.5));
            self.move_to(to);
            self.release(to);
        }

        fn key(&mut self, key: Key) {
            self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: self.mods }]);
        }

        fn square(&mut self, x: f64, y: f64, s: f64) -> ObjectId {
            let l = self.ed.doc.default_layer();
            self.ed.add(Object::path("sq", l, Rect::new(x, y, x + s, y + s).to_path(0.01)))
        }

        fn bounds(&self, id: ObjectId) -> Rect {
            self.ed.doc.find(id).unwrap().bounds().unwrap()
        }

        fn newest_path(&self) -> BezPath {
            match &self.ed.doc.objects.last().unwrap().kind {
                ObjectKind::Path { path, .. } => (*path.0).clone(),
                _ => panic!("not a path"),
            }
        }
    }

    fn corners(p: &BezPath) -> usize {
        p.elements().iter().filter(|e| matches!(e, PathEl::MoveTo(_) | PathEl::LineTo(_) | PathEl::CurveTo(..))).count()
    }

    #[test]
    fn ruler_ticks_adapt_to_zoom_and_units() {
        let labels = |t: &[RulerTick]| t.iter().filter_map(|t| t.label.clone()).collect::<Vec<_>>();
        // Zoomed out, a millimeter ruler counts in centimeters.
        let (t, unit) = ruler_ticks(Units::Mm, 2.0, 0.0, 100.0);
        assert_eq!(unit, "cm");
        assert_eq!(labels(&t), ["0", "5", "10"]);
        assert!(t.iter().any(|t| t.level == 2 && (t.mm - 5.0).abs() < 1e-9), "5 mm minor ticks");
        // Zoomed in it counts in millimeters with half-millimeter ticks.
        let (t, unit) = ruler_ticks(Units::Mm, 20.0, 0.0, 10.0);
        assert_eq!(unit, "mm");
        assert_eq!(labels(&t), ["0", "5", "10"]);
        assert!(t.iter().any(|t| (t.mm - 0.5).abs() < 1e-9));
        // Inches at 100 % subdivide to sixteenths with a half-inch mark.
        let (t, unit) = ruler_ticks(Units::Inch, f64::from(ACTUAL_SIZE_ZOOM), 0.0, 50.8);
        assert_eq!(unit, "in");
        assert_eq!(labels(&t), ["0", "1", "2"]);
        assert!(t.iter().any(|t| t.level == 1 && (t.mm - 12.7).abs() < 1e-9));
        assert_eq!(t.iter().filter(|t| t.mm < 25.4 - 1e-9).count(), 16);
        // Labels never crowd closer than about 50 points at any zoom.
        for zoom in [0.05, 0.3, 1.0, 3.78, 12.0, 80.0, 400.0] {
            for units in [Units::Mm, Units::Inch] {
                let (t, _) = ruler_ticks(units, zoom, -100.0, 400.0);
                let majors: Vec<f64> = t.iter().filter(|t| t.label.is_some()).map(|t| t.mm).collect();
                for w in majors.windows(2) {
                    assert!((w[1] - w[0]) * zoom >= 49.9, "{units:?} at {zoom}: labels {:.2} pt apart", (w[1] - w[0]) * zoom);
                }
            }
        }
        // Negative positions (left of the page) are labeled too.
        let (t, _) = ruler_ticks(Units::Mm, 2.0, -60.0, 0.0);
        assert_eq!(labels(&t), ["-5", "0"]);
    }

    #[test]
    fn smart_snap_pulls_the_nearest_edge_or_center_within_tolerance() {
        let r = Rect::new(10.0, 10.0, 30.0, 20.0);
        let (d, x, y) = smart_snap(r, &[31.5, 50.0], &[16.0], 2.0);
        assert_eq!((d, x, y), (Vec2::new(1.5, 1.0), Some(31.5), Some(16.0)), "right edge to 31.5, center to 16");
        let (d, x, y) = smart_snap(r, &[33.0], &[], 2.0);
        assert_eq!((d, x, y), (Vec2::ZERO, None, None), "targets out of reach are ignored");
        let (d, _, _) = smart_snap(r, &[9.0, 20.5], &[], 2.0);
        assert_eq!(d.x, 0.5, "the closest of several candidates wins (center to 20.5)");
    }

    #[test]
    fn pen_path_is_straight_between_corners_and_curved_at_handles() {
        let c = |x, y| PenNode { pos: Point::new(x, y), hin: None, hout: None };
        let open = pen_path(&[c(0.0, 0.0), c(10.0, 0.0), c(10.0, 10.0)], false);
        assert!(open.elements().iter().all(|e| !matches!(e, PathEl::CurveTo(..) | PathEl::ClosePath)));
        let smooth = PenNode { pos: Point::new(10.0, 0.0), hin: Some(Point::new(5.0, -5.0)), hout: Some(Point::new(15.0, 5.0)) };
        let closed = pen_path(&[c(0.0, 0.0), smooth, c(10.0, 10.0)], true);
        let curves = closed.elements().iter().filter(|e| matches!(e, PathEl::CurveTo(..))).count();
        assert_eq!(curves, 2, "both segments touching the smooth point curve");
        assert!(matches!(closed.elements().last(), Some(PathEl::ClosePath)));
        assert!(pen_path(&[], true).elements().is_empty());
    }

    #[test]
    fn guides_come_out_of_the_rulers_move_and_go_back() {
        let mut h = Harness::new(Tool::Select);
        let x = h.at(80.0, 0.0).x;
        // Out of the top ruler and onto the mat: a horizontal guide where the pointer let go.
        let drop = h.at(80.0, 50.0);
        h.press(pos2(x, RULER_PX / 2.0));
        h.move_to(pos2(x, 80.0));
        h.move_to(drop);
        assert!(h.ed.doc.guides.is_empty(), "nothing is added before the drop");
        h.release(drop);
        assert_eq!(h.ed.doc.guides, [Guide { vertical: false, position_mm: 50.0 }]);
        // Dragging the guide moves it.
        let to = h.at(120.0, 100.0);
        h.drag(drop, to);
        assert_eq!(h.ed.doc.guides, [Guide { vertical: false, position_mm: 100.0 }]);
        // A vertical one comes out of the left ruler.
        h.drag(pos2(RULER_PX / 2.0, h.at(0.0, 200.0).y), h.at(30.0, 200.0));
        assert_eq!(h.ed.doc.guides[1], Guide { vertical: true, position_mm: 30.0 });
        // Dragged back onto a ruler, a guide is removed.
        h.drag(to, pos2(to.x, RULER_PX / 2.0));
        assert_eq!(h.ed.doc.guides, [Guide { vertical: true, position_mm: 30.0 }]);
        // Double-clicking a guide removes it too.
        let g = h.at(30.0, 150.0);
        for pressed in [true, false, true, false] {
            let e = h.button(g, pressed);
            h.frame_dt(vec![Event::PointerMoved(g), e], 0.05);
        }
        assert!(h.ed.doc.guides.is_empty(), "{}", h.status);
        let labels: Vec<String> = std::iter::from_fn(|| h.ed.undo()).collect();
        assert_eq!(labels, ["Remove Guide", "Remove Guide", "Add Guide", "Move Guide", "Add Guide"]);
        // A drag that starts on a ruler never reaches the tools.
        h.set_tool(Tool::Rectangle);
        h.drag(pos2(300.0, RULER_PX / 2.0), pos2(300.0, RULER_PX / 3.0));
        h.drag(pos2(RULER_PX / 3.0, 300.0), pos2(RULER_PX / 2.0, 400.0));
        assert!(h.ed.doc.objects.is_empty() && h.ed.doc.guides.is_empty());
        // With guides hidden, rulers do not make new ones.
        h.settings.show_guides = false;
        h.set_tool(Tool::Select);
        h.drag(pos2(x, RULER_PX / 2.0), drop);
        assert!(h.ed.doc.guides.is_empty());
    }

    #[test]
    fn moving_snaps_to_guides_and_objects_unless_alt_is_held() {
        let mut h = Harness::new(Tool::Select);
        let id = h.square(10.0, 10.0, 20.0);
        let other = h.square(100.0, 60.0, 10.0);
        h.ed.add_guide(Guide { vertical: true, position_mm: 50.0 }).unwrap();
        // Moved 18 mm right, the right edge comes within 3 mm (6 points) of the guide and lands on it.
        h.press(h.at(20.0, 20.0));
        h.move_to(h.at(29.0, 20.0));
        h.move_to(h.at(38.0, 20.0));
        assert_eq!(h.canvas.snap_lines.0, Some(50.0), "the guide lights up while snapped");
        h.release(h.at(38.0, 20.0));
        let b = h.bounds(id);
        assert!((b.x1 - 50.0).abs() < 1e-9 && (b.y0 - 10.0).abs() < 1e-9, "{b:?}");
        assert_eq!(h.canvas.snap_lines, (None, None), "indicators disappear on release");
        // Alt moves freely.
        h.mods = Modifiers::ALT;
        h.press(h.at(40.0, 20.0));
        h.move_to(h.at(60.0, 20.0));
        h.move_to(h.at(42.5, 20.0));
        h.release(h.at(42.5, 20.0));
        h.mods = Modifiers::NONE;
        assert!((h.bounds(id).x1 - 52.5).abs() < 1e-9, "{:?}", h.bounds(id));
        // Another object's edge and the page center are targets too.
        h.drag(h.at(40.0, 20.0), h.at(40.0, 69.0));
        let b = h.bounds(id);
        assert!((b.y1 - 70.0).abs() < 1e-9 || (b.y0 - 60.0).abs() < 1e-9 || (b.center().y - 65.0).abs() < 1e-9, "{b:?} vs {:?}", h.bounds(other));
        h.settings.smart_snapping = false;
        let before = h.bounds(id);
        h.drag(h.at(40.0, 65.0), h.at(41.0, 85.0));
        let after = h.bounds(id);
        assert!(((after.x0 - before.x0) - 1.0).abs() < 1e-9 && ((after.y0 - before.y0) - 20.0).abs() < 1e-9, "snapping off moves exactly");
    }

    #[test]
    fn pen_clicks_corners_drags_curves_and_closes_on_the_first_point() {
        let mut h = Harness::new(Tool::Pen);
        h.click(h.at(20.0, 20.0));
        h.click(h.at(60.0, 20.0));
        // Press and drag pulls symmetric handles out of the new point.
        h.press(h.at(60.0, 60.0));
        h.move_to(h.at(70.0, 60.0));
        h.move_to(h.at(80.0, 60.0));
        h.release(h.at(80.0, 60.0));
        let last = *h.canvas.pen.last().unwrap();
        assert_eq!((last.hout, last.hin), (Some(Point::new(80.0, 60.0)), Some(Point::new(40.0, 60.0))));
        assert!(h.ed.doc.objects.is_empty(), "nothing is added until the path is finished");
        // Clicking the first point closes the path.
        h.click(h.at(20.0, 20.0));
        assert_eq!(h.ed.doc.objects.len(), 1);
        let p = h.newest_path();
        assert!(matches!(p.elements().last(), Some(PathEl::ClosePath)));
        assert_eq!(p.elements().iter().filter(|e| matches!(e, PathEl::CurveTo(..))).count(), 2);
        assert!(h.canvas.pen.is_empty());
        assert_eq!(h.ed.history.undo_label(), Some("Add"));
        // Enter finishes an open path; Esc does too.
        h.click(h.at(100.0, 20.0));
        h.click(h.at(140.0, 20.0));
        h.key(Key::Enter);
        assert_eq!(h.ed.doc.objects.len(), 2);
        assert!(!matches!(h.newest_path().elements().last(), Some(PathEl::ClosePath)));
        h.click(h.at(100.0, 80.0));
        h.click(h.at(140.0, 80.0));
        h.click(h.at(140.0, 120.0));
        h.key(Key::Escape);
        assert_eq!(h.ed.doc.objects.len(), 3);
        assert_eq!(corners(&h.newest_path()), 3);
        // A single point is not a path.
        h.click(h.at(200.0, 200.0));
        h.key(Key::Enter);
        assert_eq!(h.ed.doc.objects.len(), 3);
    }

    #[test]
    fn rounded_rectangle_and_polygon_tools_use_their_options() {
        let mut h = Harness::new(Tool::RoundedRect);
        h.canvas.corner_radius_mm = 5.0;
        h.drag(h.at(10.0, 10.0), h.at(50.0, 40.0));
        let p = h.newest_path();
        let b = p.bounding_box();
        assert!((b.width() - 40.0).abs() < 1e-6 && (b.height() - 30.0).abs() < 1e-6, "{b:?}");
        assert_eq!(p.elements().iter().filter(|e| matches!(e, PathEl::CurveTo(..))).count(), 4, "four round corners");
        assert_eq!(h.ed.doc.objects.last().unwrap().name, "Rounded Rectangle");

        h.set_tool(Tool::Polygon);
        h.canvas.polygon_sides = 5;
        h.drag(h.at(100.0, 100.0), h.at(100.0, 80.0));
        let p = h.newest_path();
        assert_eq!(corners(&p), 5);
        let top = p.bounding_box();
        assert!((top.y0 - 80.0).abs() < 1e-6, "the first corner sits under the pointer: {top:?}");
        h.canvas.polygon_star = true;
        h.canvas.star_inner_ratio = 0.4;
        h.mods = Modifiers::SHIFT;
        h.drag(h.at(200.0, 100.0), h.at(220.0, 100.0));
        h.mods = Modifiers::NONE;
        let p = h.newest_path();
        assert_eq!(corners(&p), 10, "a five-point star has ten corners");
        assert!((p.bounding_box().y0 - 80.0).abs() < 1e-6, "Shift keeps a tip pointing straight up");
        assert_eq!(h.ed.doc.objects.last().unwrap().name, "Star");
    }

    #[test]
    fn eyedropper_copies_style_onto_the_selection_or_onto_new_shapes() {
        let mut h = Harness::new(Tool::StyleEyedropper);
        let a = h.square(10.0, 10.0, 20.0);
        let b = h.square(60.0, 60.0, 20.0);
        let blue = Style { dash_mm: vec![2.0, 1.0], ..Style::paper(ss_doc::Rgba::rgb(0, 0, 200)) };
        h.ed.doc.find_mut(b).unwrap().style = blue.clone();
        h.ed.select_only(a);
        h.click(h.at(70.0, 70.0));
        assert_eq!(h.ed.doc.find(a).unwrap().style, blue, "{}", h.status);
        assert_eq!(h.ed.selection, [a], "the eyedropper does not change the selection");
        assert_eq!(h.ed.undo().as_deref(), Some("Match Style"));
        assert_eq!(h.ed.doc.find(a).unwrap().style, Style::default(), "one undo step restores it");
        h.ed.redo();
        // With nothing selected the style is kept for new shapes.
        h.ed.selection.clear();
        h.click(h.at(70.0, 70.0));
        assert_eq!(h.canvas.new_shape_style.as_ref(), Some(&blue));
        h.set_tool(Tool::Rectangle);
        h.drag(h.at(120.0, 120.0), h.at(140.0, 140.0));
        assert_eq!(h.ed.doc.objects.last().unwrap().style, blue);
        // Clicking empty space with nothing selected goes back to the default style.
        h.ed.selection.clear();
        h.set_tool(Tool::StyleEyedropper);
        h.click(h.at(170.0, 200.0));
        assert_eq!(h.canvas.new_shape_style, None, "{}", h.status);
    }

    #[test]
    fn view_fit_centers_rect_at_any_aspect_ratio_and_keeps_center_on_resize() {
        let target = Rect::new(-8.0, -20.0, 312.8, 312.8);
        for (w, h) in [(800.0, 600.0), (1920.0, 1080.0), (500.0, 1200.0)] {
            let canvas = egui::Rect::from_min_size(pos2(96.0, 28.0), vec2(w, h));
            let mut v = View::default();
            v.fit(canvas, target);
            let mapped_center = v.to_screen(canvas.center(), target.center());
            assert!((mapped_center - canvas.center()).length() < 1e-3);
            let tl = v.to_screen(canvas.center(), Point::new(target.x0, target.y0));
            let br = v.to_screen(canvas.center(), Point::new(target.x1, target.y1));
            assert!(tl.x >= canvas.min.x && tl.y >= canvas.min.y);
            assert!(br.x <= canvas.max.x && br.y <= canvas.max.y);
        }
    }

    fn image_editor() -> (Editor, ObjectId) {
        let mut ed = Editor::new(Document::default());
        let layer = ed.doc.default_layer();
        let img = ImageData {
            encoded: Default::default(),
            width_px: 100,
            height_px: 100,
            rect: [0.0, 0.0, 100.0, 100.0],
            consumed_mask: None,
            crop_rect: None,
            adjustments: Default::default(),
            adjusted: Default::default(),
        };
        let id = ed.add(Object::image("Photo", layer, img));
        (ed, id)
    }

    fn crop_of(ed: &Editor, id: ObjectId) -> Option<[f64; 4]> {
        match &ed.doc.find(id).unwrap().kind {
            ObjectKind::Image(i) => i.crop_rect,
            _ => unreachable!(),
        }
    }

    #[test]
    fn crop_rectangle_follows_handles_and_new_drags() {
        let full = [0.0, 0.0, 1.0, 1.0];
        // Corner handle 0 is the top-left; the opposite corner stays put.
        assert_eq!(drag_crop_rect(CropDrag::Handle(0), full, (0.3, 0.2)), [0.3, 0.2, 1.0, 1.0]);
        // Edge handles move one side only: 3 is the right edge, 5 the bottom edge.
        assert_eq!(drag_crop_rect(CropDrag::Handle(3), [0.2, 0.2, 0.8, 0.8], (0.6, 0.9)), [0.2, 0.2, 0.6, 0.8]);
        assert_eq!(drag_crop_rect(CropDrag::Handle(5), [0.2, 0.2, 0.8, 0.8], (0.1, 0.5)), [0.2, 0.2, 0.8, 0.5]);
        // An edge cannot cross the opposite one: a minimum span remains.
        let squeezed = drag_crop_rect(CropDrag::Handle(3), [0.5, 0.2, 0.8, 0.8], (0.0, 0.5));
        assert!((squeezed[2] - squeezed[0] - MIN_CROP_SPAN).abs() < 1e-12);
        // A new drag can run in any direction and starts from the press point.
        let new = CropDrag::New { anchor: (0.6, 0.8), prior: full };
        assert_eq!(drag_crop_rect(new, full, (0.2, 0.3)), [0.2, 0.3, 0.6, 0.8]);
        assert_eq!(drag_crop_rect(new, full, (0.9, 1.0)), [0.6, 0.8, 0.9, 1.0]);
        // A click or a sliver keeps the previous rectangle instead of collapsing the crop.
        assert_eq!(drag_crop_rect(new, full, (0.601, 0.8)), full);
    }

    #[test]
    fn crop_mode_applies_once_cancels_cleanly_and_resets() {
        let (mut ed, id) = image_editor();
        let mut canvas = Canvas::default();

        // Cancelling leaves the document and the undo history alone.
        let before = ed.doc.clone();
        canvas.begin_crop(&ed, id);
        assert_eq!(canvas.pending_crop(), Some([0.0, 0.0, 1.0, 1.0]));
        canvas.crop_pending = Some([0.25, 0.25, 0.75, 0.75]);
        assert_eq!(crop_of(&ed, id), None, "the document only changes on Apply");
        canvas.cancel_crop();
        assert_eq!(canvas.pending_crop(), None);
        assert_eq!(canvas.apply_crop(&mut ed), Ok(false));
        assert_eq!(ed.doc, before);

        // Apply records exactly one undo step.
        canvas.begin_crop(&ed, id);
        canvas.crop_pending = Some([0.25, 0.25, 0.75, 0.75]);
        assert_eq!(canvas.apply_crop(&mut ed), Ok(true));
        assert_eq!(canvas.crop_image, None, "applying leaves crop mode");
        assert_eq!(crop_of(&ed, id), Some([0.25, 0.25, 0.75, 0.75]));

        // Re-entering starts from the current crop; applying it unchanged records nothing.
        canvas.begin_crop(&ed, id);
        assert_eq!(canvas.pending_crop(), Some([0.25, 0.25, 0.75, 0.75]));
        assert_eq!(canvas.apply_crop(&mut ed), Ok(false));

        // Dragging back out to the whole image removes the crop.
        canvas.begin_crop(&ed, id);
        canvas.crop_pending = Some([0.0, 0.0, 1.0, 1.0]);
        assert_eq!(canvas.apply_crop(&mut ed), Ok(true));
        assert_eq!(crop_of(&ed, id), None);

        assert_eq!(ed.undo().as_deref(), Some("Crop Image"));
        assert_eq!(crop_of(&ed, id), Some([0.25, 0.25, 0.75, 0.75]));
        assert_eq!(ed.undo().as_deref(), Some("Crop Image"));
        assert_eq!(crop_of(&ed, id), None);
        assert_eq!(ed.undo().as_deref(), Some("Add"), "nothing else was recorded");
    }
}
