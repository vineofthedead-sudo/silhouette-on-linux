//! Real Sure Cuts A Lot files. Reads the folder named by `SS_SCUT_DIR` (default: the author's
//! Downloads folder) and skips itself when it holds no `.scut*` / `.ecal` files.

use std::path::{Path, PathBuf};

use ss_doc::{ObjectKind, Rgba};
use ss_formats::scut::{self, ImportOptions, ScutError};

const DEFAULT_DIR: &str = "/home/vineofthedead/Downloads";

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
    let dir = std::env::var_os("SS_SCUT_DIR").map_or_else(|| PathBuf::from(DEFAULT_DIR), PathBuf::from);
    let mut files = Vec::new();
    find(&dir, 3, &mut files);
    files.sort();
    files
}

#[test]
fn real_files_keep_their_structure() {
    let files = corpus();
    if files.is_empty() {
        eprintln!("no .scut files found; skipping");
        return;
    }
    let unchecked = ImportOptions { reject_scrambled: false };
    for f in &files {
        let data = std::fs::read(f).unwrap();
        let doc = scut::import_with(&data, &unchecked).unwrap_or_else(|e| panic!("{}: {e}", f.display()));
        assert!(!doc.layers.is_empty() && !doc.objects.is_empty(), "{}", f.display());
        // Layers, group structure and paints are read even when the geometry is withheld.
        assert!(doc.layers.iter().all(|l| !l.name.is_empty()), "{}", f.display());
        let groups = doc.objects.iter().filter(|o| matches!(o.kind, ObjectKind::Group { .. })).count();
        assert!(groups > 0, "{}: members should live in their groups", f.display());
        let stem = f.file_stem().unwrap().to_string_lossy().to_string();
        eprintln!("{}: {} layers, {} top-level objects, page {:.1} x {:.1} mm", stem, doc.layers.len(), doc.objects.len(), doc.page.width_mm, doc.page.height_mm);

        // The sibling SVG export, when present, gives the fill of the first shape in 0xBBGGRR form.
        if stem == "1 Dad Beer" {
            assert_eq!((doc.page.width_mm, doc.page.height_mm), (12.0 * 25.4, 6.0 * 25.4));
            assert_eq!(doc.layers.len(), 26, "one folder and 25 shape layers");
            assert_eq!(doc.objects.len(), 1);
            let ObjectKind::Group { children } = &doc.objects[0].kind else { panic!("group expected") };
            assert_eq!(children.len(), 25);
            assert_eq!(children[0].style.fill, Some(Rgba::rgb(0xFA, 0xBF, 0x68)), "#fabf68 in '1 Dad Beer.svg'");
            assert_eq!(doc.layers[0].color, Rgba::rgb(0xDD, 0, 0));
            // 96 units per inch: the group's 96-unit offset is exactly 1 in.
            assert!((doc.objects[0].transform.translation().x - 25.4).abs() < 1e-9);
        }
    }
}

#[test]
fn scrambled_real_files_are_refused_not_distorted() {
    for f in corpus() {
        let data = std::fs::read(&f).unwrap();
        // Both real files in the corpus carry points that contradict their own declared bounds.
        let known = matches!(f.file_stem().and_then(|s| s.to_str()), Some("1 Dad Beer" | "Bowling Party"));
        match scut::import(&data) {
            Err(ScutError::Scrambled) => {}
            Ok(_) if known => panic!("{}: scrambled geometry must be refused", f.display()),
            Ok(doc) => eprintln!("{}: imported {} objects", f.display(), doc.objects.len()),
            Err(e) => panic!("{}: {e}", f.display()),
        }
    }
}
