//! Rectangle nesting for "Nest Selected on Mat": packs bounding boxes into an area with the
//! MaxRects best-short-side-fit heuristic, optionally turning pieces by 90°.

use kurbo::Rect;

/// Where a piece goes: its (unpadded) box's top-left corner, and whether it is turned 90°.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub x: f64,
    pub y: f64,
    pub rotated: bool,
}

const EPS: f64 = 1e-9;

/// A slot under consideration: the placement plus the padded box it would reserve, ranked by
/// `score` (shorter leftover side, longer leftover side, then top-to-bottom, left-to-right).
struct Candidate {
    score: (f64, f64, f64, f64),
    placement: Placement,
    padded_w: f64,
    padded_h: f64,
}

/// Packs boxes of `sizes` (width, height in mm) into `area`, keeping at least `padding` mm
/// between pieces and around `obstacles` (areas that must stay free, such as registration
/// marks). Pieces may touch the edges of `area`. Returns one entry per size; `None` when a piece
/// did not fit. Larger pieces are placed first.
pub fn nest(sizes: &[(f64, f64)], area: Rect, padding: f64, allow_rotate: bool, obstacles: &[Rect]) -> Vec<Option<Placement>> {
    let pad = if padding.is_finite() { padding.max(0.0) } else { 0.0 };
    let mut out = vec![None; sizes.len()];
    if area.width() <= 0.0 || area.height() <= 0.0 {
        return out;
    }
    // Each piece reserves its box plus `pad` to the right and below, so the bin grows by `pad`
    // too and pieces on the far edges still end inside `area`.
    let bin = Rect::new(area.x0, area.y0, area.x1 + pad, area.y1 + pad);
    let mut free = vec![bin];
    for o in obstacles {
        // Pieces keep their own `pad` on their right and lower sides, so the obstacle only needs
        // it on its right and lower sides as well.
        let used = Rect::new(o.x0, o.y0, o.x1 + pad, o.y1 + pad).intersect(bin);
        if used.width() > EPS && used.height() > EPS {
            split_free(&mut free, used);
        }
    }
    let mut order: Vec<usize> = (0..sizes.len()).filter(|&i| sizes[i].0.is_finite() && sizes[i].1.is_finite()).collect();
    order.sort_by(|&a, &b| {
        let key = |i: usize| (sizes[i].0.max(sizes[i].1), sizes[i].0 * sizes[i].1);
        key(b).partial_cmp(&key(a)).unwrap_or(std::cmp::Ordering::Equal)
    });
    for i in order {
        let (w, h) = (sizes[i].0.max(0.0), sizes[i].1.max(0.0));
        let mut best: Option<Candidate> = None;
        for f in &free {
            for rotated in [false, true] {
                if rotated && (!allow_rotate || (w - h).abs() < EPS) {
                    continue;
                }
                let (pw, ph) = if rotated { (h + pad, w + pad) } else { (w + pad, h + pad) };
                if pw > f.width() + EPS || ph > f.height() + EPS {
                    continue;
                }
                let (lw, lh) = (f.width() - pw, f.height() - ph);
                let score = (lw.min(lh), lw.max(lh), f.y0, f.x0);
                if best.as_ref().is_none_or(|b| score < b.score) {
                    best = Some(Candidate { score, placement: Placement { x: f.x0, y: f.y0, rotated }, padded_w: pw, padded_h: ph });
                }
            }
        }
        if let Some(c) = best {
            let p = c.placement;
            split_free(&mut free, Rect::new(p.x, p.y, p.x + c.padded_w, p.y + c.padded_h));
            out[i] = Some(p);
        }
    }
    out
}

/// Removes `used` from every free rectangle, keeping the maximal leftovers.
fn split_free(free: &mut Vec<Rect>, used: Rect) {
    let mut next = Vec::with_capacity(free.len() + 4);
    for f in free.drain(..) {
        let overlaps = used.x0 < f.x1 - EPS && used.x1 > f.x0 + EPS && used.y0 < f.y1 - EPS && used.y1 > f.y0 + EPS;
        if !overlaps {
            next.push(f);
            continue;
        }
        if used.x0 > f.x0 + EPS {
            next.push(Rect::new(f.x0, f.y0, used.x0, f.y1));
        }
        if used.x1 < f.x1 - EPS {
            next.push(Rect::new(used.x1, f.y0, f.x1, f.y1));
        }
        if used.y0 > f.y0 + EPS {
            next.push(Rect::new(f.x0, f.y0, f.x1, used.y0));
        }
        if used.y1 < f.y1 - EPS {
            next.push(Rect::new(f.x0, used.y1, f.x1, f.y1));
        }
    }
    let contains = |a: &Rect, b: &Rect| a.x0 <= b.x0 + EPS && a.y0 <= b.y0 + EPS && a.x1 >= b.x1 - EPS && a.y1 >= b.y1 - EPS;
    let mut kept: Vec<Rect> = Vec::with_capacity(next.len());
    for (i, r) in next.iter().enumerate() {
        let redundant = next.iter().enumerate().any(|(j, o)| j != i && contains(o, r) && (!contains(r, o) || j < i));
        if !redundant {
            kept.push(*r);
        }
    }
    *free = kept;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed_rects(sizes: &[(f64, f64)], out: &[Option<Placement>]) -> Vec<Rect> {
        sizes
            .iter()
            .zip(out)
            .filter_map(|(&(w, h), p)| {
                let p = (*p)?;
                let (w, h) = if p.rotated { (h, w) } else { (w, h) };
                Some(Rect::new(p.x, p.y, p.x + w, p.y + h))
            })
            .collect()
    }

    /// Every pair of placed pieces is at least `pad` apart on some axis.
    fn assert_valid(rects: &[Rect], area: Rect, pad: f64) {
        for (i, a) in rects.iter().enumerate() {
            assert!(a.x0 >= area.x0 - 1e-9 && a.y0 >= area.y0 - 1e-9 && a.x1 <= area.x1 + 1e-9 && a.y1 <= area.y1 + 1e-9, "{a:?} outside {area:?}");
            for b in &rects[i + 1..] {
                let gap_x = (b.x0 - a.x1).max(a.x0 - b.x1);
                let gap_y = (b.y0 - a.y1).max(a.y0 - b.y1);
                assert!(gap_x >= pad - 1e-9 || gap_y >= pad - 1e-9, "{a:?} and {b:?} closer than {pad}");
            }
        }
    }

    #[test]
    fn squares_fill_the_area_exactly_with_padding() {
        let area = Rect::new(10.0, 10.0, 110.0, 110.0);
        let sizes = [(49.0, 49.0); 4];
        let out = nest(&sizes, area, 2.0, false, &[]);
        assert!(out.iter().all(Option::is_some), "{out:?}");
        assert_valid(&placed_rects(&sizes, &out), area, 2.0);
        // One millimeter more and only one piece per row and column fits.
        let out = nest(&[(50.0, 50.0); 4], area, 2.0, false, &[]);
        assert_eq!(out.iter().filter(|p| p.is_some()).count(), 1);
    }

    #[test]
    fn rotation_is_used_only_when_allowed() {
        let area = Rect::new(0.0, 0.0, 30.0, 100.0);
        assert_eq!(nest(&[(80.0, 20.0)], area, 1.0, false, &[]), vec![None]);
        let out = nest(&[(80.0, 20.0)], area, 1.0, true, &[]);
        assert_eq!(out, vec![Some(Placement { x: 0.0, y: 0.0, rotated: true })]);
    }

    #[test]
    fn obstacles_are_kept_clear() {
        let area = Rect::new(0.0, 0.0, 100.0, 100.0);
        let mark = Rect::new(0.0, 0.0, 20.0, 20.0);
        let sizes = [(30.0, 30.0); 6];
        let out = nest(&sizes, area, 3.0, true, &[mark]);
        let rects = placed_rects(&sizes, &out);
        assert!(rects.len() >= 5, "{rects:?}");
        assert_valid(&rects, area, 3.0);
        for r in &rects {
            let gap = (r.x0 - mark.x1).max(r.y0 - mark.y1);
            assert!(gap >= 3.0 - 1e-9, "{r:?} touches the mark");
        }
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn placements_never_overlap_or_leave_the_area(
                sizes in proptest::collection::vec((1.0f64..60.0, 1.0f64..60.0), 1..40),
                pad in 0.0f64..5.0,
                rotate in any::<bool>(),
            ) {
                let area = Rect::new(5.0, 5.0, 205.0, 155.0);
                let out = nest(&sizes, area, pad, rotate, &[]);
                prop_assert_eq!(out.len(), sizes.len());
                assert_valid(&placed_rects(&sizes, &out), area, pad);
                // A piece that fits the empty area on its own is never refused when it is the only one.
                let single = nest(&sizes[..1], area, pad, rotate, &[]);
                let (w, h) = sizes[0];
                let fits = (w <= 200.0 && h <= 150.0) || (rotate && h <= 200.0 && w <= 150.0);
                prop_assert_eq!(single[0].is_some(), fits);
            }
        }
    }
}
