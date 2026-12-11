//! Which part of the design plane an image or SVG export covers.

use ss_doc::Document;
use ss_geom::Rect;

/// Space kept around the outermost object by [`ExportBounds::all_objects`], millimeters.
pub const DEFAULT_CONTENT_MARGIN_MM: f64 = 5.0;

/// Silhouette designs keep one color on the cutting mat and park the others off it in the
/// scratchpad, so an export that stops at the mat edge silently drops those pieces.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ExportBounds {
    /// Exactly the mat / page rectangle.
    #[default]
    MatPage,
    /// The page grown to take in every visible object plus `margin_mm` around them. It is never
    /// smaller than the page, so a design that sits on the mat keeps its mat-sized export.
    AllObjects { margin_mm: f64 },
}

impl ExportBounds {
    pub fn all_objects() -> Self {
        Self::AllObjects { margin_mm: DEFAULT_CONTENT_MARGIN_MM }
    }

    /// The exported rectangle in page millimeters.
    pub fn rect(self, doc: &Document) -> Rect {
        let page = doc.page.rect();
        match self {
            Self::MatPage => page,
            Self::AllObjects { margin_mm } => {
                let margin = if margin_mm.is_finite() { margin_mm.max(0.0) } else { DEFAULT_CONTENT_MARGIN_MM };
                doc.visible_objects()
                    .filter_map(|o| o.bounds())
                    .filter(|b| [b.x0, b.y0, b.x1, b.y1].iter().all(|v| v.is_finite()))
                    .fold(page, |acc, b| acc.union(Rect::new(b.x0 - margin, b.y0 - margin, b.x1 + margin, b.y1 + margin)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_doc::Object;
    use ss_geom::Shape as _;

    fn doc_with(rects: &[Rect]) -> Document {
        let mut doc = Document::default();
        let l = doc.default_layer();
        for r in rects {
            doc.objects.push(Object::path("p", l, r.to_path(0.0)));
        }
        doc
    }

    #[test]
    fn mat_page_is_the_page_whatever_the_objects_do() {
        let doc = doc_with(&[Rect::new(-500.0, 0.0, 10.0, 10.0)]);
        assert_eq!(ExportBounds::MatPage.rect(&doc), doc.page.rect());
    }

    #[test]
    fn all_objects_grows_the_page_to_off_mat_pieces_with_a_margin() {
        let page = Document::default().page.rect();
        let doc = doc_with(&[Rect::new(10.0, 10.0, 50.0, 50.0), Rect::new(page.x1 + 20.0, 5.0, page.x1 + 60.0, 40.0), Rect::new(-30.0, -10.0, -5.0, 20.0)]);
        let r = ExportBounds::all_objects().rect(&doc);
        assert!((r.x1 - (page.x1 + 65.0)).abs() < 1e-9, "{r:?}");
        assert!((r.x0 + 35.0).abs() < 1e-9 && (r.y0 + 15.0).abs() < 1e-9, "{r:?}");
        assert!((r.y1 - page.y1).abs() < 1e-9, "never smaller than the page");
    }

    #[test]
    fn all_objects_ignores_hidden_objects_and_keeps_the_page_for_on_mat_designs() {
        let mut doc = doc_with(&[Rect::new(10.0, 10.0, 50.0, 50.0), Rect::new(-900.0, 0.0, -800.0, 10.0)]);
        doc.objects[1].visible = false;
        assert_eq!(ExportBounds::all_objects().rect(&doc), doc.page.rect());
        assert_eq!(ExportBounds::default(), ExportBounds::MatPage);
    }
}
