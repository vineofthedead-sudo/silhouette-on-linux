//! Parametric shapes drawn by the Rounded Rectangle and Polygon / Star tools.

use kurbo::{BezPath, Point, Rect, Vec2};

/// Cubic handle length that approximates a quarter circle of radius 1.
const KAPPA: f64 = 0.552_284_749_830_793_4;

pub const MIN_POLYGON_SIDES: usize = 3;
pub const MAX_POLYGON_SIDES: usize = 24;
pub const MIN_STAR_INNER_RATIO: f64 = 0.15;
pub const MAX_STAR_INNER_RATIO: f64 = 0.90;

/// A rectangle whose corners are quarter circles of `radius` mm. The radius is limited to half
/// the shorter side, so the widest setting turns a square into a circle; `0` gives sharp corners.
/// The outline runs clockwise on screen from the end of the top-left corner.
pub fn rounded_rect(r: Rect, radius: f64) -> BezPath {
    let r = r.abs();
    let rad = if radius.is_finite() { radius.clamp(0.0, r.width().min(r.height()) / 2.0) } else { 0.0 };
    let mut p = BezPath::new();
    if rad <= 1e-9 {
        p.move_to((r.x0, r.y0));
        p.line_to((r.x1, r.y0));
        p.line_to((r.x1, r.y1));
        p.line_to((r.x0, r.y1));
        p.close_path();
        return p;
    }
    let k = rad * KAPPA;
    let (x0, y0, x1, y1) = (r.x0, r.y0, r.x1, r.y1);
    p.move_to((x0 + rad, y0));
    if x1 - rad > x0 + rad + 1e-9 {
        p.line_to((x1 - rad, y0));
    }
    p.curve_to((x1 - rad + k, y0), (x1, y0 + rad - k), (x1, y0 + rad));
    if y1 - rad > y0 + rad + 1e-9 {
        p.line_to((x1, y1 - rad));
    }
    p.curve_to((x1, y1 - rad + k), (x1 - rad + k, y1), (x1 - rad, y1));
    if x0 + rad < x1 - rad - 1e-9 {
        p.line_to((x0 + rad, y1));
    }
    p.curve_to((x0 + rad - k, y1), (x0, y1 - rad + k), (x0, y1 - rad));
    if y0 + rad < y1 - rad - 1e-9 {
        p.line_to((x0, y0 + rad));
    }
    p.curve_to((x0, y0 + rad - k), (x0 + rad - k, y0), (x0 + rad, y0));
    p.close_path();
    p
}

/// A regular polygon with `sides` corners (clamped to 3..=24) on a circle of `radius` around
/// `center`. The first corner sits at `angle` radians (y down, so `-π/2` points straight up).
pub fn polygon(center: Point, radius: f64, sides: usize, angle: f64) -> BezPath {
    let n = sides.clamp(MIN_POLYGON_SIDES, MAX_POLYGON_SIDES);
    closed((0..n).map(|i| at(center, radius, angle + std::f64::consts::TAU * i as f64 / n as f64)))
}

/// A star with `points` tips (clamped to 3..=24) on a circle of `radius`; the inner corners sit
/// at `inner_ratio` (clamped to 0.15..=0.90) of the radius, halfway between neighboring tips.
pub fn star(center: Point, radius: f64, points: usize, inner_ratio: f64, angle: f64) -> BezPath {
    let n = points.clamp(MIN_POLYGON_SIDES, MAX_POLYGON_SIDES);
    let inner = radius * inner_ratio.clamp(MIN_STAR_INNER_RATIO, MAX_STAR_INNER_RATIO);
    let step = std::f64::consts::PI / n as f64;
    closed((0..2 * n).map(|i| at(center, if i % 2 == 0 { radius } else { inner }, angle + step * i as f64)))
}

fn at(c: Point, r: f64, a: f64) -> Point {
    c + Vec2::new(a.cos(), a.sin()) * r
}

fn closed(pts: impl Iterator<Item = Point>) -> BezPath {
    let mut p = BezPath::new();
    for (i, q) in pts.enumerate() {
        if i == 0 {
            p.move_to(q);
        } else {
            p.line_to(q);
        }
    }
    p.close_path();
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Shape;

    #[test]
    fn rounded_rect_area_matches_the_formula_and_clamps_the_radius() {
        let r = Rect::new(0.0, 0.0, 40.0, 20.0);
        let sharp = rounded_rect(r, 0.0);
        assert!((sharp.area().abs() - 800.0).abs() < 1e-9);
        let round = rounded_rect(r, 5.0);
        // Four quarter circles replace four corner squares.
        let expect = 800.0 - (4.0 - std::f64::consts::PI) * 25.0;
        assert!((round.area().abs() - expect).abs() < 0.05, "{}", round.area());
        assert_eq!(round.bounding_box(), r);
        // Too large a radius becomes half the short side: a stadium shape.
        let stadium = rounded_rect(r, 100.0);
        let expect = 20.0 * 20.0 + std::f64::consts::PI * 100.0;
        assert!((stadium.area().abs() - expect).abs() < 0.1, "{}", stadium.area());
        // A square at full radius is a circle.
        let circle = rounded_rect(Rect::new(0.0, 0.0, 10.0, 10.0), 5.0);
        assert!((circle.area().abs() - std::f64::consts::PI * 25.0).abs() < 0.05);
        // Drawn from any corner, the rectangle is normalized.
        assert_eq!(rounded_rect(Rect::new(40.0, 20.0, 0.0, 0.0), 5.0).bounding_box(), r);
    }

    #[test]
    fn polygons_and_stars_have_the_right_corners_and_area() {
        let c = Point::new(50.0, 50.0);
        let hex = polygon(c, 10.0, 6, -std::f64::consts::FRAC_PI_2);
        let corners = hex.elements().iter().filter(|e| matches!(e, kurbo::PathEl::MoveTo(_) | kurbo::PathEl::LineTo(_))).count();
        assert_eq!(corners, 6);
        let expect = 1.5 * 3f64.sqrt() * 100.0;
        assert!((hex.area().abs() - expect).abs() < 1e-9);
        // The first corner points straight up.
        let b = hex.bounding_box();
        assert!((b.y0 - 40.0).abs() < 1e-9 && (b.y1 - 60.0).abs() < 1e-9);
        assert_eq!(polygon(c, 10.0, 1, 0.0).elements().len(), 3 + 1, "fewer than 3 sides becomes a triangle");
        assert_eq!(polygon(c, 10.0, 99, 0.0).elements().len(), 24 + 1);

        let s = star(c, 10.0, 5, 0.5, -std::f64::consts::FRAC_PI_2);
        assert_eq!(s.elements().len(), 10 + 1);
        // Area of a star: 2n triangles between a tip and its inner neighbor.
        let n = 5.0;
        let expect = n * 10.0 * 5.0 * (std::f64::consts::PI / n).sin();
        assert!((s.area().abs() - expect).abs() < 1e-9, "{}", s.area());
        let thin = star(c, 10.0, 5, 0.01, 0.0).area().abs();
        let clamped = star(c, 10.0, 5, MIN_STAR_INNER_RATIO, 0.0).area().abs();
        assert!((thin - clamped).abs() < 1e-12, "the inner ratio is clamped");
    }
}
