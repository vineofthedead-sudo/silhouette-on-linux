//! Real Sure Cuts A Lot files. Reads the folder named by `SS_SCUT_DIR` (default: the author's
//! Downloads folder and local SCUT test corpus) and skips itself when no `.scut*` / `.ecal` files
//! are present on disk.

use std::path::{Path, PathBuf};

use ss_doc::{Document, ObjectKind, Rgba};
use ss_formats::scut;

const DEFAULT_DIRS: &[&str] = &[
    "/home/vineofthedead/Downloads",
    "/home/vineofthedead/Documents/Studio to SVG files for testing/Scut files",
];

fn find(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() && depth > 0 {
            find(&p, depth - 1, out);
        } else if p.extension().is_some_and(|x| scut::is_scut_extension(&x.to_string_lossy())) {
            out.push(p);
        }
    }
}

fn corpus() -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(dir) = std::env::var_os("SS_SCUT_DIR") {
        find(&PathBuf::from(dir), 3, &mut files);
    } else {
        for dir in DEFAULT_DIRS {
            find(Path::new(dir), 3, &mut files);
        }
    }
    files.sort();
    files
}

fn doc_bounds(doc: &Document) -> [f64; 4] {
    let mut b: Option<[f64; 4]> = None;
    for o in &doc.objects {
        if let Some(r) = o.bounds() {
            let cur = b.get_or_insert([r.x0, r.y0, r.x1, r.y1]);
            *cur = [cur[0].min(r.x0), cur[1].min(r.y0), cur[2].max(r.x1), cur[3].max(r.y1)];
        }
    }
    b.expect("document should have at least one bounded object")
}

#[test]
fn real_files_import_cleanly_with_decoded_geometry() {
    let files = corpus();
    if files.is_empty() {
        eprintln!("no .scut files found; skipping");
        return;
    }
    for f in &files {
        let data = std::fs::read(f).unwrap();
        let doc = scut::import(&data).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        assert!(!doc.layers.is_empty() && !doc.objects.is_empty(), "{}", f.display());
        assert!(doc.layers.iter().all(|l| !l.name.is_empty()), "{}", f.display());
        let b = doc_bounds(&doc);
        let w = b[2] - b[0];
        let h = b[3] - b[1];
        assert!(w > 1.0 && h > 1.0 && w < 2000.0 && h < 2000.0, "{}: implausible bounds {b:?}", f.display());

        let name = f.file_name().unwrap().to_string_lossy().to_string();
        eprintln!(
            "{name}: {} layers, {} top-level objects, page {:.1}x{:.1} mm, bbox [{:.1},{:.1}]..[{:.1},{:.1}] ({:.1}x{:.1} mm)",
            doc.layers.len(),
            doc.objects.len(),
            doc.page.width_mm,
            doc.page.height_mm,
            b[0],
            b[1],
            b[2],
            b[3],
            w,
            h,
        );

        match name.as_str() {
            "1 Dad Beer.scut2" => {
                assert_eq!((doc.page.width_mm, doc.page.height_mm), (12.0 * 25.4, 6.0 * 25.4));
                assert_eq!(doc.layers.len(), 26, "one folder and 25 shape layers");
                assert_eq!(doc.objects.len(), 1);
                let ObjectKind::Group { children } = &doc.objects[0].kind else { panic!("group expected") };
                assert_eq!(children.len(), 25);
                assert_eq!(children[0].style.fill, Some(Rgba::rgb(0xFA, 0xBF, 0x68)), "#fabf68 in '1 Dad Beer.svg'");
                assert_eq!(doc.layers[0].color, Rgba::rgb(0xDD, 0, 0));
                // 96 units per inch: the group's 96-unit offset is exactly 1 in (25.4 mm), and the
                // decoded design matches sibling '1 Dad Beer.svg' (7.899 x 9.807 in = 200.6 x 249.1 mm).
                assert!((b[0] - 25.4).abs() < 0.5, "left edge should start at 1 in: {b:?}");
                assert!((b[1] - 25.4).abs() < 0.5, "top edge should start at 1 in: {b:?}");
                assert!((w - 200.63).abs() < 0.5, "width should match sibling SVG (200.63 mm), got {w:.2}");
                assert!((h - 249.09).abs() < 0.5, "height should match sibling SVG (249.09 mm), got {h:.2}");
            }
            "Bowling Party.scut2" => {
                assert_eq!((doc.page.width_mm, doc.page.height_mm), (12.0 * 25.4, 6.0 * 25.4));
                let groups = doc.objects.iter().filter(|o| matches!(o.kind, ObjectKind::Group { .. })).count();
                assert!(groups >= 2, "expected grouped shapes in Bowling Party.scut2");
                // Two side-by-side groups starting at (1 in, 1 in) = (25.4, 25.4) mm.
                assert!((b[0] - 25.4).abs() < 0.5 && (b[1] - 25.4).abs() < 0.5, "Bowling Party origin {b:?}");
                assert!(b[2] < 600.0 && b[3] < 300.0, "Bowling Party bounds {b:?}");
            }
            "COW.scut3" => {
                assert_eq!((doc.page.width_mm, doc.page.height_mm), (24.0 * 25.4, 12.0 * 25.4));
                let groups = doc.objects.iter().filter(|o| matches!(o.kind, ObjectKind::Group { .. })).count();
                assert!(groups > 0, "expected groups in COW.scut3");
                // Fits comfortably inside the 24x12 in (609.6 x 304.8 mm) mat width.
                assert!(b[0] >= -5.0 && b[2] <= doc.page.width_mm + 5.0, "COW.scut3 x bounds {b:?}");
                assert!(b[1] >= -25.0 && b[3] <= doc.page.height_mm + 5.0, "COW.scut3 y bounds {b:?}");
            }
            "cow.scut" => {
                assert_eq!((doc.page.width_mm, doc.page.height_mm), (12.0 * 25.4, 12.0 * 25.4));
                assert!(b[0] >= -5.0 && b[2] <= doc.page.width_mm + 5.0, "cow.scut x bounds {b:?}");
            }
            _ => {}
        }
    }
}
