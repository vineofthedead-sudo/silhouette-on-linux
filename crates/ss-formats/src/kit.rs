//! One-click kit package: the SVG of the design plus its preview JPEG and, for a full kit, the
//! dimension sheet, all named after one base name.

use std::path::{Path, PathBuf};

use ss_doc::Document;
use ss_text::FontLibrary;

use crate::bounds::ExportBounds;
use crate::dimension_sheet::{self, SheetError, SheetOptions};
use crate::raster::{self, Backdrop, DEFAULT_DPI, DEFAULT_JPEG_QUALITY, RasterError, RasterOptions, write_atomic};
use crate::svg;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KitKind {
    /// `_Kit.svg`, `_Kit.jpg` and `_Dimensions.jpg`.
    Kit,
    /// `_Paper.svg` and `_Paper.jpg`.
    Paper,
}

impl ExportBounds {
    /// A kit shows every piece, including those parked off the mat; a paper pack is the mat.
    pub fn default_for(kind: KitKind) -> Self {
        match kind {
            KitKind::Kit => Self::all_objects(),
            KitKind::Paper => Self::MatPage,
        }
    }
}

impl KitKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Kit => "Kit",
            Self::Paper => "Paper",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum KitError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Raster(#[from] RasterError),
    #[error(transparent)]
    Sheet(#[from] SheetError),
}

#[derive(Debug, Clone, PartialEq)]
pub struct KitOptions {
    pub name: String,
    pub kind: KitKind,
    pub dpi: f64,
    pub jpeg_quality: u8,
    pub sheet: SheetOptions,
    /// Area covered by the SVG and the preview JPEG.
    pub bounds: ExportBounds,
}

impl KitOptions {
    pub fn new(name: impl Into<String>, kind: KitKind) -> Self {
        Self {
            name: name.into(),
            kind,
            dpi: DEFAULT_DPI,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
            sheet: SheetOptions { group_repeats: true, ..SheetOptions::default() },
            bounds: ExportBounds::default_for(kind),
        }
    }
}

/// A base name that is safe as a file name: path separators and characters that Windows or
/// shells dislike become `_`; a name with no letters or digits becomes `Kit`.
pub fn sanitize_name(name: &str) -> String {
    let s: String = name.trim().chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let s = s.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    if s.chars().any(char::is_alphanumeric) { s } else { "Kit".into() }
}

/// File names written for `name` and `kind`, in write order.
pub fn file_names(name: &str, kind: KitKind) -> Vec<String> {
    let base = sanitize_name(name);
    match kind {
        KitKind::Kit => vec![format!("{base}_Kit.svg"), format!("{base}_Kit.jpg"), format!("{base}_Dimensions.jpg")],
        KitKind::Paper => vec![format!("{base}_Paper.svg"), format!("{base}_Paper.jpg")],
    }
}

/// Writes the package into `out_dir` (created if missing) and returns the files written. Every
/// file is rendered before the first is written, so a failure leaves no partial package behind.
/// A [`KitKind::Kit`] needs `fonts` for the dimension labels.
pub fn export_kit(doc: &Document, out_dir: &Path, opts: &KitOptions, fonts: Option<&FontLibrary>) -> Result<Vec<PathBuf>, KitError> {
    let names = file_names(&opts.name, opts.kind);
    let preview = raster::render_document(doc, &RasterOptions { dpi: opts.dpi, backdrop: Backdrop::White, include_background: true, bounds: opts.bounds, ..RasterOptions::default() })?
        .encode_jpeg(opts.jpeg_quality)?;
    let mut files = vec![(names[0].clone(), svg::export_with(doc, opts.bounds).into_bytes()), (names[1].clone(), preview)];
    if opts.kind == KitKind::Kit {
        let empty;
        let fonts = match fonts {
            Some(f) => f,
            None => {
                empty = FontLibrary::from_data(Vec::<Vec<u8>>::new());
                &empty
            }
        };
        let sheet = dimension_sheet::render_sheet(doc, &opts.sheet, fonts, opts.dpi)?.encode_jpeg(opts.jpeg_quality)?;
        files.push((names[2].clone(), sheet));
    }
    std::fs::create_dir_all(out_dir)?;
    let mut written = Vec::new();
    for (name, bytes) in files {
        let path = out_dir.join(name);
        write_atomic(&path, &bytes)?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_doc::{Object, Rgba, Style};
    use ss_geom::{Rect, Shape as _};

    fn fonts() -> FontLibrary {
        FontLibrary::from_data([epaint_default_fonts::UBUNTU_LIGHT.to_vec()])
    }

    fn doc() -> Document {
        let mut doc = Document::default();
        let l = doc.default_layer();
        for (i, c) in [Rgba::rgb(200, 30, 60), Rgba::rgb(30, 90, 200)].into_iter().enumerate() {
            let mut o = Object::path(format!("Piece {i}"), l, Rect::new(20.0 + i as f64 * 90.0, 20.0, 100.0 + i as f64 * 90.0, 100.0).to_path(0.0));
            o.style = Style::paper(c);
            doc.objects.push(o);
        }
        doc
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ssfmt-kit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn names_are_sanitized_and_follow_the_kit_and_paper_patterns() {
        assert_eq!(sanitize_name("  Spring/Hearts:1 "), "Spring_Hearts_1");
        assert_eq!(sanitize_name("../.."), "Kit");
        assert_eq!(sanitize_name(""), "Kit");
        assert_eq!(file_names("Hearts", KitKind::Kit), ["Hearts_Kit.svg", "Hearts_Kit.jpg", "Hearts_Dimensions.jpg"]);
        assert_eq!(file_names("Hearts", KitKind::Paper), ["Hearts_Paper.svg", "Hearts_Paper.jpg"]);
    }

    #[test]
    fn a_kit_writes_svg_preview_and_dimension_sheet() {
        let dir = temp("kit");
        let mut opts = KitOptions::new("Hearts", KitKind::Kit);
        opts.dpi = 40.0;
        let files = export_kit(&doc(), &dir.join("nested/out"), &opts, Some(&fonts())).unwrap();
        let names: Vec<_> = files.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["Hearts_Kit.svg", "Hearts_Kit.jpg", "Hearts_Dimensions.jpg"]);
        let svg = std::fs::read_to_string(&files[0]).unwrap();
        assert!(svg.starts_with("<?xml") && svg.contains("<path"));
        for jpg in &files[1..] {
            let bytes = std::fs::read(jpg).unwrap();
            assert_eq!(&bytes[..2], b"\xFF\xD8", "{}", jpg.display());
            assert!(image::load_from_memory(&bytes).is_ok());
        }
        assert!(std::fs::read_dir(dir.join("nested/out")).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains("tmp-save")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paper_mode_writes_only_svg_and_preview_and_needs_no_fonts() {
        let dir = temp("paper");
        let mut opts = KitOptions::new("Hearts", KitKind::Paper);
        opts.dpi = 40.0;
        let files = export_kit(&doc(), &dir, &opts, None).unwrap();
        let names: Vec<_> = files.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["Hearts_Paper.svg", "Hearts_Paper.jpg"]);
        assert!(files.iter().all(|p| std::fs::metadata(p).unwrap().len() > 100));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failing_kit_leaves_no_partial_package() {
        let dir = temp("fail");
        let mut opts = KitOptions::new("Hearts", KitKind::Kit);
        opts.dpi = 40.0;
        // No fonts: the dimension labels cannot be drawn, so nothing at all is written.
        assert!(export_kit(&doc(), &dir, &opts, None).is_err());
        assert!(!dir.exists());
        opts.dpi = 0.0;
        assert!(matches!(export_kit(&doc(), &dir, &opts, Some(&fonts())), Err(KitError::Raster(RasterError::InvalidDpi))));
        assert!(!dir.exists());
    }
    #[test]
    fn kit_exports_every_off_mat_piece_while_paper_keeps_the_mat() {
        assert_eq!(KitOptions::new("A", KitKind::Kit).bounds, ExportBounds::all_objects());
        assert_eq!(KitOptions::new("A", KitKind::Paper).bounds, ExportBounds::MatPage);

        let mut doc = doc();
        let l = doc.default_layer();
        let page = doc.page.rect();
        // A blue piece parked right of the 12x12 mat, like the other colors in a real kit.
        let mut off = Object::path("Parked", l, Rect::new(page.x1 + 30.0, 40.0, page.x1 + 90.0, 100.0).to_path(0.0));
        off.style = Style::paper(Rgba::rgb(0, 0, 255));
        doc.objects.push(off);

        let dir = temp("bounds");
        let mut kit = KitOptions::new("Fox", KitKind::Kit);
        kit.dpi = 40.0;
        let files = export_kit(&doc, &dir.join("kit"), &kit, Some(&fonts())).unwrap();
        let svg = std::fs::read_to_string(&files[0]).unwrap();
        let view_w = page.x1 + 95.0;
        assert!(svg.contains(&format!(r#"viewBox="0 0 {} "#, crate::svg::fmt_num(view_w))), "{}", &svg[..300]);
        let jpg = image::load_from_memory(&std::fs::read(&files[1]).unwrap()).unwrap().to_rgb8();
        assert_eq!(jpg.width(), (view_w * 40.0 / 25.4).round() as u32, "the preview is as wide as the expanded view");
        let s = 40.0 / 25.4;
        let p = jpg.get_pixel(((page.x1 + 60.0) * s) as u32, (70.0 * s) as u32);
        assert!(p[2] > 200 && p[0] < 60, "the parked piece is in the picture: {p:?}");

        let mut paper = KitOptions::new("Fox", KitKind::Paper);
        paper.dpi = 40.0;
        let files = export_kit(&doc, &dir.join("paper"), &paper, None).unwrap();
        let svg = std::fs::read_to_string(&files[0]).unwrap();
        assert!(svg.contains(&format!(r#"viewBox="0 0 {} {}""#, crate::svg::fmt_num(page.x1), crate::svg::fmt_num(page.y1))));
        let jpg = image::load_from_memory(&std::fs::read(&files[1]).unwrap()).unwrap().to_rgb8();
        assert_eq!(jpg.width(), (page.x1 * s).round() as u32);

        // The user can still pick the mat for a kit.
        kit.bounds = ExportBounds::MatPage;
        let files = export_kit(&doc, &dir.join("mat"), &kit, Some(&fonts())).unwrap();
        assert!(std::fs::read_to_string(&files[0]).unwrap().contains(&format!(r#"viewBox="0 0 {} {}""#, crate::svg::fmt_num(page.x1), crate::svg::fmt_num(page.y1))));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
