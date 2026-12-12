//! Automated "dimension sheet" for craft kit listings: a clean white landscape sheet showing every
//! element of a design once, with its size in inches printed in plain black sans-serif text
//! directly above it.
//!
//! The sheet is built as an ordinary [`Document`] (millimeters, labels as text outlines) and drawn
//! by the same [`raster`](crate::raster) renderer as every other preview.

use std::collections::HashSet;
use std::path::Path;

use ss_doc::{CutAction, Document, Layer, LayerId, Object, ObjectId, ObjectKind, Rgba, Style, TextData};
use ss_geom::{Affine, BezPath, Rect, Shape as _};
use ss_text::{FontLibrary, TextError};

use crate::raster::{self, Backdrop, RasterError, RasterImage, RasterOptions};

const MM_PER_INCH: f64 = 25.4;
/// Sizes snap to quarter inches unless the caller picks a finer step.
pub const DEFAULT_ROUNDING_STEP_IN: f64 = 0.25;
/// Pieces whose longest side is under this many inches (pattern dots, specks) are not listed.
pub const DEFAULT_MIN_PIECE_IN: f64 = 0.5;
/// Outline drawn around white pieces so they do not vanish on the white sheet.
const OUTLINE_COLOR: Rgba = Rgba::rgb(0x33, 0x33, 0x33);
const OUTLINE_PX: f64 = 1.75;
/// Channel value from which a fill counts as white, and from which a stroke counts as too pale to see.
const WHITE_FILL_MIN: u8 = 235;
const PALE_STROKE_MIN: u8 = 200;
pub const DEFAULT_REPEAT_TOLERANCE_IN: f64 = 0.05;
/// Noun in `ALL 4 PIECES` when the user supplies none.
pub const DEFAULT_GROUP_NOUN: &str = "PIECES";
/// Sheets are at least this much wider than tall.
const LANDSCAPE_RATIO: f64 = 1.3;
/// Space between the members of one cluster, mm.
const CLUSTER_GAP_MM: f64 = 3.0;

#[derive(Debug, thiserror::Error)]
pub enum SheetError {
    #[error("there are no elements to measure; check the excluded layers and objects")]
    NoElements,
    #[error(transparent)]
    Text(#[from] TextError),
    #[error(transparent)]
    Raster(#[from] RasterError),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SheetOptions {
    /// Cluster identical pieces under one label (`5"X5" ALL 4 PIECES`).
    pub group_repeats: bool,
    /// Plural noun for a cluster label, for example `hearts`; shown upper-case.
    pub group_label: Option<String>,
    /// Sizes snap to a multiple of this many inches.
    pub rounding_step_in: f64,
    /// Width and height may differ by this much, inches, for pieces to count as identical.
    pub repeat_tolerance_in: f64,
    pub exclude_layers: Vec<LayerId>,
    pub exclude_objects: Vec<ObjectId>,
    /// Plain sans-serif; falls back to any installed sans face.
    pub font_family: String,
    /// Skip pieces whose longest side is shorter than this many inches. Degenerate pieces that
    /// round to `0"X0"` are always skipped. Pieces named in `only_objects` are exempt from this.
    pub min_piece_in: f64,
    /// Measure placed pictures too. Off by default: reference screenshots parked in a design are
    /// not cut pieces.
    pub include_images: bool,
    /// When set, only these objects are measured (the canvas selection).
    pub only_objects: Option<Vec<ObjectId>>,
}

impl Default for SheetOptions {
    fn default() -> Self {
        Self {
            group_repeats: false,
            group_label: None,
            rounding_step_in: DEFAULT_ROUNDING_STEP_IN,
            repeat_tolerance_in: DEFAULT_REPEAT_TOLERANCE_IN,
            exclude_layers: Vec::new(),
            exclude_objects: Vec::new(),
            font_family: "Arial".into(),
            min_piece_in: DEFAULT_MIN_PIECE_IN,
            include_images: false,
            only_objects: None,
        }
    }
}

impl SheetOptions {
    fn step(&self) -> f64 {
        if self.rounding_step_in.is_finite() && (0.001..=12.0).contains(&self.rounding_step_in) { self.rounding_step_in } else { DEFAULT_ROUNDING_STEP_IN }
    }

    fn noun(&self) -> String {
        match self.group_label.as_deref().map(str::trim) {
            Some(n) if !n.is_empty() => n.to_uppercase(),
            _ => DEFAULT_GROUP_NOUN.into(),
        }
    }
}

/// Ids of every layer named `name` (case-insensitive).
pub fn layers_named(doc: &Document, name: &str) -> Vec<LayerId> {
    doc.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name.trim())).map(|l| l.id).collect()
}

/// One logical element of the design: a group, a compound path or a standalone shape.
#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub id: ObjectId,
    pub name: String,
    pub layer: LayerId,
    pub bounds: Rect,
    /// Contours across the element, counting every member of a group.
    pub subpaths: usize,
    /// Leaf shapes inside the element (1 for a plain path).
    pub parts: usize,
}

impl Element {
    pub fn width_mm(&self) -> f64 {
        self.bounds.width()
    }

    pub fn height_mm(&self) -> f64 {
        self.bounds.height()
    }

    /// `5"X5.75"`.
    pub fn dimensions(&self, step_in: f64) -> String {
        dimension_label(self.width_mm(), self.height_mm(), step_in)
    }
}

fn parts(o: &Object) -> usize {
    match &o.kind {
        ObjectKind::Group { children } => children.iter().map(parts).sum::<usize>().max(1),
        _ => 1,
    }
}

/// A placed picture: an image object, or the uncut picture-filled frame that `.studio3` files
/// use for a placed (untiled) image. Tiled pattern fills on cut pieces are paper, not pictures.
pub fn is_placed_picture(o: &Object) -> bool {
    match &o.kind {
        ObjectKind::Image(_) => true,
        ObjectKind::Path { .. } => o.cut == CutAction::NoCut && o.style.fill_pattern.is_some(),
        _ => false,
    }
}

/// Top-level groups, compound paths and shapes that are visible, not excluded and have geometry.
/// `Document.background` is never an element, and placed pictures only when
/// [`SheetOptions::include_images`] is set. Pieces that round to `0"X0"`, or are shorter than
/// [`SheetOptions::min_piece_in`], are left out.
pub fn collect_elements(doc: &Document, opts: &SheetOptions) -> Vec<Element> {
    let skip_layers: HashSet<LayerId> = opts.exclude_layers.iter().copied().collect();
    let skip_objects: HashSet<ObjectId> = opts.exclude_objects.iter().copied().collect();
    let only: Option<HashSet<ObjectId>> = opts.only_objects.as_ref().map(|v| v.iter().copied().collect());
    let min_mm = if opts.min_piece_in.is_finite() { opts.min_piece_in.max(0.0) * MM_PER_INCH } else { 0.0 };
    let step = opts.step();
    doc.visible_objects()
        .filter(|o| !skip_layers.contains(&o.layer) && !skip_objects.contains(&o.id))
        .filter(|o| only.as_ref().is_none_or(|s| s.contains(&o.id)))
        .filter(|o| opts.include_images || !is_placed_picture(o))
        .filter_map(|o| {
            let paths = if opts.include_images { o.page_paths() } else { o.cut_paths() };
            let bounds = ss_geom::ops::bounds(&paths)?;
            let degenerate = format_inches(bounds.width(), step) == "0" && format_inches(bounds.height(), step) == "0";
            let speck = only.is_none() && bounds.width().max(bounds.height()) < min_mm;
            (!degenerate && !speck && (bounds.width() > 0.0 || bounds.height() > 0.0)).then(|| Element {
                id: o.id,
                name: o.name.clone(),
                layer: o.layer,
                bounds,
                subpaths: paths.iter().map(|p| ss_geom::ops::subpaths(p).len()).sum(),
                parts: parts(o),
            })
        })
        .collect()
}

/// Inches for `mm`, snapped to `step_in` and without trailing zeros: `5`, `5.75`, `4.5`.
pub fn format_inches(mm: f64, step_in: f64) -> String {
    let step = if step_in.is_finite() && step_in > 0.0 { step_in } else { DEFAULT_ROUNDING_STEP_IN };
    let v = (mm / MM_PER_INCH / step).round() * step;
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" { "0".into() } else { s.into() }
}

/// `5"X5.75"`: width first, an upper-case X, inch marks after both numbers.
pub fn dimension_label(width_mm: f64, height_mm: f64, step_in: f64) -> String {
    format!("{}\"X{}\"", format_inches(width_mm, step_in), format_inches(height_mm, step_in))
}

fn same_piece(a: &Element, b: &Element, tol_mm: f64) -> bool {
    (a.width_mm() - b.width_mm()).abs() <= tol_mm && (a.height_mm() - b.height_mm()).abs() <= tol_mm && a.subpaths == b.subpaths && a.parts == b.parts
}

/// Groups element indices into clusters of identical pieces, in order of first appearance. Each
/// piece is compared with its cluster's first member, so near-matches cannot drift apart. With
/// grouping off, every element is its own cluster.
pub fn cluster_elements(elements: &[Element], opts: &SheetOptions) -> Vec<Vec<usize>> {
    let tol = opts.repeat_tolerance_in.max(0.0) * MM_PER_INCH;
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    for (i, e) in elements.iter().enumerate() {
        match opts.group_repeats.then(|| clusters.iter_mut().find(|c| same_piece(&elements[c[0]], e, tol))).flatten() {
            Some(c) => c.push(i),
            None => clusters.push(vec![i]),
        }
    }
    clusters
}

/// Label above a cluster: `5"X5"` for one piece, `5"X5" ALL 4 PIECES` for a repeat.
pub fn cluster_label(first: &Element, count: usize, opts: &SheetOptions) -> String {
    let dims = first.dimensions(opts.step());
    if count > 1 { format!("{dims} ALL {count} {}", opts.noun()) } else { dims }
}

/// Where one label and its artwork ended up on the sheet (millimeters).
#[derive(Debug, Clone, PartialEq)]
pub struct SheetItem {
    pub label: String,
    /// Everything belonging to the item; slots never overlap.
    pub slot: Rect,
    /// Ink bounds of the label text.
    pub label_rect: Rect,
    /// One rectangle per piece, in cluster order.
    pub pieces: Vec<Rect>,
    pub elements: Vec<ObjectId>,
}

#[derive(Debug, Clone)]
pub struct Sheet {
    pub document: Document,
    pub items: Vec<SheetItem>,
}

struct Pending {
    label: String,
    label_path: BezPath,
    label_ink: Rect,
    /// Cluster member offsets inside the block (top-left of each piece's bounds).
    offsets: Vec<(f64, f64)>,
    sizes: Vec<(f64, f64)>,
    block: (f64, f64),
    members: Vec<usize>,
    slot: (f64, f64),
}

fn grid_cols(n: usize) -> usize {
    if n <= 4 { n } else { (n as f64).sqrt().ceil() as usize }
}

fn layout_text(fonts: &FontLibrary, family: &str, text: &str, size_mm: f64) -> Result<(BezPath, Rect), TextError> {
    let data = TextData { text: text.into(), font_family: family.into(), size_mm, bold: false, italic: false, letter_spacing_mm: 0.0, line_spacing: 1.0, path: None };
    let laid = fonts.layout(&data)?;
    let ink = laid.outlines.bounding_box();
    Ok((laid.outlines, ink))
}

/// Packs `(w, h)` slots into rows no wider than `inner_w`; returns each slot's top-left corner
/// (before centering) and the used height.
fn shelf_pack(slots: &[(f64, f64)], inner_w: f64, pad: f64) -> (Vec<(f64, f64, usize)>, f64) {
    let mut placed = Vec::with_capacity(slots.len());
    let (mut x, mut y, mut row_h, mut row) = (0.0, 0.0, 0.0_f64, 0usize);
    for &(w, h) in slots {
        if x > 0.0 && x + w > inner_w {
            y += row_h + pad;
            x = 0.0;
            row_h = 0.0;
            row += 1;
        }
        placed.push((x, y, row));
        x += w + pad;
        row_h = row_h.max(h);
    }
    (placed, y + row_h)
}

/// Builds the sheet for `doc`.
pub fn build_sheet(doc: &Document, opts: &SheetOptions, fonts: &FontLibrary) -> Result<Sheet, SheetError> {
    let elements = collect_elements(doc, opts);
    if elements.is_empty() {
        return Err(SheetError::NoElements);
    }
    let largest = elements.iter().map(|e| e.width_mm().max(e.height_mm())).fold(0.0, f64::max);
    let size = (largest * 0.07).clamp(5.0, 14.0);
    let pad = (size * 1.5).max(8.0);
    let margin = pad * 1.5;
    let band = size * 1.6;
    // Ink bottom of a label, below the top of its slot; the rest of the band is the gap above the art.
    let ink_bottom = size;

    let mut pending = Vec::new();
    for members in cluster_elements(&elements, opts) {
        let first = &elements[members[0]];
        let label = cluster_label(first, members.len(), opts);
        let (label_path, label_ink) = layout_text(fonts, &opts.font_family, &label, size)?;
        let cols = grid_cols(members.len());
        let rows = members.len().div_ceil(cols);
        let cell_w = members.iter().map(|&m| elements[m].width_mm()).fold(0.0, f64::max);
        let cell_h = members.iter().map(|&m| elements[m].height_mm()).fold(0.0, f64::max);
        let block = (cols as f64 * cell_w + (cols - 1) as f64 * CLUSTER_GAP_MM, rows as f64 * cell_h + (rows - 1) as f64 * CLUSTER_GAP_MM);
        let mut offsets = Vec::new();
        let mut sizes = Vec::new();
        for (k, &m) in members.iter().enumerate() {
            let (c, r) = ((k % cols) as f64, (k / cols) as f64);
            let (w, h) = (elements[m].width_mm(), elements[m].height_mm());
            offsets.push((c * (cell_w + CLUSTER_GAP_MM) + (cell_w - w) / 2.0, r * (cell_h + CLUSTER_GAP_MM) + (cell_h - h) / 2.0));
            sizes.push((w, h));
        }
        let slot = (block.0.max(label_ink.width()), band + block.1);
        pending.push(Pending { label, label_path, label_ink, offsets, sizes, block, members, slot });
    }

    let slots: Vec<(f64, f64)> = pending.iter().map(|p| p.slot).collect();
    let widest = slots.iter().map(|s| s.0).fold(0.0, f64::max);
    let area: f64 = slots.iter().map(|s| (s.0 + pad) * (s.1 + pad)).sum();
    let mut inner_w = widest.max((area * 1.6).sqrt());
    let mut packed = shelf_pack(&slots, inner_w, pad);
    for _ in 0..80 {
        if inner_w + 2.0 * margin >= LANDSCAPE_RATIO * (packed.1 + 2.0 * margin) {
            break;
        }
        inner_w *= 1.1;
        packed = shelf_pack(&slots, inner_w, pad);
    }
    let (positions, used_h) = packed;
    let sheet_h = used_h + 2.0 * margin;
    let sheet_w = (inner_w + 2.0 * margin).max(sheet_h);

    let page = ss_doc::Page { width_mm: sheet_w, height_mm: sheet_h, media: "custom".into(), margin_mm: 0.0, show_cut_border: false, registration: None };
    let layer = Layer::new("Dimension Sheet");
    let layer_id = layer.id;
    let mut out = Document { page, layers: vec![layer], ..Document::default() };
    let mut items = Vec::new();

    // Rows are centered on the sheet; the row's used width is its last slot's right edge.
    let mut row_extent: Vec<f64> = Vec::new();
    for (p, &(x, _, row)) in pending.iter().zip(&positions) {
        if row_extent.len() <= row {
            row_extent.resize(row + 1, 0.0);
        }
        row_extent[row] = row_extent[row].max(x + p.slot.0);
    }
    for (p, &(x, y, row)) in pending.iter().zip(&positions) {
        let slot_x = margin + (sheet_w - 2.0 * margin - row_extent[row]) / 2.0 + x;
        let slot_y = margin + y;
        let slot = Rect::new(slot_x, slot_y, slot_x + p.slot.0, slot_y + p.slot.1);

        let tx = slot_x + (p.slot.0 - p.label_ink.width()) / 2.0 - p.label_ink.x0;
        let ty = slot_y + ink_bottom - p.label_ink.y1;
        let mut text = Object::text(
            layer_id,
            TextData { text: p.label.clone(), font_family: opts.font_family.clone(), size_mm: size, bold: false, italic: false, letter_spacing_mm: 0.0, line_spacing: 1.0, path: None },
            p.label_path.clone(),
        );
        text.name = format!("Label {}", p.label);
        text.style = Style { stroke: Rgba::TRANSPARENT, stroke_width_mm: 0.0, fill: Some(Rgba::BLACK), ..Style::default() };
        text.transform = Affine::translate((tx, ty));
        let label_rect = Rect::new(p.label_ink.x0 + tx, p.label_ink.y0 + ty, p.label_ink.x1 + tx, p.label_ink.y1 + ty);
        out.objects.push(text);

        let block_x = slot_x + (p.slot.0 - p.block.0) / 2.0;
        let block_y = slot_y + band;
        let mut pieces = Vec::new();
        let mut ids = Vec::new();
        for ((&m, &(ox, oy)), &(w, h)) in p.members.iter().zip(&p.offsets).zip(&p.sizes) {
            let e = &elements[m];
            let (px, py) = (block_x + ox, block_y + oy);
            if let Some(src) = doc.find(e.id) {
                let mut clone = src.clone();
                clone.reassign_ids();
                clone.layer = layer_id;
                clone.visible = true;
                clone.locked = false;
                clone.transform = Affine::translate((px - e.bounds.x0, py - e.bounds.y0)) * clone.transform;
                ids.push(clone.id);
                out.objects.push(clone);
            }
            pieces.push(Rect::new(px, py, px + w, py + h));
        }
        items.push(SheetItem { label: p.label.clone(), slot, label_rect, pieces, elements: ids });
    }
    Ok(Sheet { document: out, items })
}

fn is_white(c: Rgba) -> bool {
    c.a > 0 && c.r >= WHITE_FILL_MIN && c.g >= WHITE_FILL_MIN && c.b >= WHITE_FILL_MIN
}

fn is_pale(c: Rgba) -> bool {
    c.r >= PALE_STROKE_MIN && c.g >= PALE_STROKE_MIN && c.b >= PALE_STROKE_MIN
}

/// Gives every white (or near-white) solid shape without a visible stroke a dark outline of
/// `OUTLINE_PX` pixels at `dpi`, so white cardstock pieces show on the white sheet.
pub fn outline_white_pieces(doc: &mut Document, dpi: f64) {
    fn walk(o: &mut Object, width_mm: f64) {
        match &mut o.kind {
            ObjectKind::Group { children } => children.iter_mut().for_each(|c| walk(c, width_mm)),
            ObjectKind::Path { .. } => {
                let st = &mut o.style;
                let white = st.fill.is_some_and(is_white) && st.fill_gradient.is_none() && st.fill_pattern.is_none();
                if white && (st.stroke.a == 0 || is_pale(st.stroke)) {
                    st.stroke = OUTLINE_COLOR;
                    st.stroke_width_mm = st.stroke_width_mm.max(width_mm);
                }
            }
            _ => {}
        }
    }
    let width_mm = OUTLINE_PX / (dpi / MM_PER_INCH);
    doc.objects.iter_mut().for_each(|o| walk(o, width_mm));
}

/// Draws the sheet on white at `dpi`. Hairline cut paths are drawn at least
/// [`raster::MIN_STROKE_PX`] wide and white pieces get a dark outline.
pub fn render_sheet(doc: &Document, opts: &SheetOptions, fonts: &FontLibrary, dpi: f64) -> Result<RasterImage, SheetError> {
    let mut sheet = build_sheet(doc, opts, fonts)?;
    if dpi.is_finite() && dpi > 0.0 {
        outline_white_pieces(&mut sheet.document, dpi);
    }
    let raster_opts = RasterOptions { dpi, backdrop: Backdrop::White, include_background: false, ..RasterOptions::default() };
    Ok(raster::render_document(&sheet.document, &raster_opts)?)
}

/// Renders the sheet and writes it as `.jpg` or `.png` (by extension).
pub fn export_sheet(doc: &Document, path: &Path, opts: &SheetOptions, fonts: &FontLibrary, dpi: f64, jpeg_quality: u8) -> Result<(), SheetError> {
    raster::ImageFormat::from_path(path).ok_or(RasterError::UnknownFormat)?;
    Ok(render_sheet(doc, opts, fonts, dpi)?.save(path, jpeg_quality)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts() -> FontLibrary {
        FontLibrary::from_data([epaint_default_fonts::UBUNTU_LIGHT.to_vec()])
    }

    fn piece(doc: &mut Document, layer: LayerId, name: &str, (w_in, h_in): (f64, f64), (x_in, y_in): (f64, f64), color: Rgba) -> ObjectId {
        let (w, h) = (w_in * MM_PER_INCH, h_in * MM_PER_INCH);
        let (x, y) = (x_in * MM_PER_INCH, y_in * MM_PER_INCH);
        let mut o = Object::path(name, layer, Rect::new(x, y, x + w, y + h).to_path(0.0));
        o.style = Style::paper(color);
        let id = o.id;
        doc.objects.push(o);
        id
    }

    fn kit() -> Document {
        let mut doc = Document::default();
        let l = doc.default_layer();
        for i in 0..4 {
            piece(&mut doc, l, &format!("Heart {i}"), (5.0, 5.0), (0.5 + f64::from(i) * 0.1, 0.5), Rgba::rgb(200, 30, 60));
        }
        piece(&mut doc, l, "Banner", (5.0, 5.75), (0.5, 6.0), Rgba::rgb(30, 90, 200));
        piece(&mut doc, l, "Border", (4.5, 4.0), (6.0, 6.0), Rgba::rgb(20, 160, 60));
        doc
    }

    #[test]
    fn inch_formatting_strips_zeros_and_snaps_to_the_step() {
        assert_eq!(format_inches(127.0, 0.05), "5");
        assert_eq!(format_inches(146.05, 0.05), "5.75");
        assert_eq!(format_inches(114.3, 0.05), "4.5");
        assert_eq!(format_inches(5.8 * 25.4, 0.25), "5.75");
        assert_eq!(format_inches(5.1 * 25.4, 0.25), "5");
        assert_eq!(format_inches(5.03 * 25.4, 0.05), "5.05");
        assert_eq!(format_inches(0.0, 0.05), "0");
        assert_eq!(dimension_label(127.0, 127.0, 0.05), "5\"X5\"");
        assert_eq!(dimension_label(127.0, 146.05, 0.05), "5\"X5.75\"");
        assert_eq!(dimension_label(114.3, 101.6, 0.05), "4.5\"X4\"");
        assert_eq!(format_inches(127.0, 0.0), "5", "a bad step falls back to the default");
    }

    #[test]
    fn elements_are_top_level_shapes_without_background_images_or_exclusions() {
        let mut doc = kit();
        let l = doc.default_layer();
        let extra = Layer::new("Overlay");
        let extra_id = extra.id;
        doc.layers.push(extra);
        let overlay = piece(&mut doc, extra_id, "Overlay", (3.0, 3.0), (0.0, 0.0), Rgba::BLACK);
        let png = {
            use image::ImageEncoder as _;
            let mut out = Vec::new();
            image::codecs::png::PngEncoder::new(&mut out).write_image(&[0, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8).unwrap();
            out
        };
        let img = ss_doc::ImageData::from_png(png, Rect::new(0.0, 0.0, 10.0, 10.0)).unwrap();
        doc.objects.push(Object::image("Picture", l, img.clone()));
        doc.background = Some(img);
        let mut hidden = Object::path("Hidden", l, Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.0));
        hidden.visible = false;
        doc.objects.push(hidden);

        let all = collect_elements(&doc, &SheetOptions::default());
        assert_eq!(all.len(), 7, "{:?}", all.iter().map(|e| &e.name).collect::<Vec<_>>());
        assert!(all.iter().all(|e| e.name != "Picture" && e.name != "Hidden"));

        let no_layer = collect_elements(&doc, &SheetOptions { exclude_layers: layers_named(&doc, "overlay"), ..SheetOptions::default() });
        assert_eq!(no_layer.len(), 6);
        let no_obj = collect_elements(&doc, &SheetOptions { exclude_objects: vec![overlay], ..SheetOptions::default() });
        assert_eq!(no_obj.len(), 6);
    }

    #[test]
    fn a_group_is_one_element_with_its_combined_size_and_a_compound_path_counts_its_holes() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        let a = Object::path("A", l, Rect::new(0.0, 0.0, 50.0, 50.0).to_path(0.0));
        let b = Object::path("B", l, Rect::new(60.0, 0.0, 100.0, 50.0).to_path(0.0));
        let mut g = Object::path("Pair", l, BezPath::new());
        g.kind = ObjectKind::Group { children: vec![a, b] };
        doc.objects.push(g);
        let mut ring = Rect::new(0.0, 100.0, 40.0, 140.0).to_path(0.0);
        ring.extend(Rect::new(10.0, 110.0, 30.0, 130.0).to_path(0.0));
        doc.objects.push(Object::path("Ring", l, ring));
        let e = collect_elements(&doc, &SheetOptions::default());
        assert_eq!(e.len(), 2);
        assert!((e[0].width_mm() - 100.0).abs() < 1e-6 && e[0].parts == 2);
        assert_eq!((e[1].subpaths, e[1].parts), (2, 1));
    }

    #[test]
    fn identical_pieces_cluster_only_when_grouping_is_on() {
        let doc = kit();
        let opts = SheetOptions { group_repeats: true, ..SheetOptions::default() };
        let el = collect_elements(&doc, &opts);
        let clusters = cluster_elements(&el, &opts);
        assert_eq!(clusters.iter().map(Vec::len).collect::<Vec<_>>(), [4, 1, 1]);
        assert_eq!(cluster_label(&el[0], 4, &opts), "5\"X5\" ALL 4 PIECES");
        let named = SheetOptions { group_label: Some(" hearts ".into()), ..opts.clone() };
        assert_eq!(cluster_label(&el[0], 4, &named), "5\"X5\" ALL 4 HEARTS");
        assert_eq!(cluster_label(&el[4], 1, &named), "5\"X5.75\"", "single pieces are labeled alone");

        let off = SheetOptions::default();
        assert_eq!(cluster_elements(&el, &off).len(), 6);
    }

    #[test]
    fn near_matches_within_the_tolerance_cluster_but_other_sizes_and_shapes_do_not() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        piece(&mut doc, l, "A", (5.0, 5.0), (0.0, 0.0), Rgba::BLACK);
        piece(&mut doc, l, "B", (5.04, 4.97), (6.0, 0.0), Rgba::BLACK);
        piece(&mut doc, l, "C", (5.2, 5.0), (12.0, 0.0), Rgba::BLACK);
        let mut ring = Rect::new(0.0, 0.0, 5.0 * MM_PER_INCH, 5.0 * MM_PER_INCH).to_path(0.0);
        ring.extend(Rect::new(10.0, 10.0, 20.0, 20.0).to_path(0.0));
        doc.objects.push(Object::path("D with a hole", l, ring));
        let opts = SheetOptions { group_repeats: true, ..SheetOptions::default() };
        let el = collect_elements(&doc, &opts);
        let c = cluster_elements(&el, &opts);
        assert_eq!(c, vec![vec![0, 1], vec![2], vec![3]], "the subpath count must match too");
    }

    #[test]
    fn the_packed_sheet_is_landscape_with_disjoint_slots_and_labels_clear_of_the_art() {
        for group in [false, true] {
            let opts = SheetOptions { group_repeats: group, ..SheetOptions::default() };
            let sheet = build_sheet(&kit(), &opts, &fonts()).unwrap();
            let page = sheet.document.page.rect();
            assert!(sheet.document.page.width_mm >= sheet.document.page.height_mm, "landscape");
            assert_eq!(sheet.items.len(), if group { 3 } else { 6 });
            for (i, a) in sheet.items.iter().enumerate() {
                assert!(inside(page, a.slot), "slot {i} is on the sheet: {:?} vs {page:?}", a.slot);
                assert!(inside(a.slot, a.label_rect), "label inside its slot");
                for p in &a.pieces {
                    assert!(inside(a.slot, *p));
                    assert!(a.label_rect.y1 < p.y0, "label sits above the artwork: {:?} / {p:?}", a.label_rect);
                    assert!(!overlaps(a.label_rect, *p), "the label never touches the art");
                }
                for (j, b) in sheet.items.iter().enumerate().skip(i + 1) {
                    assert!(!overlaps(a.slot, b.slot), "slots {i} and {j} overlap");
                    for pa in &a.pieces {
                        for pb in &b.pieces {
                            assert!(!overlaps(*pa, *pb));
                        }
                    }
                }
            }
        }
    }

    fn inside(outer: Rect, inner: Rect) -> bool {
        inner.x0 >= outer.x0 - 1e-9 && inner.y0 >= outer.y0 - 1e-9 && inner.x1 <= outer.x1 + 1e-9 && inner.y1 <= outer.y1 + 1e-9
    }

    fn overlaps(a: Rect, b: Rect) -> bool {
        a.x0 < b.x1 - 1e-9 && b.x0 < a.x1 - 1e-9 && a.y0 < b.y1 - 1e-9 && b.y0 < a.y1 - 1e-9
    }

    #[test]
    fn clustered_pieces_sit_tightly_together_under_one_label() {
        let opts = SheetOptions { group_repeats: true, group_label: Some("hearts".into()), ..SheetOptions::default() };
        let sheet = build_sheet(&kit(), &opts, &fonts()).unwrap();
        let hearts = sheet.items.iter().find(|i| i.label.ends_with("ALL 4 HEARTS")).expect("cluster label");
        assert_eq!(hearts.pieces.len(), 4);
        let span = hearts.pieces.iter().fold(hearts.pieces[0], |a, p| a.union(*p));
        // Four 127 mm squares in a row with 3 mm gaps.
        assert!((span.width() - (4.0 * 127.0 + 3.0 * CLUSTER_GAP_MM)).abs() < 1e-6, "{span:?}");
        assert!((span.height() - 127.0).abs() < 1e-6);
        assert!(sheet.items.iter().filter(|i| i.label.contains("ALL")).count() == 1);
    }

    #[test]
    fn rendering_shows_black_labels_over_colored_pieces_on_white() {
        let opts = SheetOptions { group_repeats: true, ..SheetOptions::default() };
        let sheet = build_sheet(&kit(), &opts, &fonts()).unwrap();
        let img = render_sheet(&kit(), &opts, &fonts(), 40.0).unwrap();
        let s = 40.0 / 25.4;
        assert_eq!(img.pixel(1, 1), [255, 255, 255, 255], "clean white background");
        for item in &sheet.items {
            let c = item.pieces[0].center();
            let px = img.pixel((c.x * s) as u32, (c.y * s) as u32);
            assert!(px != [255, 255, 255, 255], "{} has artwork", item.label);
            let (x0, x1) = ((item.label_rect.x0 * s) as u32, (item.label_rect.x1 * s).ceil() as u32);
            let (y0, y1) = ((item.label_rect.y0 * s) as u32, (item.label_rect.y1 * s).ceil() as u32);
            let dark = (y0..y1.min(img.height)).flat_map(|y| (x0..x1.min(img.width)).map(move |x| (x, y))).filter(|&(x, y)| img.pixel(x, y)[..3].iter().all(|&c| c < 90)).count();
            assert!(dark > 10, "the label of {} is drawn in black ({dark} dark pixels)", item.label);
        }
    }

    #[test]
    fn an_empty_selection_is_an_error_and_a_png_or_jpg_is_written() {
        let doc = kit();
        let all_layers = SheetOptions { exclude_layers: doc.layers.iter().map(|l| l.id).collect(), ..SheetOptions::default() };
        assert!(matches!(build_sheet(&doc, &all_layers, &fonts()), Err(SheetError::NoElements)));
        let dir = std::env::temp_dir().join(format!("ssfmt-sheet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["sheet.jpg", "sheet.png"] {
            export_sheet(&doc, &dir.join(name), &SheetOptions::default(), &fonts(), 30.0, 90).unwrap();
            assert!(std::fs::metadata(dir.join(name)).unwrap().len() > 500, "{name}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn default_rounding_is_a_quarter_inch_and_finer_steps_are_optional() {
        assert_eq!(DEFAULT_ROUNDING_STEP_IN, 0.25);
        assert_eq!(SheetOptions::default().rounding_step_in, 0.25);
        let mm = |inches: f64| inches * MM_PER_INCH;
        let q = DEFAULT_ROUNDING_STEP_IN;
        assert_eq!(format_inches(mm(1.35), q), "1.25");
        assert_eq!(format_inches(mm(5.73), q), "5.75");
        assert_eq!(format_inches(mm(10.85), q), "10.75");
        assert_eq!(format_inches(mm(4.52), q), "4.5");
        assert_eq!(dimension_label(mm(4.98), mm(5.7), q), "5\"X5.75\"");
        assert_eq!(format_inches(mm(1.35), 0.1), "1.4");
        assert_eq!(format_inches(mm(1.35), 0.05), "1.35");
    }

    #[test]
    fn sheet_labels_use_quarter_inches_by_default() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        piece(&mut doc, l, "Odd", (10.85, 5.73), (0.0, 0.0), Rgba::rgb(10, 100, 200));
        let sheet = build_sheet(&doc, &SheetOptions::default(), &fonts()).unwrap();
        assert_eq!(sheet.items[0].label, "10.75\"X5.75\"");
    }

    #[test]
    fn degenerate_and_tiny_pieces_are_skipped_but_real_ones_and_lines_stay() {
        let mut doc = kit();
        let l = doc.default_layer();
        let all = collect_elements(&doc, &SheetOptions::default()).len();
        // A point-sized path, a 0.3" pattern dot and a 0.45" speck.
        let mut dot = Object::path("Point", l, {
            let mut p = BezPath::new();
            p.move_to((5.0, 5.0));
            p.line_to((5.0, 5.0));
            p
        });
        dot.style = Style::paper(Rgba::BLACK);
        doc.objects.push(dot);
        piece(&mut doc, l, "Dot", (0.3, 0.3), (9.0, 9.0), Rgba::BLACK);
        piece(&mut doc, l, "Speck", (0.45, 0.2), (9.0, 9.5), Rgba::BLACK);
        let opts = SheetOptions::default();
        assert_eq!(collect_elements(&doc, &opts).len(), all, "specks and degenerate paths never reach the sheet");

        // Turning the filter off still drops the degenerate path (it rounds to 0"X0"), keeps the dots.
        let no_min = SheetOptions { min_piece_in: 0.0, ..SheetOptions::default() };
        let names: Vec<String> = collect_elements(&doc, &no_min).into_iter().map(|e| e.name).collect();
        assert!(!names.contains(&"Point".to_string()));
        assert!(names.contains(&"Dot".to_string()) && names.contains(&"Speck".to_string()), "{names:?}");

        // A raised threshold removes small real pieces too.
        let big_only = SheetOptions { min_piece_in: 5.0, ..SheetOptions::default() };
        assert!(collect_elements(&doc, &big_only).iter().all(|e| e.width_mm().max(e.height_mm()) >= 5.0 * MM_PER_INCH - 1e-6));
        // A long thin line is not a speck.
        let mut line = Object::path("Line", l, {
            let mut p = BezPath::new();
            p.move_to((0.0, 0.0));
            p.line_to((100.0, 0.0));
            p
        });
        line.style = Style::default();
        doc.objects.push(line);
        assert!(collect_elements(&doc, &opts).iter().any(|e| e.name == "Line"));
    }

    fn picture(doc: &mut Document, layer: LayerId) -> ObjectId {
        use image::ImageEncoder as _;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(&[0, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8).unwrap();
        let img = ss_doc::ImageData::from_png(png, Rect::new(0.0, 0.0, 120.0, 90.0)).unwrap();
        let o = Object::image("Screenshot", layer, img);
        let id = o.id;
        doc.objects.push(o);
        id
    }

    #[test]
    fn placed_images_are_excluded_unless_asked_for() {
        let mut doc = kit();
        let l = doc.default_layer();
        let shot = picture(&mut doc, l);
        let base = collect_elements(&doc, &SheetOptions::default());
        assert!(base.iter().all(|e| e.id != shot));
        let with = collect_elements(&doc, &SheetOptions { include_images: true, ..SheetOptions::default() });
        assert_eq!(with.len(), base.len() + 1);
        assert!(with.iter().any(|e| e.id == shot));
        assert!(!SheetOptions::default().include_images);
    }

    #[test]
    fn picture_filled_frames_without_a_cut_count_as_placed_images() {
        let mut doc = kit();
        let l = doc.default_layer();
        let tile = ss_doc::PatternFill {
            id: "tile".into(),
            encoded: Vec::new().into(),
            width_px: 1,
            height_px: 1,
            tile_width_mm: 10.0,
            tile_height_mm: 10.0,
            transform: None,
        };
        let frame = piece(&mut doc, l, "Screenshot frame", (13.25, 7.5), (0.0, 20.0), Rgba::BLACK);
        let paper = piece(&mut doc, l, "Patterned paper", (3.0, 3.0), (0.0, 30.0), Rgba::BLACK);
        for id in [frame, paper] {
            doc.find_mut(id).unwrap().style.fill_pattern = Some(Box::new(tile.clone()));
        }
        doc.find_mut(frame).unwrap().cut = CutAction::NoCut;
        let names = |opts: &SheetOptions| collect_elements(&doc, opts).into_iter().map(|e| e.name).collect::<Vec<_>>();
        let by_default = names(&SheetOptions::default());
        assert!(!by_default.contains(&"Screenshot frame".to_string()), "{by_default:?}");
        assert!(by_default.contains(&"Patterned paper".to_string()), "a tiled fill on a cut piece is paper");
        assert!(names(&SheetOptions { include_images: true, ..SheetOptions::default() }).contains(&"Screenshot frame".to_string()));
    }

    #[test]
    fn selection_only_measures_just_the_selected_objects() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        let a = piece(&mut doc, l, "A", (3.0, 3.0), (0.0, 0.0), Rgba::rgb(200, 0, 0));
        let b = piece(&mut doc, l, "B", (4.0, 2.0), (4.0, 0.0), Rgba::rgb(0, 200, 0));
        piece(&mut doc, l, "C", (6.0, 6.0), (0.0, 4.0), Rgba::rgb(0, 0, 200));
        let opts = SheetOptions { only_objects: Some(vec![a, b]), ..SheetOptions::default() };
        let ids: Vec<_> = collect_elements(&doc, &opts).into_iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![a, b]);
        let sheet = build_sheet(&doc, &opts, &fonts()).unwrap();
        assert_eq!(sheet.items.len(), 2);
        // An explicit selection overrides the minimum size, so a small selected piece is kept.
        let small = piece(&mut doc, l, "Small", (0.3, 0.3), (9.0, 9.0), Rgba::BLACK);
        let picked = SheetOptions { only_objects: Some(vec![small]), ..SheetOptions::default() };
        assert_eq!(collect_elements(&doc, &picked).len(), 1);
    }

    /// Count of non-white pixels in the image.
    fn ink(img: &RasterImage) -> usize {
        img.rgba.as_chunks::<4>().0.iter().filter(|p| p[..3] != [255, 255, 255]).count()
    }

    #[test]
    fn white_pieces_get_a_dark_outline_on_the_sheet() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        let id = piece(&mut doc, l, "Cardstock", (4.0, 4.0), (0.0, 0.0), Rgba::rgb(255, 255, 255));
        doc.find_mut(id).unwrap().style = Style { stroke: Rgba::TRANSPARENT, stroke_width_mm: 0.0, fill: Some(Rgba::rgb(255, 255, 255)), ..Style::default() };
        let sheet = build_sheet(&doc, &SheetOptions::default(), &fonts()).unwrap();
        let plain = raster::render_document(&sheet.document, &RasterOptions { dpi: 100.0, include_background: false, ..RasterOptions::default() }).unwrap();
        let rendered = render_sheet(&doc, &SheetOptions::default(), &fonts(), 100.0).unwrap();
        let outline_only = ink(&rendered) - ink(&plain);
        assert!(outline_only > 300, "the 4-inch piece gets a visible outline, got {outline_only} px");

        // The outline sits on the piece boundary and is dark.
        let piece_rect = sheet.items[0].pieces[0];
        let s = 100.0 / 25.4;
        let top_edge = rendered.pixel(((piece_rect.x0 + piece_rect.width() / 2.0) * s) as u32, (piece_rect.y0 * s) as u32);
        assert!(top_edge[0] < 150 && top_edge[1] < 150, "{top_edge:?}");
        let inside = rendered.pixel(((piece_rect.x0 + piece_rect.width() / 2.0) * s) as u32, ((piece_rect.y0 + piece_rect.height() / 2.0) * s) as u32);
        assert_eq!(inside, [255, 255, 255, 255], "the white fill stays white");
    }

    #[test]
    fn colored_and_dark_stroked_pieces_keep_their_own_styles() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        let colored = piece(&mut doc, l, "Colored", (2.0, 2.0), (0.0, 0.0), Rgba::rgb(240, 240, 100));
        let mut navy = Style::paper(Rgba::rgb(255, 255, 255));
        navy.stroke = Rgba::rgb(0, 0, 128);
        navy.stroke_width_mm = 0.8;
        let outlined = piece(&mut doc, l, "Navy", (2.0, 2.0), (3.0, 0.0), Rgba::rgb(255, 255, 255));
        doc.find_mut(outlined).unwrap().style = navy;
        let before = doc.clone();
        outline_white_pieces(&mut doc, 150.0);
        assert_eq!(doc.find(colored).unwrap().style, before.find(colored).unwrap().style);
        assert_eq!(doc.find(outlined).unwrap().style.stroke, Rgba::rgb(0, 0, 128));

        let mut white = Document::default();
        let wl = white.default_layer();
        let id = piece(&mut white, wl, "W", (2.0, 2.0), (0.0, 0.0), Rgba::rgb(238, 240, 255));
        white.find_mut(id).unwrap().style.stroke = Rgba::rgb(250, 250, 250);
        outline_white_pieces(&mut white, 150.0);
        let st = &white.find(id).unwrap().style;
        assert_eq!(st.stroke, OUTLINE_COLOR, "a near-white stroke is replaced");
        assert!((st.stroke_width_mm - OUTLINE_PX * 25.4 / 150.0).abs() < 1e-9);
    }

    #[test]
    fn hairline_cut_paths_show_on_the_sheet() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        let mut o = Object::path("Cut only", l, Rect::new(0.0, 0.0, 80.0, 60.0).to_path(0.0));
        o.style = Style { stroke: Rgba::rgb(224, 0, 0), stroke_width_mm: 0.0, fill: None, ..Style::default() };
        doc.objects.push(o);
        let opts = SheetOptions::default();
        let sheet = build_sheet(&doc, &opts, &fonts()).unwrap();
        let rendered = render_sheet(&doc, &opts, &fonts(), 100.0).unwrap();
        let no_art = {
            let mut s = sheet.document.clone();
            s.objects.retain(|o| o.name.starts_with("Label"));
            raster::render_document(&s, &RasterOptions { dpi: 100.0, ..RasterOptions::default() }).unwrap()
        };
        assert!(ink(&rendered) > ink(&no_art) + 200, "the hairline outline is drawn");
        let r = sheet.items[0].pieces[0];
        let s = 100.0 / 25.4;
        let edge = rendered.pixel(((r.x0 + r.width() / 2.0) * s) as u32, (r.y0 * s) as u32);
        assert!(edge[1] < 200 && edge[0] > 150, "a red cut line on the piece edge: {edge:?}");
    }
}
