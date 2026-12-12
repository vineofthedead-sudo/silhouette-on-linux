//! Positions along a path by arc length, used to set text along a curve.

use kurbo::{BezPath, Point, Vec2};

use crate::flatten::flatten;

/// The first subpath of a curve as a fine polyline with cumulative lengths.
#[derive(Debug, Clone)]
pub struct PathSampler {
    pts: Vec<Point>,
    cum: Vec<f64>,
}

impl PathSampler {
    /// Samples the first subpath of `path` (closed subpaths include their closing segment).
    /// Returns `None` for a path with no length.
    pub fn new(path: &BezPath, tolerance: f64) -> Option<Self> {
        let line = flatten(path, tolerance.max(1e-4)).into_iter().find(|l| l.points.len() >= 2)?;
        let mut pts = line.points;
        if line.closed && pts.first() != pts.last() {
            pts.push(pts[0]);
        }
        pts.dedup_by(|a, b| a.distance(*b) < 1e-12);
        Self::from_points(pts)
    }

    fn from_points(pts: Vec<Point>) -> Option<Self> {
        let mut cum = Vec::with_capacity(pts.len());
        let mut total = 0.0;
        for (i, p) in pts.iter().enumerate() {
            if i > 0 {
                total += p.distance(pts[i - 1]);
            }
            cum.push(total);
        }
        (pts.len() >= 2 && total > 1e-9).then_some(Self { pts, cum })
    }

    pub fn length(&self) -> f64 {
        self.cum.last().copied().unwrap_or(0.0)
    }

    /// The same path walked from its end to its start.
    pub fn reversed(&self) -> Self {
        let mut pts = self.pts.clone();
        pts.reverse();
        Self::from_points(pts).unwrap_or_else(|| self.clone())
    }

    /// Point and unit direction at arc length `s`, or `None` when `s` is off either end.
    pub fn sample(&self, s: f64) -> Option<(Point, Vec2)> {
        if !(0.0..=self.length() + 1e-9).contains(&s) {
            return None;
        }
        let i = self.cum.partition_point(|c| *c < s).clamp(1, self.pts.len() - 1);
        let (a, b) = (self.pts[i - 1], self.pts[i]);
        let seg = self.cum[i] - self.cum[i - 1];
        let t = if seg > 0.0 { ((s - self.cum[i - 1]) / seg).clamp(0.0, 1.0) } else { 0.0 };
        let d = b - a;
        Some((a.lerp(b, t), d / d.hypot()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{Circle, Shape};

    #[test]
    fn samples_lines_and_circles_by_arc_length() {
        let mut line = BezPath::new();
        line.move_to((0.0, 0.0));
        line.line_to((30.0, 40.0));
        let s = PathSampler::new(&line, 0.01).unwrap();
        assert!((s.length() - 50.0).abs() < 1e-9);
        let (p, d) = s.sample(25.0).unwrap();
        assert!((p - Point::new(15.0, 20.0)).hypot() < 1e-9 && (d - Vec2::new(0.6, 0.8)).hypot() < 1e-9);
        assert!(s.sample(50.1).is_none() && s.sample(-0.1).is_none());
        let r = s.reversed();
        let (p, d) = r.sample(0.0).unwrap();
        assert!((p - Point::new(30.0, 40.0)).hypot() < 1e-9 && (d + Vec2::new(0.6, 0.8)).hypot() < 1e-9);

        let circle = Circle::new((0.0, 0.0), 10.0).to_path(1e-6);
        let c = PathSampler::new(&circle, 0.001).unwrap();
        assert!((c.length() - std::f64::consts::TAU * 10.0).abs() < 0.01, "{}", c.length());
        for k in 0..8 {
            let (p, d) = c.sample(c.length() * k as f64 / 8.0).unwrap();
            assert!((p.to_vec2().hypot() - 10.0).abs() < 0.01);
            assert!(p.to_vec2().normalize().dot(d).abs() < 0.02, "the direction is tangent to the circle");
        }
        assert!(PathSampler::new(&BezPath::new(), 0.01).is_none());
    }
}
