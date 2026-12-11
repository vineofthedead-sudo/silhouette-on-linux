//! Pure-Rust raster preview renderer: draws a [`Document`] to an RGBA buffer at a chosen DPI and
//! encodes it as PNG or JPEG.
//!
//! The page is rendered from its top-left corner, `width_mm / 25.4 * dpi` pixels wide. Solid,
//! gradient and pattern fills, dashed strokes, `EvenOdd` compound paths, text outlines, placed
//! images (with crop, extraction mask and saturation/contrast/brightness adjustments) and the
//! optional page background are drawn. Registration marks and the cut border are not: this is a
//! picture of the artwork, not a print layout.

use std::path::Path;

use image::ImageEncoder as _;
use ss_doc::{Document, GradientFill, ImageData, Object, ObjectKind, PatternFill, Rgba};
use ss_geom::{Affine, BezPath, PathEl, Rect};
use tiny_skia as sk;

use crate::bounds::ExportBounds;

pub const DEFAULT_DPI: f64 = 150.0;
pub const DEFAULT_JPEG_QUALITY: u8 = 92;
pub const MIN_DPI: f64 = 10.0;
pub const MAX_DPI: f64 = 1200.0;
/// Largest image the renderer will allocate (RGBA, 4 bytes per pixel).
pub const MAX_PIXELS: u64 = 100_000_000;
/// Thinnest line the renderer draws, in output pixels. Real files keep cut lines as hairlines
/// (width 0) that would otherwise disappear.
pub const MIN_STROKE_PX: f64 = 1.5;
/// Color of a path that has neither a fill nor a stroke, so a cut-only path still shows.
const CUT_LINE_COLOR: Rgba = Rgba::rgb(224, 0, 0);
const MM_PER_INCH: f64 = 25.4;

#[derive(Debug, thiserror::Error)]
pub enum RasterError {
    #[error("DPI must be between {MIN_DPI} and {MAX_DPI}")]
    InvalidDpi,
    #[error("the page is empty or too small to render")]
    EmptyPage,
    #[error("{0}x{1} pixels is too large; lower the DPI")]
    TooLarge(u64, u64),
    #[error("cannot encode the image: {0}")]
    Encode(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("unsupported image type; use .jpg or .png")]
    UnknownFormat,
}

/// What lies behind the artwork.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backdrop {
    White,
    /// Transparent pixels; only meaningful for PNG (JPEG is always flattened onto white).
    Transparent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Jpeg,
    Png,
}

impl ImageFormat {
    /// `.jpg`, `.jpeg` and `.png` (any case).
    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_string_lossy().to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "png" => Some(Self::Png),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RasterOptions {
    pub dpi: f64,
    pub backdrop: Backdrop,
    /// Draw `Document.background` under the artwork.
    pub include_background: bool,
    /// Which part of the design plane is drawn.
    pub bounds: ExportBounds,
    /// Strokes (and unfilled, unstroked paths) are drawn at least this wide, in output pixels.
    pub min_stroke_px: f64,
}

impl Default for RasterOptions {
    fn default() -> Self {
        Self { dpi: DEFAULT_DPI, backdrop: Backdrop::White, include_background: true, bounds: ExportBounds::MatPage, min_stroke_px: MIN_STROKE_PX }
    }
}

/// Straight-alpha RGBA8 pixels, row-major from the top-left.
#[derive(Debug, Clone, PartialEq)]
pub struct RasterImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RasterImage {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y as usize) * self.width as usize + x as usize) * 4;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }

    pub fn encode_png(&self) -> Result<Vec<u8>, RasterError> {
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&self.rgba, self.width, self.height, image::ExtendedColorType::Rgba8)
            .map_err(|e| RasterError::Encode(e.to_string()))?;
        Ok(out)
    }

    /// JPEG has no alpha: pixels are flattened onto white first.
    pub fn encode_jpeg(&self, quality: u8) -> Result<Vec<u8>, RasterError> {
        let mut rgb = Vec::with_capacity(self.rgba.len() / 4 * 3);
        for p in self.rgba.as_chunks::<4>().0 {
            let a = u32::from(p[3]);
            rgb.extend(p[..3].iter().map(|&c| ((u32::from(c) * a + 255 * (255 - a) + 127) / 255) as u8));
        }
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100))
            .write_image(&rgb, self.width, self.height, image::ExtendedColorType::Rgb8)
            .map_err(|e| RasterError::Encode(e.to_string()))?;
        Ok(out)
    }

    pub fn encode(&self, format: ImageFormat, jpeg_quality: u8) -> Result<Vec<u8>, RasterError> {
        match format {
            ImageFormat::Png => self.encode_png(),
            ImageFormat::Jpeg => self.encode_jpeg(jpeg_quality),
        }
    }

    /// Writes `.jpg` / `.png` chosen by the extension.
    pub fn save(&self, path: &Path, jpeg_quality: u8) -> Result<(), RasterError> {
        let format = ImageFormat::from_path(path).ok_or(RasterError::UnknownFormat)?;
        write_atomic(path, &self.encode(format, jpeg_quality)?)?;
        Ok(())
    }
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp-save");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Pixel size of `doc`'s page at `dpi`.
pub fn pixel_size(doc: &Document, dpi: f64) -> Result<(u32, u32), RasterError> {
    pixel_size_of(doc.page.rect(), dpi)
}

/// Pixel size of the millimeter rectangle `area` at `dpi`.
pub fn pixel_size_of(area: Rect, dpi: f64) -> Result<(u32, u32), RasterError> {
    if !(MIN_DPI..=MAX_DPI).contains(&dpi) {
        return Err(RasterError::InvalidDpi);
    }
    let scale = dpi / MM_PER_INCH;
    let (w, h) = ((area.width() * scale).round(), (area.height() * scale).round());
    if !(w >= 1.0 && h >= 1.0) {
        return Err(RasterError::EmptyPage);
    }
    if w * h > MAX_PIXELS as f64 {
        return Err(RasterError::TooLarge(w as u64, h as u64));
    }
    Ok((w as u32, h as u32))
}

/// Renders the visible artwork of `doc`.
pub fn render_document(doc: &Document, opts: &RasterOptions) -> Result<RasterImage, RasterError> {
    let area = opts.bounds.rect(doc);
    let (w, h) = pixel_size_of(area, opts.dpi)?;
    let mut pixmap = sk::Pixmap::new(w, h).ok_or(RasterError::TooLarge(u64::from(w), u64::from(h)))?;
    pixmap.fill(match opts.backdrop {
        Backdrop::White => sk::Color::WHITE,
        Backdrop::Transparent => sk::Color::TRANSPARENT,
    });
    let scale = opts.dpi / MM_PER_INCH;
    let min_stroke_mm = if opts.min_stroke_px.is_finite() { opts.min_stroke_px.max(0.0) / scale } else { 0.0 };
    let mut r = Renderer { pixmap, scale, view: Affine::scale(scale) * Affine::translate((-area.x0, -area.y0)), min_stroke_mm };
    if opts.include_background
        && let Some(bg) = &doc.background
    {
        r.image(bg, Affine::IDENTITY);
    }
    for o in doc.visible_objects() {
        r.object(o, Affine::IDENTITY);
    }
    let rgba = r
        .pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    Ok(RasterImage { width: w, height: h, rgba })
}

/// Renders `doc` and writes it as `.jpg` or `.png` (by extension).
pub fn export_image(doc: &Document, path: &Path, opts: &RasterOptions, jpeg_quality: u8) -> Result<(), RasterError> {
    ImageFormat::from_path(path).ok_or(RasterError::UnknownFormat)?;
    render_document(doc, opts)?.save(path, jpeg_quality)
}

struct Renderer {
    pixmap: sk::Pixmap,
    /// Pixels per millimeter.
    scale: f64,
    /// Page millimeters to pixels: scale, and shift so the exported area starts at the corner.
    view: Affine,
    min_stroke_mm: f64,
}

fn ts(a: Affine) -> sk::Transform {
    let [a, b, c, d, e, f] = a.as_coeffs();
    sk::Transform::from_row(a as f32, b as f32, c as f32, d as f32, e as f32, f as f32)
}

fn color(c: Rgba) -> sk::Color {
    sk::Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn sk_path(p: &BezPath) -> Option<sk::Path> {
    let mut b = sk::PathBuilder::new();
    let f = |v: f64| v as f32;
    for el in p.elements() {
        match *el {
            PathEl::MoveTo(a) => b.move_to(f(a.x), f(a.y)),
            PathEl::LineTo(a) => b.line_to(f(a.x), f(a.y)),
            PathEl::QuadTo(a, c) => b.quad_to(f(a.x), f(a.y), f(c.x), f(c.y)),
            PathEl::CurveTo(a, c, e) => b.cubic_to(f(a.x), f(a.y), f(c.x), f(c.y), f(e.x), f(e.y)),
            PathEl::ClosePath => b.close(),
        }
    }
    b.finish()
}

/// Decoded pattern tile as a premultiplied pixmap.
fn tile_pixmap(p: &PatternFill) -> Option<sk::Pixmap> {
    let img = image::load_from_memory(&p.encoded).ok()?.to_rgba8();
    premultiplied_pixmap(img.width(), img.height(), img.into_raw())
}

fn premultiplied_pixmap(w: u32, h: u32, mut rgba: Vec<u8>) -> Option<sk::Pixmap> {
    premultiply(&mut rgba);
    sk::Pixmap::from_vec(rgba, sk::IntSize::from_wh(w, h)?)
}

fn premultiply(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        if a != 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
}

impl Renderer {
    fn object(&mut self, o: &Object, parent: Affine) {
        let m = parent * o.transform;
        match &o.kind {
            ObjectKind::Group { children } => {
                for c in children.iter().filter(|c| c.visible) {
                    self.object(c, m);
                }
            }
            ObjectKind::Image(img) => self.image(img, m),
            ObjectKind::Path { path, .. } | ObjectKind::Text { outlines: path, .. } => {
                if !path.elements().is_empty() {
                    self.shape(o, &ss_geom::ops::transformed(path, m), m);
                }
            }
        }
    }

    /// `page` is the outline in page millimeters; `m` is the object's local-to-page transform
    /// (needed by pattern fills, which are anchored to the object).
    fn shape(&mut self, o: &Object, page: &BezPath, m: Affine) {
        let Some(path) = sk_path(page) else { return };
        let base = ts(self.view);
        let rule = if o.fill_rule() == ss_geom::FillRule::EvenOdd { sk::FillRule::EvenOdd } else { sk::FillRule::Winding };
        let bbox = ss_geom::Shape::bounding_box(page);

        let pattern = o.style.fill_pattern.as_deref().and_then(|p| tile_pixmap(p).map(|t| (p, t)));
        let gradient = if pattern.is_none() { o.style.fill_gradient.as_ref().and_then(|g| gradient_shader(g, bbox)) } else { None };
        let filled = pattern.is_some() || gradient.is_some() || o.style.fill.is_some();
        if let Some((p, tile)) = &pattern {
            let (w, h) = (f64::from(p.width_px.max(1)), f64::from(p.height_px.max(1)));
            let map = m * match p.transform {
                Some(t) => Affine::new(t),
                None => Affine::scale_non_uniform(p.tile_width_mm / w, p.tile_height_mm / h),
            };
            let paint = sk::Paint {
                shader: sk::Pattern::new(tile.as_ref(), sk::SpreadMode::Repeat, sk::FilterQuality::Bilinear, 1.0, ts(map)),
                anti_alias: true,
                ..sk::Paint::default()
            };
            self.pixmap.fill_path(&path, &paint, rule, base, None);
        } else if let Some(shader) = gradient {
            let paint = sk::Paint { shader, anti_alias: true, ..sk::Paint::default() };
            self.pixmap.fill_path(&path, &paint, rule, base, None);
        } else if let Some(fill) = o.style.fill {
            let mut paint = sk::Paint { anti_alias: true, ..sk::Paint::default() };
            paint.set_color(color(fill));
            self.pixmap.fill_path(&path, &paint, rule, base, None);
        }

        let st = &o.style;
        let line_color = if st.stroke.a > 0 {
            Some(st.stroke)
        } else if !filled {
            Some(CUT_LINE_COLOR)
        } else {
            None
        };
        if let Some(line_color) = line_color {
            let mut paint = sk::Paint { anti_alias: true, ..sk::Paint::default() };
            paint.set_color(color(line_color));
            let width = st.stroke_width_mm.max(self.min_stroke_mm);
            let mut stroke = sk::Stroke { width: width as f32, ..sk::Stroke::default() };
            if !st.dash_mm.is_empty() && st.dash_mm.iter().all(|d| d.is_finite() && *d > 0.0) {
                let mut dashes: Vec<f32> = st.dash_mm.iter().map(|d| *d as f32).collect();
                if dashes.len() % 2 == 1 {
                    dashes.extend_from_within(..);
                }
                stroke.dash = sk::StrokeDash::new(dashes, 0.0);
            }
            self.pixmap.stroke_path(&path, &paint, &stroke, base, None);
        }
    }

    fn image(&mut self, img: &ImageData, m: Affine) {
        let Some((mut px, mut w, mut h)) = decode_adjusted(img) else { return };
        let rect = img.placement();
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        if let Some(mask) = &img.consumed_mask
            && (w, h) == (img.width_px, img.height_px)
        {
            ss_geom::trace::apply_consumed_mask_to_rgba(&mut px, w as usize, h as usize, mask, w as usize, h as usize);
        }
        premultiply(&mut px);
        // Heavy downscales alias with bilinear sampling, so shrink with a box-like filter first.
        let det = m.determinant().abs().sqrt();
        let out_w = (rect.width() * det * self.scale).round().max(1.0);
        if f64::from(w) > out_w * 2.0 {
            let (nw, nh) = (out_w as u32, ((out_w * f64::from(h) / f64::from(w)).round() as u32).max(1));
            if let Some(src) = image::RgbaImage::from_raw(w, h, px.clone()) {
                px = image::imageops::resize(&src, nw, nh, image::imageops::FilterType::Triangle).into_raw();
                (w, h) = (nw, nh);
            }
        }
        let Some(tile) = sk::IntSize::from_wh(w, h).and_then(|s| sk::Pixmap::from_vec(px, s)) else { return };
        let [u0, v0, u1, v1] = img.crop_uv();
        let (fw, fh) = (f64::from(w), f64::from(h));
        let Some(src_rect) = sk::Rect::from_ltrb((u0 * fw) as f32, (v0 * fh) as f32, (u1 * fw) as f32, (v1 * fh) as f32) else { return };
        let paint = sk::Paint {
            shader: sk::Pattern::new(tile.as_ref(), sk::SpreadMode::Pad, sk::FilterQuality::Bilinear, 1.0, sk::Transform::identity()),
            anti_alias: true,
            ..sk::Paint::default()
        };
        let to_page = self.view * m * Affine::translate((rect.x0, rect.y0)) * Affine::scale_non_uniform(rect.width() / fw, rect.height() / fh);
        self.pixmap.fill_rect(src_rect, &paint, ts(to_page), None);
    }
}

/// Straight-alpha pixels of `img` with its adjustments applied, before crop and mask, sharing the
/// image's own adjusted-pixel cache.
fn decode_adjusted(img: &ImageData) -> Option<(Vec<u8>, u32, u32)> {
    let decoded = image::load_from_memory(&img.encoded).ok()?.to_rgba8();
    let (w, h) = (decoded.width(), decoded.height());
    if (w, h) != (img.width_px, img.height_px) {
        let mut px = decoded.into_raw();
        img.adjustments.apply(&mut px);
        return Some((px, w, h));
    }
    let mut raw = Some(decoded.into_raw());
    let adjusted = img.adjusted_rgba(|| raw.take())?;
    Some((adjusted.to_vec(), w, h))
}

/// Gradient fills live in the object's bounding box, like the SVG export's `objectBoundingBox`.
fn gradient_shader(g: &GradientFill, bbox: Rect) -> Option<sk::Shader<'static>> {
    if g.stops.is_empty() || bbox.width() <= 0.0 || bbox.height() <= 0.0 {
        return None;
    }
    let mut stops: Vec<(f64, Rgba)> = g.stops.clone();
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    let stops: Vec<sk::GradientStop> = stops.into_iter().map(|(p, c)| sk::GradientStop::new(p.clamp(0.0, 1.0) as f32, color(c))).collect();
    let unit_to_page = ts(Affine::translate((bbox.x0, bbox.y0)) * Affine::scale_non_uniform(bbox.width(), bbox.height()));
    if g.radial {
        let c = sk::Point::from_xy(0.5, 0.5);
        sk::RadialGradient::new(c, c, 0.5, stops, sk::SpreadMode::Pad, unit_to_page)
    } else {
        let rad = g.angle_deg.to_radians();
        let (dx, dy) = (rad.cos() as f32, rad.sin() as f32);
        let a = sk::Point::from_xy(0.5 - 0.5 * dx, 0.5 - 0.5 * dy);
        let b = sk::Point::from_xy(0.5 + 0.5 * dx, 0.5 + 0.5 * dy);
        sk::LinearGradient::new(a, b, stops, sk::SpreadMode::Pad, unit_to_page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_doc::{Layer, Style};
    use ss_geom::Shape as _;

    fn square(layer: ss_doc::LayerId, rect: Rect, color: Rgba) -> Object {
        let mut o = Object::path("Square", layer, rect.to_path(0.0));
        o.style = Style { stroke: Rgba::TRANSPARENT, stroke_width_mm: 0.0, fill: Some(color), ..Style::default() };
        o
    }

    fn doc_100mm() -> Document {
        let mut doc = Document::default();
        doc.page.width_mm = 100.0;
        doc.page.height_mm = 50.0;
        doc
    }

    /// Pixel at page position (mm) for a render at `dpi`.
    fn at(img: &RasterImage, dpi: f64, x_mm: f64, y_mm: f64) -> [u8; 4] {
        let s = dpi / 25.4;
        img.pixel((x_mm * s) as u32, (y_mm * s) as u32)
    }

    #[test]
    fn page_size_follows_dpi_and_the_background_is_white() {
        let doc = doc_100mm();
        let img = render_document(&doc, &RasterOptions { dpi: 254.0, ..RasterOptions::default() }).unwrap();
        assert_eq!((img.width, img.height), (1000, 500));
        assert_eq!(img.rgba.len(), 1000 * 500 * 4);
        assert_eq!(img.pixel(10, 10), [255, 255, 255, 255]);
        let t = render_document(&doc, &RasterOptions { dpi: 254.0, backdrop: Backdrop::Transparent, ..RasterOptions::default() }).unwrap();
        assert_eq!(t.pixel(10, 10)[3], 0);
        assert_eq!(pixel_size(&Document::default(), DEFAULT_DPI).unwrap(), (1800, 1800));
    }

    #[test]
    fn rejects_bad_dpi_and_huge_pages() {
        let doc = doc_100mm();
        assert!(matches!(render_document(&doc, &RasterOptions { dpi: 0.0, ..RasterOptions::default() }), Err(RasterError::InvalidDpi)));
        assert!(matches!(render_document(&doc, &RasterOptions { dpi: f64::NAN, ..RasterOptions::default() }), Err(RasterError::InvalidDpi)));
        let mut big = Document::default();
        big.page.width_mm = 2000.0;
        big.page.height_mm = 2000.0;
        assert!(matches!(pixel_size(&big, 1200.0), Err(RasterError::TooLarge(..))));
    }

    #[test]
    fn shapes_are_colored_inside_and_white_outside() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        doc.objects.push(square(l, Rect::new(10.0, 10.0, 30.0, 30.0), Rgba::rgb(200, 0, 0)));
        doc.objects.push(square(l, Rect::new(60.0, 10.0, 90.0, 40.0), Rgba::rgb(0, 0, 200)));
        let img = render_document(&doc, &RasterOptions::default()).unwrap();
        assert_eq!(at(&img, 150.0, 20.0, 20.0), [200, 0, 0, 255]);
        assert_eq!(at(&img, 150.0, 75.0, 25.0), [0, 0, 200, 255]);
        assert_eq!(at(&img, 150.0, 45.0, 25.0), [255, 255, 255, 255]);
        assert_eq!(at(&img, 150.0, 2.0, 2.0), [255, 255, 255, 255]);
    }

    #[test]
    fn even_odd_compound_paths_keep_their_hole() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        let mut ring = Rect::new(10.0, 5.0, 50.0, 45.0).to_path(0.0);
        ring.extend(Rect::new(20.0, 15.0, 40.0, 35.0).to_path(0.0));
        let mut o = Object::path("Ring", l, ring);
        o.style = Style { stroke: Rgba::TRANSPARENT, stroke_width_mm: 0.0, fill: Some(Rgba::rgb(0, 150, 0)), ..Style::default() };
        doc.objects.push(o);
        let img = render_document(&doc, &RasterOptions::default()).unwrap();
        assert_eq!(at(&img, 150.0, 14.0, 25.0), [0, 150, 0, 255], "the ring body is filled");
        assert_eq!(at(&img, 150.0, 30.0, 25.0), [255, 255, 255, 255], "the hole stays empty");
    }

    #[test]
    fn strokes_dashes_and_groups_draw_with_their_own_style() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        let mut line = Object::path("Line", l, {
            let mut p = BezPath::new();
            p.move_to((10.0, 25.0));
            p.line_to((90.0, 25.0));
            p
        });
        line.style = Style { stroke: Rgba::rgb(0, 0, 0), stroke_width_mm: 2.0, fill: None, ..Style::default() };
        let mut g = Object::path("Group", l, BezPath::new());
        g.kind = ObjectKind::Group { children: vec![square(l, Rect::new(10.0, 30.0, 20.0, 40.0), Rgba::rgb(10, 200, 10))] };
        g.transform = Affine::translate((5.0, 0.0));
        doc.objects.push(line.clone());
        doc.objects.push(g);
        let img = render_document(&doc, &RasterOptions::default()).unwrap();
        assert_eq!(at(&img, 150.0, 50.0, 25.0), [0, 0, 0, 255]);
        assert_eq!(at(&img, 150.0, 20.0, 35.0), [10, 200, 10, 255], "the group transform moves its child");
        assert_eq!(at(&img, 150.0, 8.0, 35.0), [255, 255, 255, 255]);

        line.style.dash_mm = vec![10.0, 10.0];
        let mut dashed = doc_100mm();
        dashed.objects.push(line);
        let img = render_document(&dashed, &RasterOptions::default()).unwrap();
        assert_eq!(at(&img, 150.0, 15.0, 25.0), [0, 0, 0, 255], "inside a dash");
        assert_eq!(at(&img, 150.0, 25.0, 25.0), [255, 255, 255, 255], "inside a gap");
    }

    #[test]
    fn hidden_layers_and_objects_are_not_drawn() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        let hidden = Layer { visible: false, ..Layer::new("Hidden") };
        let hid = hidden.id;
        doc.layers.push(hidden);
        doc.objects.push(square(hid, Rect::new(10.0, 10.0, 30.0, 30.0), Rgba::BLACK));
        let mut off = square(l, Rect::new(40.0, 10.0, 60.0, 30.0), Rgba::BLACK);
        off.visible = false;
        doc.objects.push(off);
        let img = render_document(&doc, &RasterOptions::default()).unwrap();
        assert_eq!(at(&img, 150.0, 20.0, 20.0), [255, 255, 255, 255]);
        assert_eq!(at(&img, 150.0, 50.0, 20.0), [255, 255, 255, 255]);
    }

    #[test]
    fn gradients_blend_across_the_shape() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        let mut o = square(l, Rect::new(0.0, 0.0, 100.0, 50.0), Rgba::BLACK);
        o.style.fill_gradient = Some(GradientFill { stops: vec![(0.0, Rgba::rgb(255, 0, 0)), (1.0, Rgba::rgb(0, 0, 255))], angle_deg: 0.0, radial: false });
        doc.objects.push(o);
        let img = render_document(&doc, &RasterOptions::default()).unwrap();
        let (left, right) = (at(&img, 150.0, 2.0, 25.0), at(&img, 150.0, 98.0, 25.0));
        assert!(left[0] > 230 && left[2] < 25, "{left:?}");
        assert!(right[2] > 230 && right[0] < 25, "{right:?}");
    }

    fn solid_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        let px: Vec<u8> = (0..w * h).flat_map(|_| rgba).collect();
        image::codecs::png::PngEncoder::new(&mut out).write_image(&px, w, h, image::ExtendedColorType::Rgba8).unwrap();
        out
    }

    /// Left half red, right half blue.
    fn two_tone_png() -> Vec<u8> {
        let (w, h) = (20u32, 10u32);
        let px: Vec<u8> = (0..w * h).flat_map(|i| if i % w < w / 2 { [255, 0, 0, 255] } else { [0, 0, 255, 255] }).collect();
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out).write_image(&px, w, h, image::ExtendedColorType::Rgba8).unwrap();
        out
    }

    #[test]
    fn placed_images_respect_crop_adjustments_and_background() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        let mut img = ImageData::from_png(two_tone_png(), Rect::new(0.0, 0.0, 40.0, 20.0)).unwrap();
        let mut o = Object::image("Picture", l, img.clone());
        o.transform = Affine::translate((10.0, 10.0));
        doc.objects.push(o);
        let r = render_document(&doc, &RasterOptions::default()).unwrap();
        assert_eq!(at(&r, 150.0, 15.0, 20.0), [255, 0, 0, 255]);
        assert_eq!(at(&r, 150.0, 45.0, 20.0), [0, 0, 255, 255]);
        assert_eq!(at(&r, 150.0, 5.0, 20.0), [255, 255, 255, 255]);

        // Cropping to the right half leaves only blue, shown where that half sits.
        img.crop_rect = Some([0.5, 0.0, 1.0, 1.0]);
        doc.objects[0].kind = ObjectKind::Image(img.clone());
        let r = render_document(&doc, &RasterOptions::default()).unwrap();
        assert_eq!(at(&r, 150.0, 15.0, 20.0), [255, 255, 255, 255], "the cropped half is gone");
        assert_eq!(at(&r, 150.0, 45.0, 20.0), [0, 0, 255, 255]);

        // Brightness -100 darkens the picture.
        img.crop_rect = None;
        img.adjustments.brightness = -100.0;
        doc.objects[0].kind = ObjectKind::Image(img);
        let r = render_document(&doc, &RasterOptions::default()).unwrap();
        let p = at(&r, 150.0, 45.0, 20.0);
        assert!(p[2] < 140 && p[0] < 10, "{p:?}");

        // A background shows under the artwork unless it is switched off.
        doc.objects.clear();
        let mut bg = ImageData::from_png(solid_png(4, 4, [0, 200, 0, 255]), Rect::new(0.0, 0.0, 100.0, 50.0)).unwrap();
        bg.rect = [0.0, 0.0, 100.0, 50.0];
        doc.background = Some(bg);
        let with = render_document(&doc, &RasterOptions::default()).unwrap();
        let without = render_document(&doc, &RasterOptions { include_background: false, ..RasterOptions::default() }).unwrap();
        assert_eq!(at(&with, 150.0, 50.0, 25.0), [0, 200, 0, 255]);
        assert_eq!(at(&without, 150.0, 50.0, 25.0), [255, 255, 255, 255]);
    }

    #[test]
    fn extracted_pixels_are_not_drawn() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        let mut img = ImageData::from_png(solid_png(10, 10, [255, 0, 0, 255]), Rect::new(0.0, 0.0, 50.0, 50.0)).unwrap();
        let mut mask = vec![0u8; 100];
        for y in 0..10 {
            for x in 0..5 {
                mask[y * 10 + x] = 255;
            }
        }
        img.consumed_mask = Some(mask);
        doc.objects.push(Object::image("Picture", l, img));
        let r = render_document(&doc, &RasterOptions::default()).unwrap();
        assert_eq!(at(&r, 150.0, 10.0, 25.0), [255, 255, 255, 255], "extracted half");
        assert_eq!(at(&r, 150.0, 40.0, 25.0), [255, 0, 0, 255]);
    }

    #[test]
    fn png_and_jpeg_encode_with_the_right_size_and_alpha_handling() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        doc.objects.push(square(l, Rect::new(10.0, 10.0, 40.0, 40.0), Rgba::rgb(255, 0, 0)));
        let opts = RasterOptions { dpi: 100.0, backdrop: Backdrop::Transparent, ..RasterOptions::default() };
        let img = render_document(&doc, &opts).unwrap();

        let png = image::load_from_memory(&img.encode_png().unwrap()).unwrap().to_rgba8();
        assert_eq!((png.width(), png.height()), (img.width, img.height));
        assert_eq!(png.get_pixel(5, 5)[3], 0, "transparent PNG keeps its alpha");

        let jpg_bytes = img.encode_jpeg(DEFAULT_JPEG_QUALITY).unwrap();
        assert_eq!(&jpg_bytes[..2], b"\xFF\xD8");
        let jpg = image::load_from_memory(&jpg_bytes).unwrap().to_rgb8();
        assert_eq!((jpg.width(), jpg.height()), (img.width, img.height));
        let bg = jpg.get_pixel(5, 5);
        assert!(bg[0] > 245 && bg[1] > 245 && bg[2] > 245, "JPEG is flattened onto white: {bg:?}");
        let red = jpg.get_pixel(img.width / 4, img.height / 2);
        assert!(red[0] > 230 && red[1] < 30, "{red:?}");
        assert!(img.encode_jpeg(10).unwrap().len() < img.encode_jpeg(95).unwrap().len(), "quality changes the size");
    }

    #[test]
    fn export_image_chooses_the_format_by_extension() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        doc.objects.push(square(l, Rect::new(10.0, 10.0, 40.0, 40.0), Rgba::BLACK));
        let dir = std::env::temp_dir().join(format!("ssfmt-raster-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let opts = RasterOptions { dpi: 50.0, ..RasterOptions::default() };
        export_image(&doc, &dir.join("a.JPG"), &opts, 90).unwrap();
        export_image(&doc, &dir.join("a.png"), &opts, 90).unwrap();
        assert_eq!(&std::fs::read(dir.join("a.JPG")).unwrap()[..2], b"\xFF\xD8");
        assert_eq!(&std::fs::read(dir.join("a.png")).unwrap()[1..4], b"PNG");
        assert!(matches!(export_image(&doc, &dir.join("a.gif"), &opts, 90), Err(RasterError::UnknownFormat)));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn hairline_cut_paths_stay_visible_at_the_minimum_stroke_width() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        let mut line = Object::path("Cut", l, {
            let mut p = BezPath::new();
            p.move_to((10.0, 25.0));
            p.line_to((90.0, 25.0));
            p
        });
        line.style = Style { stroke: Rgba::rgb(220, 0, 0), stroke_width_mm: 0.0, fill: None, ..Style::default() };
        doc.objects.push(line);
        let img = render_document(&doc, &RasterOptions::default()).unwrap();
        let y = (25.0 * 150.0 / 25.4) as u32;
        let x = (50.0 * 150.0 / 25.4) as u32;
        let dark: Vec<u32> = (y.saturating_sub(4)..y + 4).filter(|&yy| img.pixel(x, yy)[1] < 200).collect();
        assert!(!dark.is_empty(), "a 0 pt stroke still draws");
        let covered: f64 = (y.saturating_sub(4)..y + 4).map(|yy| 1.0 - f64::from(img.pixel(x, yy)[1]) / 255.0).sum();
        assert!(covered >= 1.2, "about 1.5 px of ink across the line, got {covered}");

        // A larger minimum draws a wider line.
        let bold = render_document(&doc, &RasterOptions { min_stroke_px: 4.0, ..RasterOptions::default() }).unwrap();
        let bold_covered: f64 = (y.saturating_sub(6)..y + 6).map(|yy| 1.0 - f64::from(bold.pixel(x, yy)[1]) / 255.0).sum();
        assert!(bold_covered > covered + 1.5, "{bold_covered} vs {covered}");
    }

    #[test]
    fn paths_with_neither_fill_nor_stroke_are_drawn_as_cut_lines() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        let mut o = Object::path("Ghost", l, Rect::new(20.0, 10.0, 60.0, 40.0).to_path(0.0));
        o.style = Style { stroke: Rgba::TRANSPARENT, stroke_width_mm: 0.0, fill: None, ..Style::default() };
        doc.objects.push(o);
        let img = render_document(&doc, &RasterOptions::default()).unwrap();
        let non_white = img.rgba.as_chunks::<4>().0.iter().filter(|p| p[..3] != [255, 255, 255]).count();
        assert!(non_white > 100, "the outline shows, got {non_white} pixels");
        let s = 150.0 / 25.4;
        assert_eq!(img.pixel((40.0 * s) as u32, (25.0 * s) as u32), [255, 255, 255, 255], "the inside stays empty");
    }

    #[test]
    fn filled_shapes_without_a_stroke_do_not_gain_an_outline() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        doc.objects.push(square(l, Rect::new(20.0, 10.0, 60.0, 40.0), Rgba::rgb(255, 255, 255)));
        let img = render_document(&doc, &RasterOptions::default()).unwrap();
        assert!(img.rgba.as_chunks::<4>().0.iter().all(|p| p == &[255, 255, 255, 255]));
    }

    #[test]
    fn all_objects_bounds_include_off_mat_shapes_and_shift_the_origin() {
        let mut doc = doc_100mm();
        let l = doc.default_layer();
        doc.objects.push(square(l, Rect::new(10.0, 10.0, 30.0, 30.0), Rgba::rgb(200, 0, 0)));
        doc.objects.push(square(l, Rect::new(120.0, 10.0, 140.0, 30.0), Rgba::rgb(0, 0, 200)));
        doc.objects.push(square(l, Rect::new(-30.0, 10.0, -20.0, 30.0), Rgba::rgb(0, 200, 0)));

        let mat = render_document(&doc, &RasterOptions::default()).unwrap();
        assert_eq!((mat.width, mat.height), (591, 295));
        assert!(!mat.rgba.as_chunks::<4>().0.contains(&[0, 0, 200, 255]), "the mat export clips the off-mat piece");

        let opts = RasterOptions { bounds: ExportBounds::all_objects(), ..RasterOptions::default() };
        let all = render_document(&doc, &opts).unwrap();
        let s = 150.0 / 25.4;
        // x from -35 to 145 mm, y unchanged (the page is 50 mm tall, objects end at 35 mm).
        assert_eq!(all.width, (180.0_f64 * s).round() as u32);
        assert_eq!(all.height, mat.height);
        let at_all = |x_mm: f64, y_mm: f64| all.pixel(((x_mm + 35.0) * s) as u32, (y_mm * s) as u32);
        assert_eq!(at_all(130.0, 20.0), [0, 0, 200, 255], "off-mat piece to the right");
        assert_eq!(at_all(-25.0, 20.0), [0, 200, 0, 255], "off-mat piece to the left");
        assert_eq!(at_all(20.0, 20.0), [200, 0, 0, 255], "on-mat piece keeps its place");
    }
}
