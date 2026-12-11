//! SVG import (through `usvg`, which resolves styles, `use`, transforms and shapes) and export.

use std::fmt::Write as _;

use ss_doc::{Document, Object, ObjectKind, Page, Rgba};

use crate::bounds::ExportBounds;
use ss_geom::{Affine, BezPath, FillRule, PathEl, Point};

/// Group name for objects whose layer no longer exists in the document.
const ORPHAN_LAYER: &str = "Unassigned Layer";

/// `id` of the background `<image>` written by [`export`].
const BACKGROUND_ID: &str = "ss-background";

/// usvg works in CSS pixels (96 per inch).
const MM_PER_PX: f64 = 25.4 / 96.0;

#[derive(Debug, thiserror::Error)]
pub enum SvgError {
    #[error("invalid SVG: {0}")]
    Parse(#[from] usvg::Error),
}

#[derive(Debug, Clone, Default)]
pub struct SvgImportOptions {
    /// Load system fonts so `<text>` is converted to outlines.
    pub load_system_fonts: bool,
}

/// Imports an SVG into a document. The page size follows the SVG's physical size.
pub fn import(data: &[u8], opts: &SvgImportOptions) -> Result<Document, SvgError> {
    let mut o = usvg::Options::default();
    if opts.load_system_fonts {
        o.fontdb_mut().load_system_fonts();
    }
    let tree = usvg::Tree::from_data(data, &o)?;
    let mut doc = Document::default();
    let size = tree.size();
    doc.page = Page {
        width_mm: f64::from(size.width()) * MM_PER_PX,
        height_mm: f64::from(size.height()) * MM_PER_PX,
        media: "custom".into(),
        ..Page::default()
    };
    let layer = doc.default_layer();
    collect(tree.root(), layer, &mut doc.objects);
    if let Some(i) = doc.objects.iter().position(|o| o.name == BACKGROUND_ID && matches!(o.kind, ss_doc::ObjectKind::Image(_))) {
        let m = doc.objects[i].transform;
        let c = m.as_coeffs();
        if c[1].abs() < 1e-9 && c[2].abs() < 1e-9 && c[0] > 0.0 && c[3] > 0.0 {
            let ss_doc::ObjectKind::Image(mut img) = doc.objects.remove(i).kind else { unreachable!() };
            let r = m.transform_rect_bbox(img.placement());
            img.rect = [r.x0, r.y0, r.x1, r.y1];
            doc.background = Some(img);
        }
    }
    Ok(doc)
}

fn rgba(p: &usvg::Paint, opacity: f32) -> Option<Rgba> {
    match p {
        usvg::Paint::Color(c) => Some(Rgba { r: c.red, g: c.green, b: c.blue, a: (opacity.clamp(0.0, 1.0) * 255.0) as u8 }),
        _ => None,
    }
}

fn collect(g: &usvg::Group, layer: ss_doc::LayerId, out: &mut Vec<Object>) {
    for node in g.children() {
        match node {
            // Printed marks written by `export`; they must not come back as cut paths.
            usvg::Node::Group(c) if c.id() == "registration-marks" => {}
            usvg::Node::Group(c) => collect(c, layer, out),
            usvg::Node::Text(t) => collect(t.flattened(), layer, out),
            usvg::Node::Path(p) => {
                if !p.is_visible() {
                    continue;
                }
                let path = convert_path(p.data(), p.abs_transform());
                if path.elements().is_empty() {
                    continue;
                }
                let name = if p.id().is_empty() { "Path".to_string() } else { p.id().to_string() };
                let mut obj = Object::path(name, layer, path);
                if let Some(f) = p.fill() {
                    obj.style.fill = rgba(f.paint(), f.opacity().get());
                    if let ss_doc::ObjectKind::Path { fill_rule, .. } = &mut obj.kind {
                        *fill_rule = match f.rule() {
                            usvg::FillRule::EvenOdd => FillRule::EvenOdd,
                            usvg::FillRule::NonZero => FillRule::NonZero,
                        };
                    }
                }
                match p.stroke() {
                    Some(s) => {
                        if let Some(c) = rgba(s.paint(), s.opacity().get()) {
                            obj.style.stroke = c;
                        }
                        let t = p.abs_transform();
                        let scale = f64::from((t.sx * t.sy - t.kx * t.ky).abs()).sqrt();
                        obj.style.stroke_width_mm = f64::from(s.width().get()) * scale * MM_PER_PX;
                    }
                    None => {
                        if let Some(f) = obj.style.fill {
                            obj.style.stroke = f;
                        }
                    }
                }
                out.push(obj);
            }
            usvg::Node::Image(i) => {
                let usvg::ImageKind::PNG(bytes) = i.kind() else { continue };
                if !i.is_visible() {
                    continue;
                }
                let size = i.size();
                let rect = ss_geom::Rect::new(0.0, 0.0, f64::from(size.width()), f64::from(size.height()));
                let Some(img) = ss_doc::ImageData::from_png(bytes.to_vec(), rect) else { continue };
                // usvg moves an image's id onto the group it wraps the image in.
                let id = if i.id().is_empty() { g.id() } else { i.id() };
                let name = if id.is_empty() { "Image".to_string() } else { id.to_string() };
                let mut obj = Object::image(name, layer, img);
                obj.transform = Affine::scale(MM_PER_PX) * to_affine(i.abs_transform());
                out.push(obj);
            }
        }
    }
}

fn to_affine(t: usvg::Transform) -> Affine {
    Affine::new([t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(f64::from))
}

fn convert_path(data: &usvg::tiny_skia_path::Path, t: usvg::Transform) -> BezPath {
    let s = Affine::scale(MM_PER_PX) * to_affine(t);
    let pt = |p: usvg::tiny_skia_path::Point| s * Point::new(f64::from(p.x), f64::from(p.y));
    let mut out = BezPath::new();
    for seg in data.segments() {
        use usvg::tiny_skia_path::PathSegment as S;
        match seg {
            S::MoveTo(p) => out.move_to(pt(p)),
            S::LineTo(p) => out.line_to(pt(p)),
            S::QuadTo(a, b) => out.quad_to(pt(a), pt(b)),
            S::CubicTo(a, b, c) => out.curve_to(pt(a), pt(b), pt(c)),
            S::Close => out.close_path(),
        }
    }
    out
}

/// Formats a number with at most 3 decimals and no trailing zeros (0.001 mm resolution).
pub fn fmt_num(v: f64) -> String {
    let r = (v * 1000.0).round() / 1000.0;
    let r = if r == 0.0 { 0.0 } else { r };
    let mut s = format!("{r:.3}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

/// SVG path data in millimeters.
pub fn path_data(p: &BezPath) -> String {
    let mut d = String::new();
    let f = |q: Point| format!("{} {}", fmt_num(q.x), fmt_num(q.y));
    for el in p.elements() {
        if !d.is_empty() {
            d.push(' ');
        }
        match *el {
            PathEl::MoveTo(a) => d += &format!("M{}", f(a)),
            PathEl::LineTo(a) => d += &format!("L{}", f(a)),
            PathEl::QuadTo(a, b) => d += &format!("Q{} {}", f(a), f(b)),
            PathEl::CurveTo(a, b, c) => d += &format!("C{} {} {}", f(a), f(b), f(c)),
            PathEl::ClosePath => d.push('Z'),
        }
    }
    d
}

/// Every visible path or text outline under `o`, in page millimeters, with the object that owns
/// its fill and stroke (a group's children keep their own paper colors).
fn styled_paths<'a>(o: &'a Object, parent: Affine, out: &mut Vec<(&'a Object, BezPath)>) {
    let m = parent * o.transform;
    match &o.kind {
        ObjectKind::Group { children } => children.iter().filter(|c| c.visible).for_each(|c| styled_paths(c, m, out)),
        ObjectKind::Image(_) => {}
        ObjectKind::Path { path, .. } | ObjectKind::Text { outlines: path, .. } => {
            if !path.elements().is_empty() {
                out.push((o, ss_geom::ops::transformed(path, m)));
            }
        }
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn image_element(img: &ss_doc::ImageData, m: Affine, attr: &str) -> String {
    let r = img.placement();
    let c = m.as_coeffs().map(fmt_num_precise);
    format!(
        r#"<image {} x="{}" y="{}" width="{}" height="{}" preserveAspectRatio="none" transform="matrix({})" href="data:{};base64,{}"/>"#,
        attr,
        fmt_num(r.x0),
        fmt_num(r.y0),
        fmt_num(r.width()),
        fmt_num(r.height()),
        c.join(" "),
        img.mime(),
        ss_doc::b64::encode(&img.encoded)
    )
}

/// Transform coefficients need more precision than coordinates: a 2000 px image scaled into
/// 100 mm has a scale of 0.05.
fn fmt_num_precise(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// Writes `<defs>` with one `<image>` per distinct pattern raster and one `<pattern>` per
/// pattern-filled object; returns the pattern id of each such object.
fn pattern_defs(doc: &Document, s: &mut String) -> std::collections::HashMap<ss_doc::ObjectId, String> {
    let mut ids = std::collections::HashMap::new();
    let objs: Vec<&Object> = doc.visible_objects().filter(|o| o.style.fill_pattern.is_some()).collect();
    if objs.is_empty() {
        return ids;
    }
    let mut images: Vec<&str> = Vec::new();
    s.push_str("<defs>\n");
    for (n, o) in objs.into_iter().enumerate() {
        let Some(p) = o.style.fill_pattern.as_deref() else {
            continue;
        };
        let k = match images.iter().position(|id| *id == p.id) {
            Some(k) => k,
            None => {
                let mime = if p.encoded.starts_with(&[0xff, 0xd8]) { "image/jpeg" } else { "image/png" };
                let _ = writeln!(
                    s,
                    r#"<image id="ss-pattern-image-{}" width="{}" height="{}" preserveAspectRatio="none" href="data:{mime};base64,{}"/>"#,
                    images.len(),
                    p.width_px,
                    p.height_px,
                    ss_doc::b64::encode(&p.encoded)
                );
                images.push(&p.id);
                images.len() - 1
            }
        };
        let (w, h) = (f64::from(p.width_px.max(1)), f64::from(p.height_px.max(1)));
        let m = o.transform
            * match p.transform {
                Some(t) => Affine::new(t),
                None => Affine::scale_non_uniform(p.tile_width_mm / w, p.tile_height_mm / h),
            };
        let id = format!("ss-pattern-{n}");
        // Pattern matrices map thousands of pixels onto millimeters; keep enough digits.
        let c = m.as_coeffs().map(|v| format!("{v:.9}").trim_end_matches('0').trim_end_matches('.').to_string());
        let _ = writeln!(
            s,
            r##"<pattern id="{id}" patternUnits="userSpaceOnUse" width="{w}" height="{h}" patternTransform="matrix({})"><use href="#ss-pattern-image-{k}"/></pattern>"##,
            c.join(" ")
        );
        ids.insert(o.id, id);
    }
    s.push_str("</defs>\n");
    ids
}

fn gradient_defs(doc: &Document, s: &mut String) -> std::collections::HashMap<ss_doc::ObjectId, String> {
    let mut ids = std::collections::HashMap::new();
    let objs: Vec<&Object> = doc.visible_objects().filter(|o| o.style.fill_gradient.is_some() && o.style.fill_pattern.is_none()).collect();
    if objs.is_empty() {
        return ids;
    }
    s.push_str("<defs>\n");
    for (n, o) in objs.into_iter().enumerate() {
        let Some(g) = &o.style.fill_gradient else { continue };
        let id = format!("ss-grad-{n}");
        if g.radial {
            let _ = writeln!(s, r#"<radialGradient id="{id}" cx="50%" cy="50%" r="50%">"#);
        } else {
            let rad = g.angle_deg.to_radians();
            let (dx, dy) = (rad.cos(), rad.sin());
            let (x1, y1, x2, y2) = (50.0 - 50.0 * dx, 50.0 - 50.0 * dy, 50.0 + 50.0 * dx, 50.0 + 50.0 * dy);
            let _ = writeln!(s, r#"<linearGradient id="{id}" x1="{x1:.1}%" y1="{y1:.1}%" x2="{x2:.1}%" y2="{y2:.1}%">"#);
        }
        for &(pos, color) in &g.stops {
            let opacity = f64::from(color.a) / 255.0;
            let _ = writeln!(s, r#"  <stop offset="{:.2}%" stop-color="{}" stop-opacity="{opacity:.3}"/>"#, pos * 100.0, color.to_hex());
        }
        s.push_str(if g.radial { "</radialGradient>\n" } else { "</linearGradient>\n" });
        ids.insert(o.id, id);
    }
    s.push_str("</defs>\n");
    ids
}

/// Exports visible objects as an SVG sized to the page, in millimeters. Images (and the
/// background) are embedded as `<image>`; registration marks, when enabled, are drawn as filled
/// black shapes so the sheet can be printed elsewhere.
pub fn export(doc: &Document) -> String {
    export_with(doc, ExportBounds::MatPage)
}

/// Like [`export`], but `bounds` picks the `viewBox`: [`ExportBounds::AllObjects`] widens it so
/// pieces parked off the mat are not clipped. Coordinates stay in page millimeters, so the
/// `viewBox` origin can be negative.
pub fn export_with(doc: &Document, bounds: ExportBounds) -> String {
    let view = bounds.rect(doc);
    let (w, h) = (view.width(), view.height());
    let mut s = String::new();
    let _ = writeln!(s, r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    let _ = writeln!(
        s,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}mm" height="{}mm" viewBox="{} {} {} {}">"#,
        fmt_num(w),
        fmt_num(h),
        fmt_num(view.x0),
        fmt_num(view.y0),
        fmt_num(w),
        fmt_num(h)
    );
    if let Some(bg) = &doc.background {
        let _ = writeln!(s, "{}", image_element(bg, Affine::IDENTITY, &format!(r#"id="{BACKGROUND_ID}""#)));
    }
    let patterns = pattern_defs(doc, &mut s);
    let gradients = gradient_defs(doc, &mut s);
    // One `<g id="layer name">` per run of same-layer objects, in stacking order, so the paper
    // layers keep their z-order. Objects whose layer is missing from the document still export.
    let mut runs: Vec<(String, Vec<&Object>)> = Vec::new();
    for o in doc.visible_objects() {
        let name = doc.layer(o.layer).map_or_else(|| ORPHAN_LAYER.to_string(), |l| l.name.clone());
        match runs.last_mut() {
            Some((n, objs)) if *n == name => objs.push(o),
            _ => runs.push((name, vec![o])),
        }
    }
    for (name, objs) in runs {
        let _ = writeln!(s, r#"<g id="{}">"#, esc(&name));
        for o in objs {
            for (img, m) in o.page_images() {
                let _ = writeln!(s, "{}", image_element(img, m, &format!(r#"data-name="{}""#, esc(&o.name))));
            }
            let mut shapes = Vec::new();
            styled_paths(o, Affine::IDENTITY, &mut shapes);
            for (leaf, p) in shapes {
                let fill = match patterns.get(&leaf.id).or_else(|| gradients.get(&leaf.id)) {
                    Some(id) => format!("url(#{id})"),
                    None => leaf.style.fill.map_or("none".to_string(), Rgba::to_hex),
                };
                let rule = if leaf.fill_rule() == FillRule::EvenOdd { r#" fill-rule="evenodd""# } else { "" };
                let stroke = if leaf.style.stroke.a == 0 { "none".to_string() } else { leaf.style.stroke.to_hex() };
                let dash = if leaf.style.dash_mm.is_empty() {
                    String::new()
                } else {
                    let vals: Vec<String> = leaf.style.dash_mm.iter().map(|d| fmt_num(*d)).collect();
                    format!(r#" stroke-dasharray="{}""#, vals.join(" "))
                };
                let _ = writeln!(
                    s,
                    r#"<path data-name="{}" d="{}" fill="{}"{} stroke="{}" stroke-width="{}"{dash}/>"#,
                    esc(&leaf.name),
                    path_data(&p),
                    fill,
                    rule,
                    stroke,
                    fmt_num(leaf.style.stroke_width_mm)
                );
            }
        }
        let _ = writeln!(s, "</g>");
    }
    if let Some(reg) = &doc.page.registration {
        let _ = writeln!(s, r##"<g id="registration-marks" fill="#000000" stroke="none">"##);
        for p in reg.outlines(&doc.page) {
            let _ = writeln!(s, r#"<path d="{}"/>"#, path_data(&p));
        }
        let _ = writeln!(s, "</g>");
    }
    s.push_str("</svg>\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_geom::Shape;

    #[test]
    fn import_units_transforms_and_styles() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="50mm" viewBox="0 0 100 50">
            <g transform="translate(10 5)">
              <rect id="r" x="0" y="0" width="20" height="10" fill="#ff0000" stroke="#0000ff" stroke-width="0.5"/>
            </g>
            <circle cx="70" cy="25" r="10" fill="none" stroke="black"/>
            <path d="M0 0 L10 0 L10 10 Z M2 2 L8 2 L8 8 Z" fill-rule="evenodd"/>
        </svg>"##;
        let doc = import(svg, &SvgImportOptions::default()).unwrap();
        assert!((doc.page.width_mm - 100.0).abs() < 1e-6 && (doc.page.height_mm - 50.0).abs() < 1e-6);
        assert_eq!(doc.objects.len(), 3);
        let r = doc.objects[0].bounds().unwrap();
        assert!((r.x0 - 10.0).abs() < 1e-4 && (r.y0 - 5.0).abs() < 1e-4 && (r.width() - 20.0).abs() < 1e-4);
        assert_eq!(doc.objects[0].name, "r");
        assert_eq!(doc.objects[0].style.fill, Some(Rgba::rgb(255, 0, 0)));
        assert_eq!(doc.objects[0].style.stroke, Rgba::rgb(0, 0, 255));
        assert!((doc.objects[0].style.stroke_width_mm - 0.5).abs() < 1e-4);
        let c = doc.objects[1].bounds().unwrap();
        assert!((c.width() - 20.0).abs() < 1e-3);
        assert_eq!(doc.objects[2].fill_rule(), FillRule::EvenOdd);
    }

    #[test]
    fn export_then_import_roundtrip() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        doc.objects.push(Object::path("Circle", l, ss_geom::kurbo::Circle::new((50.0, 60.0), 12.5).to_path(0.001)));
        let svg = export(&doc);
        assert!(svg.contains(r#"width="304.8mm""#));
        let back = import(svg.as_bytes(), &SvgImportOptions::default()).unwrap();
        assert_eq!(back.objects.len(), 1);
        let (a, b) = (doc.objects[0].bounds().unwrap(), back.objects[0].bounds().unwrap());
        assert!((a.x0 - b.x0).abs() < 0.002 && (a.y1 - b.y1).abs() < 0.002);
    }

    fn tiny_png() -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 2, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.write_header().unwrap().write_image_data(&[255, 0, 0, 255, 0, 0, 255, 255]).unwrap();
        out
    }

    #[test]
    fn images_background_and_marks_roundtrip() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        let img = ss_doc::ImageData::from_png(tiny_png(), ss_geom::Rect::new(0.0, 0.0, 40.0, 20.0)).unwrap();
        let mut o = Object::image("Print Artwork", l, img.clone());
        o.transform = Affine::translate((30.0, 50.0));
        doc.objects.push(o);
        doc.objects.push(Object::path("Square", l, ss_geom::Rect::new(10.0, 10.0, 20.0, 20.0).to_path(0.0)));
        let mut bg = img;
        bg.rect = [0.0, 0.0, doc.page.width_mm, doc.page.height_mm];
        doc.background = Some(bg);
        doc.page.registration = Some(ss_doc::RegMarks::default());
        let svg = export(&doc);
        // The image is embedded, never written as a rectangle path.
        assert_eq!(svg.matches("<image").count(), 2);
        assert_eq!(svg.matches("data-name=\"Print Artwork\" d=").count(), 0);
        let back = import(svg.as_bytes(), &SvgImportOptions::default()).unwrap();
        // Marks are skipped, the background is restored, the image keeps its placement.
        assert_eq!(back.objects.len(), 2, "{:?}", back.objects.iter().map(|o| &o.name).collect::<Vec<_>>());
        let bg = back.background.as_ref().expect("background");
        assert!((bg.rect[2] - doc.page.width_mm).abs() < 1e-3);
        let im = back.objects.iter().find(|o| matches!(o.kind, ss_doc::ObjectKind::Image(_))).unwrap();
        let b = im.bounds().unwrap();
        assert!((b.x0 - 30.0).abs() < 1e-3 && (b.y0 - 50.0).abs() < 1e-3 && (b.width() - 40.0).abs() < 1e-3, "{b:?}");
        assert!(im.cut_paths().is_empty());
    }

    #[test]
    fn every_layer_exports_as_its_own_group_with_explicit_paints() {
        use ss_doc::{Layer, Style};

        let mut doc = Document::default();
        let base = doc.default_layer();
        let red = Layer { color: Rgba::rgb(200, 30, 30), ..Layer::new("Layer — Red & <Rose>") };
        let red_id = red.id;
        doc.layers.push(red);
        let mut ring = ss_geom::Rect::new(0.0, 0.0, 30.0, 30.0).to_path(0.0);
        ring.extend(ss_geom::Rect::new(10.0, 10.0, 20.0, 20.0).to_path(0.0));
        let mut petal = Object::path("Petal", red_id, ring);
        petal.style = Style::paper(Rgba::rgb(200, 30, 30));
        let mut backing = Object::path("Backing", base, ss_geom::Rect::new(-5.0, -5.0, 35.0, 35.0).to_path(0.0));
        backing.style = Style::paper(Rgba::rgb(56, 56, 66));
        // Lower in the stack than the red layer, though that layer was created first.
        doc.objects.push(backing);
        doc.objects.push(petal);
        // Off the mat entirely, and on a layer the document no longer has.
        let mut stray = Object::path("Stray", Layer::new("gone").id, ss_geom::Rect::new(900.0, 900.0, 910.0, 910.0).to_path(0.0));
        stray.style = Style::paper(Rgba::rgb(0, 128, 0));
        doc.objects.push(stray);
        let svg = export(&doc);

        let layer_ids: Vec<&str> = svg.lines().filter_map(|l| l.strip_prefix("<g id=\"")).filter_map(|l| l.split('"').next()).collect();
        assert_eq!(layer_ids, ["Layer 1", "Layer — Red &amp; &lt;Rose&gt;", "Unassigned Layer"], "{svg}");
        assert_eq!(svg.matches("<path ").count(), 3);
        assert!(svg.contains(r##"data-name="Petal""##) && svg.contains(r##"fill="#c81e1e" fill-rule="evenodd" stroke="##));
        assert!(svg.contains(r##"data-name="Stray""##) && svg.contains(r##"fill="#008000""##));
        assert!(svg.contains(r##"data-name="Backing""##) && svg.contains(r##"fill="#383842""##));

        let back = import(svg.as_bytes(), &SvgImportOptions::default()).unwrap();
        assert_eq!(back.objects.len(), 3);
        let petal = back.objects.iter().find(|o| o.style.fill == Some(Rgba::rgb(200, 30, 30))).unwrap();
        assert_eq!(petal.style.fill, Some(Rgba::rgb(200, 30, 30)));
        assert_eq!(ss_geom::ops::subpaths(&petal.page_paths()[0]).len(), 2, "the hole survives");
    }

    #[test]
    fn grouped_pieces_keep_their_own_paper_colors() {
        use ss_doc::Style;

        let mut doc = Document::default();
        let l = doc.default_layer();
        let mut a = Object::path("A", l, ss_geom::Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.0));
        a.style = Style::paper(Rgba::rgb(255, 0, 0));
        let mut b = Object::path("B", l, ss_geom::Rect::new(20.0, 0.0, 30.0, 10.0).to_path(0.0));
        b.style = Style::paper(Rgba::rgb(0, 0, 255));
        let mut g = Object::path("Group", l, ss_geom::BezPath::new());
        g.kind = ss_doc::ObjectKind::Group { children: vec![a, b] };
        doc.objects.push(g);
        let svg = export(&doc);
        assert!(svg.contains(r##"data-name="A" d="M0 0 L10 0 L10 10 L0 10 Z" fill="#ff0000""##), "{svg}");
        assert!(svg.contains(r##"data-name="B""##) && svg.contains(r##"fill="#0000ff""##));
    }

    #[test]
    fn all_objects_bounds_widen_the_view_box_to_off_mat_pieces() {
        let mut doc = Document::default();
        let l = doc.default_layer();
        let page_w = doc.page.width_mm;
        doc.objects.push(Object::path("Off mat", l, ss_geom::Rect::new(page_w + 10.0, 20.0, page_w + 50.0, 60.0).to_path(0.0)));
        doc.objects.push(Object::path("Left", l, ss_geom::Rect::new(-20.0, 20.0, -10.0, 30.0).to_path(0.0)));

        let mat = export(&doc);
        assert!(mat.contains(&format!(r#"viewBox="0 0 {} {}""#, fmt_num(page_w), fmt_num(doc.page.height_mm))), "{mat}");

        let all = export_with(&doc, ExportBounds::all_objects());
        let expect = format!(r#"viewBox="-25 0 {} {}""#, fmt_num(page_w + 55.0 + 25.0), fmt_num(doc.page.height_mm));
        assert!(all.contains(&expect), "{all}");
        assert!(all.contains(&format!(r#"width="{}mm""#, fmt_num(page_w + 80.0))), "the physical size follows the view box");
        assert!(all.contains("Off mat"), "the off-mat piece is still exported");
    }

    #[test]
    fn number_format() {
        assert_eq!(fmt_num(1.0), "1");
        assert_eq!(fmt_num(-0.0004), "0");
        assert_eq!(fmt_num(618.5136), "618.514");
        assert_eq!(fmt_num(-33.55), "-33.55");
    }
}
