//! Raster Auto-Trace: binary mask → closed cut contours.
//!
//! Pixel boundaries are followed exactly (so holes and islands are preserved), then thinned with
//! Douglas–Peucker and optionally fitted with cubic Béziers. All coordinates are in pixels,
//! x right and y down; pixel `(i, j)` covers `[i, i+1] × [j, j+1]`.

use std::collections::{HashMap, VecDeque};

use kurbo::{BezPath, Point};

use crate::boolean::contour_area;
use crate::fit::{FitOptions, fit_contour_with, turn_angle};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TraceOptions {
    /// Luminance cut-off (0–255) for opaque images, or opacity cut-off for images with transparency.
    pub threshold: u8,
    /// Trace the light areas instead of the dark ones.
    pub invert: bool,
    /// Separable Gaussian pre-smoothing radius in pixels (0.0–4.0) applied before contour extraction.
    pub blur_sigma: f64,
    /// 0 keeps straight polygon edges; 1 fits smooth curves and rounds more corners.
    pub smoothing: f64,
    /// Contours enclosing less than this many pixels are dropped as specks.
    pub min_area_px: f64,
    /// Keep only the outermost contours (no holes, no islands inside holes).
    pub outer_only: bool,
}

impl Default for TraceOptions {
    fn default() -> Self {
        Self { threshold: 128, invert: false, blur_sigma: 0.0, smoothing: 0.5, min_area_px: 4.0, outer_only: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WandMode {
    Replace,
    Add,
    Subtract,
}

/// How the Magic Wand reads a pixel's colour before comparing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WandSample {
    /// The exact pixel value.
    #[default]
    Point,
    /// The alpha-weighted mean of the pixel and its 8 neighbours, which evens out paper grain and
    /// print noise (and softens edges by about one pixel).
    Average3x3,
}

impl WandSample {
    pub const ALL: [WandSample; 2] = [WandSample::Point, WandSample::Average3x3];

    pub fn label(self) -> &'static str {
        match self {
            WandSample::Point => "Point Sample",
            WandSample::Average3x3 => "3x3 Average",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WandOptions {
    /// Colour matching tolerance in `0.0..=100.0`. It scales the perceptual (OKLab) distance, where
    /// 100 equals the distance between pure black and pure white.
    pub tolerance: f64,
    /// When true, flood-fills only 4-connected pixels from the seed; when false, selects globally.
    pub contiguous: bool,
    /// Whether the seed colour and each candidate pixel are read as a point or a 3x3 average.
    pub sample: WandSample,
}

impl Default for WandOptions {
    fn default() -> Self {
        Self { tolerance: 10.0, contiguous: true, sample: WandSample::Point }
    }
}

/// Marks the pixels to trace in an RGBA buffer. Images with real transparency are traced by
/// opacity (the shape of the cut-out); opaque images by darkness.
pub fn mask_from_rgba(rgba: &[u8], width: usize, height: usize, threshold: u8, invert: bool) -> Vec<bool> {
    let px = rgba.as_chunks::<4>().0.iter().take(width * height);
    let has_alpha = px.clone().any(|p| p[3] < 250);
    px.map(|p| {
        let on = if has_alpha {
            p[3] >= threshold.max(1)
        } else {
            let lum = (u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114) / 1000;
            lum < u32::from(threshold)
        };
        on != invert
    })
    .collect()
}

type Vertex = (u32, u32);
// Edge directions are numbered E=0, S=1, W=2, N=3; a right turn on screen is `dir + 1`.

struct Edge {
    from: Vertex,
    to: Vertex,
    dir: usize,
}

/// Closed pixel-boundary loops. Outer boundaries have positive area, holes negative.
fn boundary_loops(mask: &[bool], w: usize, h: usize) -> Vec<Vec<Point>> {
    let on = |x: i64, y: i64| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && mask[y as usize * w + x as usize];
    let mut edges: Vec<Edge> = Vec::new();
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            if !on(x, y) {
                continue;
            }
            let (xu, yu) = (x as u32, y as u32);
            if !on(x, y - 1) {
                edges.push(Edge { from: (xu, yu), to: (xu + 1, yu), dir: 0 });
            }
            if !on(x + 1, y) {
                edges.push(Edge { from: (xu + 1, yu), to: (xu + 1, yu + 1), dir: 1 });
            }
            if !on(x, y + 1) {
                edges.push(Edge { from: (xu + 1, yu + 1), to: (xu, yu + 1), dir: 2 });
            }
            if !on(x - 1, y) {
                edges.push(Edge { from: (xu, yu + 1), to: (xu, yu), dir: 3 });
            }
        }
    }
    let mut starts: HashMap<Vertex, Vec<usize>> = HashMap::with_capacity(edges.len());
    for (i, e) in edges.iter().enumerate() {
        starts.entry(e.from).or_default().push(i);
    }
    let mut used = vec![false; edges.len()];
    let mut loops = Vec::new();
    for first in 0..edges.len() {
        if used[first] {
            continue;
        }
        let mut pts = Vec::new();
        let mut cur = first;
        loop {
            used[cur] = true;
            let (to, dir) = (edges[cur].to, edges[cur].dir);
            pts.push((edges[cur].from, dir));
            // At a pinch point two edges leave; turning right keeps diagonal pixels apart.
            let next = starts.get(&to).and_then(|c| {
                let open: Vec<usize> = c.iter().copied().filter(|&i| !used[i] || i == first).collect();
                [(dir + 1) % 4, dir, (dir + 3) % 4]
                    .into_iter()
                    .find_map(|d| open.iter().copied().find(|&i| edges[i].dir == d))
            });
            match next {
                Some(n) if n != first => cur = n,
                _ => break,
            }
        }
        // Keep only the corners.
        let n = pts.len();
        let corners: Vec<Point> = (0..n)
            .filter(|&i| pts[i].1 != pts[(i + n - 1) % n].1)
            .map(|i| Point::new(f64::from(pts[i].0.0), f64::from(pts[i].0.1)))
            .collect();
        if corners.len() >= 3 {
            loops.push(corners);
        }
    }
    loops
}

fn point_in_loop(p: Point, poly: &[Point]) -> bool {
    let mut odd = false;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) {
            odd = !odd;
        }
    }
    odd
}

fn bbox(poly: &[Point]) -> (f64, f64, f64, f64) {
    poly.iter().fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |b, p| (b.0.min(p.x), b.1.min(p.y), b.2.max(p.x), b.3.max(p.y)))
}

/// Closed Douglas–Peucker: anchors the loop at its two most distant vertices.
fn simplify_loop(pts: &[Point], eps: f64) -> Vec<Point> {
    if pts.len() <= 4 {
        return pts.to_vec();
    }
    let far = (1..pts.len()).max_by(|&a, &b| pts[0].distance_squared(pts[a]).total_cmp(&pts[0].distance_squared(pts[b]))).unwrap_or(1);
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[far] = true;
    let mut stack = vec![(0, far), (far, pts.len())];
    while let Some((a, b)) = stack.pop() {
        let (pa, pb) = (pts[a], pts[b % pts.len()]);
        let seg = pb - pa;
        let len = seg.hypot();
        let mut worst = (0.0, None);
        for (i, pt) in pts.iter().enumerate().take(b).skip(a + 1) {
            let d = if len < 1e-12 { pt.distance(pa) } else { ((*pt - pa).cross(seg) / len).abs() };
            if d > worst.0 {
                worst = (d, Some(i));
            }
        }
        if let (d, Some(i)) = worst
            && d > eps
        {
            keep[i] = true;
            stack.push((a, i));
            stack.push((i, b));
        }
    }
    pts.iter().zip(keep).filter_map(|(p, k)| k.then_some(*p)).collect()
}

fn chord_point(pts: &[Point], start: usize, step: isize, min_dist: f64) -> Point {
    let n = pts.len() as isize;
    let mut acc = 0.0;
    let mut idx = start as isize;
    for _ in 0..4 {
        let next = (idx + step).rem_euclid(n);
        acc += pts[idx as usize].distance(pts[next as usize]);
        idx = next;
        if acc >= min_dist || idx == start as isize {
            break;
        }
    }
    pts[idx as usize]
}

fn to_path(loop_pts: &[Point], smoothing: f64, subpixel: bool) -> BezPath {
    let s = smoothing.clamp(0.0, 1.0);
    let eps = if subpixel { 0.15 + 0.35 * s } else { 0.6 + 0.6 * s };
    let pts = if subpixel || s >= 0.01 { simplify_loop(loop_pts, eps) } else { loop_pts.to_vec() };
    if s < 0.01 || pts.len() < 4 {
        let mut p = BezPath::new();
        p.move_to(pts[0]);
        for q in &pts[1..] {
            p.line_to(*q);
        }
        p.close_path();
        return p;
    }
    let corner_angle = if subpixel { 0.55 + 0.45 * s } else { 0.35 + 0.35 * s };
    let opts = FitOptions {
        max_error: if subpixel { 0.25 + 0.65 * s } else { 0.3 + 0.8 * s },
        corner_angle,
        line_tolerance: 0.1 + 0.25 * s,
    };
    fit_contour_with(&pts, true, &opts, |poly, i| {
        let n = poly.len();
        let prev = poly[(i + n - 1) % n];
        let curr = poly[i];
        let next = poly[(i + 1) % n];
        let local = turn_angle(curr - prev, next - curr);
        if !subpixel {
            return local > corner_angle;
        }
        let in_len = curr.distance(prev);
        let out_len = next.distance(curr);
        if in_len >= 4.0 && out_len >= 4.0 && local > 0.40 {
            return true;
        }
        if local <= corner_angle {
            return false;
        }
        let back = chord_point(poly, i, -1, 3.0);
        let fwd = chord_point(poly, i, 1, 3.0);
        turn_angle(curr - back, fwd - curr) > corner_angle
    })
}

/// Signed scalar field from RGBA: positive is inside, negative is outside.
fn signed_field_from_rgba(rgba: &[u8], width: usize, height: usize, threshold: u8, invert: bool) -> Vec<f64> {
    let px = rgba.as_chunks::<4>().0.iter().take(width * height);
    let has_alpha = px.clone().any(|p| p[3] < 250);
    let thresh = f64::from(threshold);
    px.map(|p| {
        let s = if has_alpha {
            f64::from(p[3]) - f64::from(threshold.max(1)) + 0.01
        } else {
            let lum = (f64::from(p[0]) * 299.0 + f64::from(p[1]) * 587.0 + f64::from(p[2]) * 114.0) / 1000.0;
            (thresh - 0.5) - lum
        };
        if invert { -s } else { s }
    })
    .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct EdgeKey {
    horiz: bool,
    x: isize,
    y: isize,
}

fn interp_edge(a: Point, b: Point, va: f64, vb: f64) -> Point {
    let denom = va - vb;
    let t = if denom.abs() < 1e-12 { 0.5 } else { (va / denom).clamp(0.001, 0.999) };
    Point::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y))
}

/// Extracts closed sub-pixel contours via Marching Squares with inside on the right of each edge.
fn marching_squares_loops(field: &[f64], w: usize, h: usize) -> Vec<Vec<Point>> {
    // The ring of samples around the image mirrors its nearest pixel with the sign forced
    // negative, so a shape touching the border is closed exactly on the border instead of half a
    // pixel outside it (where the fitted curve would overshoot the image).
    let sample = |x: isize, y: isize| -> f64 {
        let inside = x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h;
        let v = field[y.clamp(0, h as isize - 1) as usize * w + x.clamp(0, w as isize - 1) as usize];
        if inside { v } else { -v.abs().max(1e-6) }
    };

    let mut segs: Vec<(EdgeKey, EdgeKey, Point)> = Vec::new();
    let mut adj: HashMap<EdgeKey, Vec<usize>> = HashMap::new();

    for cy in -1..(h as isize) {
        for cx in -1..(w as isize) {
            let v0 = sample(cx, cy);
            let v1 = sample(cx + 1, cy);
            let v2 = sample(cx + 1, cy + 1);
            let v3 = sample(cx, cy + 1);
            let code = (usize::from(v0 >= 0.0) << 3)
                | (usize::from(v1 >= 0.0) << 2)
                | (usize::from(v2 >= 0.0) << 1)
                | usize::from(v3 >= 0.0);
            if code == 0 || code == 15 {
                continue;
            }
            let (fx, fy) = (cx as f64 + 0.5, cy as f64 + 0.5);
            let p0 = Point::new(fx, fy);
            let p1 = Point::new(fx + 1.0, fy);
            let p2 = Point::new(fx + 1.0, fy + 1.0);
            let p3 = Point::new(fx, fy + 1.0);

            let key = |e: u8| match e {
                0 => EdgeKey { horiz: true, x: cx, y: cy },
                1 => EdgeKey { horiz: false, x: cx + 1, y: cy },
                2 => EdgeKey { horiz: true, x: cx, y: cy + 1 },
                _ => EdgeKey { horiz: false, x: cx, y: cy },
            };
            let pt = |e: u8| match e {
                0 => interp_edge(p0, p1, v0, v1),
                1 => interp_edge(p1, p2, v1, v2),
                2 => interp_edge(p3, p2, v3, v2),
                _ => interp_edge(p0, p3, v0, v3),
            };
            let vc = 0.25 * (v0 + v1 + v2 + v3);
            let pairs: &[(u8, u8)] = match code {
                1 => &[(3, 2)],
                2 => &[(2, 1)],
                3 => &[(3, 1)],
                4 => &[(1, 0)],
                5 if vc >= 0.0 => &[(3, 0), (1, 2)],
                5 => &[(3, 2), (1, 0)],
                6 => &[(2, 0)],
                7 => &[(3, 0)],
                8 => &[(0, 3)],
                9 => &[(0, 2)],
                10 if vc >= 0.0 => &[(0, 1), (2, 3)],
                10 => &[(0, 3), (2, 1)],
                11 => &[(0, 1)],
                12 => &[(1, 3)],
                13 => &[(1, 2)],
                14 => &[(2, 3)],
                _ => &[],
            };
            for &(from_e, to_e) in pairs {
                let fk = key(from_e);
                let tk = key(to_e);
                let idx = segs.len();
                segs.push((fk, tk, pt(from_e)));
                adj.entry(fk).or_default().push(idx);
            }
        }
    }

    let mut used = vec![false; segs.len()];
    let mut loops = Vec::new();
    for start in 0..segs.len() {
        if used[start] {
            continue;
        }
        let first_key = segs[start].0;
        let mut poly = Vec::new();
        let mut cur = start;
        loop {
            used[cur] = true;
            poly.push(segs[cur].2);
            let next_key = segs[cur].1;
            if next_key == first_key {
                break;
            }
            let Some(next_idx) = adj.get(&next_key).and_then(|c| c.iter().copied().find(|&i| !used[i])) else {
                break;
            };
            cur = next_idx;
        }
        if poly.len() >= 3 {
            loops.push(poly);
        }
    }
    loops
}

fn filter_outer_only(loops: &mut Vec<Vec<Point>>) {
    let boxes: Vec<_> = loops.iter().map(|l| bbox(l)).collect();
    let keep: Vec<bool> = (0..loops.len())
        .map(|i| {
            let probe = loops[i][0].midpoint(loops[i][1]);
            !(0..loops.len()).any(|j| {
                let b = boxes[j];
                j != i && probe.x >= b.0 && probe.x <= b.2 && probe.y >= b.1 && probe.y <= b.3 && point_in_loop(probe, &loops[j])
            })
        })
        .collect();
    let mut it = keep.into_iter();
    loops.retain(|_| it.next().unwrap_or(false));
}

/// Separable 1D Gaussian blur over a scalar field (`width × height`, row-major).
pub fn gaussian_blur_field(field: &[f64], width: usize, height: usize, sigma: f64) -> Vec<f64> {
    let sigma = sigma.clamp(0.0, 4.0);
    if sigma <= 0.05 || width == 0 || height == 0 || field.len() < width * height {
        return field.to_vec();
    }
    let radius = (sigma * 3.0).ceil().min(12.0) as isize;
    let two_s2 = 2.0 * sigma * sigma;
    let mut kernel = Vec::with_capacity((2 * radius + 1) as usize);
    let mut sum = 0.0;
    for k in -radius..=radius {
        let w = (-((k * k) as f64) / two_s2).exp();
        kernel.push(w);
        sum += w;
    }
    for w in &mut kernel {
        *w /= sum;
    }

    let mut horiz = vec![0.0; width * height];
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let mut acc = 0.0;
            for (ki, &w) in kernel.iter().enumerate() {
                let sx = (x as isize + ki as isize - radius).clamp(0, width as isize - 1) as usize;
                acc += field[row + sx] * w;
            }
            horiz[row + x] = acc;
        }
    }

    let mut out = vec![0.0; width * height];
    for y in 0..height {
        for x in 0..width {
            let mut acc = 0.0;
            for (ki, &w) in kernel.iter().enumerate() {
                let sy = (y as isize + ki as isize - radius).clamp(0, height as isize - 1) as usize;
                acc += horiz[sy * width + x] * w;
            }
            out[y * width + x] = acc;
        }
    }
    out
}

/// Fits a Bézier path to each traced loop.
fn contour_paths(loops: &[Vec<Point>], smoothing: f64) -> Vec<BezPath> {
    loops.iter().map(|l| to_path(l, smoothing, true)).collect()
}

/// Traces an RGBA image directly using optional Gaussian pre-smoothing and sub-pixel Marching Squares.
pub fn trace_rgba(rgba: &[u8], width: usize, height: usize, opts: &TraceOptions) -> Vec<BezPath> {
    if width == 0 || height == 0 || rgba.len() < width * height * 4 {
        return Vec::new();
    }
    let raw = signed_field_from_rgba(rgba, width, height, opts.threshold, opts.invert);
    let field = gaussian_blur_field(&raw, width, height, opts.blur_sigma);
    let mut loops = marching_squares_loops(&field, width, height);
    loops.retain(|l| contour_area(l).abs() >= opts.min_area_px);
    if opts.outer_only {
        filter_outer_only(&mut loops);
    }
    contour_paths(&loops, opts.smoothing)
}

/// Traces a boolean selection mask (e.g. from Magic Wand) using optional Gaussian pre-smoothing
/// and sub-pixel Marching Squares + Bézier curve fitting.
pub fn trace_soft_mask(mask: &[bool], width: usize, height: usize, opts: &TraceOptions) -> Vec<BezPath> {
    if width == 0 || height == 0 || mask.len() < width * height {
        return Vec::new();
    }
    let raw: Vec<f64> = mask.iter().take(width * height).map(|&b| if b { 127.0 } else { -127.0 }).collect();
    let field = gaussian_blur_field(&raw, width, height, opts.blur_sigma);
    let mut loops = marching_squares_loops(&field, width, height);
    loops.retain(|l| contour_area(l).abs() >= opts.min_area_px);
    if opts.outer_only {
        filter_outer_only(&mut loops);
    }
    contour_paths(&loops, opts.smoothing)
}

/// Reads the colour the Magic Wand compares against at `pos` (RGBA, straight alpha). Returns
/// transparent black for an out-of-range position.
pub fn wand_sample_color(rgba: &[u8], width: usize, height: usize, pos: (usize, usize), sample: WandSample) -> [u8; 4] {
    if width == 0 || height == 0 || pos.0 >= width || pos.1 >= height || rgba.len() < width * height * 4 {
        return [0; 4];
    }
    let px = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * width + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    };
    if sample == WandSample::Point {
        return px(pos.0, pos.1);
    }
    let mut premul = [0.0f64; 3];
    let (mut alpha_sum, mut count) = (0.0f64, 0.0f64);
    for y in pos.1.saturating_sub(1)..=(pos.1 + 1).min(height - 1) {
        for x in pos.0.saturating_sub(1)..=(pos.0 + 1).min(width - 1) {
            let p = px(x, y);
            let a = f64::from(p[3]);
            for (acc, &c) in premul.iter_mut().zip(&p[..3]) {
                *acc += f64::from(c) * a;
            }
            alpha_sum += a;
            count += 1.0;
        }
    }
    if alpha_sum <= 0.0 {
        return [0; 4];
    }
    let [r, g, b] = premul.map(|v| (v / alpha_sum).round().clamp(0.0, 255.0) as u8);
    [r, g, b, (alpha_sum / count).round().clamp(0.0, 255.0) as u8]
}

/// OKLab chroma is weighted by this factor so hue differences count for more than raw lightness.
/// Without it a dark navy and a black outline, which differ mainly in hue, read as near-identical.
const WAND_CHROMA_WEIGHT: f64 = 2.0;

/// A pixel prepared for perceptual comparison: OKLab `[L, a, b]` plus alpha in `0..=1`.
#[derive(Clone, Copy)]
struct WandColor {
    lab: [f64; 3],
    alpha: f64,
}

pub(crate) fn srgb_to_linear_table() -> [f64; 256] {
    std::array::from_fn(|i| {
        let c = i as f64 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    })
}

fn wand_color(lut: &[f64; 256], p: [u8; 4]) -> WandColor {
    let (r, g, b) = (lut[usize::from(p[0])], lut[usize::from(p[1])], lut[usize::from(p[2])]);
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    WandColor {
        lab: [
            0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
            1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s,
            0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s,
        ],
        alpha: f64::from(p[3]) / 255.0,
    }
}

/// Squared perceptual distance. Colour only counts as far as both pixels are opaque, since the
/// colour of a transparent pixel is meaningless; the alpha gap is added on its own.
fn wand_distance2(a: WandColor, b: WandColor) -> f64 {
    let dl = a.lab[0] - b.lab[0];
    let da = a.lab[1] - b.lab[1];
    let db = a.lab[2] - b.lab[2];
    let dalpha = a.alpha - b.alpha;
    let color_weight = a.alpha.min(b.alpha);
    color_weight * (dl * dl + WAND_CHROMA_WEIGHT * WAND_CHROMA_WEIGHT * (da * da + db * db)) + dalpha * dalpha
}

/// Magic Wand color selection: flood-fills contiguous matching pixels (or all matching pixels when
/// `opts.contiguous` is false) within `opts.tolerance` (`0..=100`) of the colour at `seed`.
pub fn magic_wand_select(rgba: &[u8], width: usize, height: usize, seed: (usize, usize), opts: &WandOptions) -> Vec<bool> {
    let target = wand_sample_color(rgba, width, height, seed, opts.sample);
    magic_wand_select_color(rgba, width, height, seed, target, opts)
}

/// Like [`magic_wand_select`] but compares against an explicit `target` colour (for example one
/// picked with the eyedropper). `seed` is where a contiguous fill starts.
pub fn magic_wand_select_color(
    rgba: &[u8],
    width: usize,
    height: usize,
    seed: (usize, usize),
    target: [u8; 4],
    opts: &WandOptions,
) -> Vec<bool> {
    let total = width * height;
    let mut out = vec![false; total];
    if width == 0 || height == 0 || seed.0 >= width || seed.1 >= height || rgba.len() < total * 4 {
        return out;
    }
    let lut = srgb_to_linear_table();
    let target = wand_color(&lut, target);
    let max_d = opts.tolerance.clamp(0.0, 100.0) / 100.0;
    let max_d2 = max_d * max_d;
    let sample = opts.sample;
    let matches = |idx: usize| -> bool {
        let px = if sample == WandSample::Point {
            let p = idx * 4;
            [rgba[p], rgba[p + 1], rgba[p + 2], rgba[p + 3]]
        } else {
            wand_sample_color(rgba, width, height, (idx % width, idx / width), sample)
        };
        wand_distance2(wand_color(&lut, px), target) <= max_d2
    };

    if !opts.contiguous {
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = matches(i);
        }
        return out;
    }

    let start = seed.1 * width + seed.0;
    out[start] = true;
    let mut q = VecDeque::new();
    q.push_back(seed);
    while let Some((x, y)) = q.pop_front() {
        let neighbors = [
            x.checked_sub(1).map(|nx| (nx, y)),
            (x + 1 < width).then_some((x + 1, y)),
            y.checked_sub(1).map(|ny| (x, ny)),
            (y + 1 < height).then_some((x, y + 1)),
        ];
        for (nx, ny) in neighbors.into_iter().flatten() {
            let ni = ny * width + nx;
            if !out[ni] && matches(ni) {
                out[ni] = true;
                q.push_back((nx, ny));
            }
        }
    }
    out
}

/// Combines `delta` into `base` using Replace, Add, or Subtract semantics.
pub fn combine_mask(base: &mut [bool], delta: &[bool], mode: WandMode) {
    match mode {
        WandMode::Replace => {
            let n = base.len().min(delta.len());
            base[..n].copy_from_slice(&delta[..n]);
        }
        WandMode::Add => {
            for (b, &d) in base.iter_mut().zip(delta) {
                *b |= d;
            }
        }
        WandMode::Subtract => {
            for (b, &d) in base.iter_mut().zip(delta) {
                *b &= !d;
            }
        }
    }
}

/// Returns the boolean complement of `mask`.
pub fn invert_mask(mask: &[bool]) -> Vec<bool> {
    mask.iter().map(|&b| !b).collect()
}

/// Hole size (pixels) below which Extract to Layer treats an enclosed gap as paper grain.
pub const DEFAULT_MAX_HOLE_PIXELS: usize = 250;

/// Fills interior holes surrounded by `true` pixels (preserving exterior background reachable from
/// any image border). Only holes of at most `max_hole_pixels` pixels are filled: pinholes from paper
/// grain close up, while large enclosed regions (the inside of an eye, a mouth or a whole outline
/// ring) stay hollow. Pass `usize::MAX` to fill every hole, as Trace & Detach does so interior
/// highlights stay opaque.
pub fn fill_interior_holes(mask: &[bool], width: usize, height: usize, max_hole_pixels: usize) -> Vec<bool> {
    let total = width * height;
    if width == 0 || height == 0 || mask.len() < total {
        return Vec::new();
    }
    let mut exterior = vec![false; total];
    let mut q = VecDeque::new();
    let push = |x: usize, y: usize, ext: &mut [bool], q: &mut VecDeque<(usize, usize)>| {
        let i = y * width + x;
        if !mask[i] && !ext[i] {
            ext[i] = true;
            q.push_back((x, y));
        }
    };
    for x in 0..width {
        push(x, 0, &mut exterior, &mut q);
        push(x, height - 1, &mut exterior, &mut q);
    }
    for y in 0..height {
        push(0, y, &mut exterior, &mut q);
        push(width - 1, y, &mut exterior, &mut q);
    }
    while let Some((x, y)) = q.pop_front() {
        let neighbors = [
            x.checked_sub(1).map(|nx| (nx, y)),
            (x + 1 < width).then_some((x + 1, y)),
            y.checked_sub(1).map(|ny| (x, ny)),
            (y + 1 < height).then_some((x, y + 1)),
        ];
        for (nx, ny) in neighbors.into_iter().flatten() {
            push(nx, ny, &mut exterior, &mut q);
        }
    }
    let mut out: Vec<bool> = mask[..total].to_vec();
    let mut seen: Vec<bool> = exterior.iter().zip(mask).map(|(&e, &m)| e || m).collect();
    let mut hole = Vec::new();
    for start in 0..total {
        if seen[start] {
            continue;
        }
        // An unvisited gap that is not exterior: collect its 4-connected region.
        hole.clear();
        seen[start] = true;
        hole.push(start);
        let mut next = 0;
        while next < hole.len() {
            let i = hole[next];
            next += 1;
            let (x, y) = (i % width, i / width);
            let neighbors = [
                x.checked_sub(1).map(|nx| y * width + nx),
                (x + 1 < width).then(|| y * width + x + 1),
                y.checked_sub(1).map(|ny| ny * width + x),
                (y + 1 < height).then(|| (y + 1) * width + x),
            ];
            for n in neighbors.into_iter().flatten() {
                if !seen[n] {
                    seen[n] = true;
                    hole.push(n);
                }
            }
        }
        if hole.len() <= max_hole_pixels {
            for &i in &hole {
                out[i] = true;
            }
        }
    }
    out
}

/// Tight pixel crop rectangle `(x, y, width, height)`.
pub type PixelCrop = (u32, u32, u32, u32);

/// Morphological dilation (8-connected square kernel of `radius` pixels) to remove anti-aliased
/// edge fringe when punching out extracted pixels from a source image.
pub fn dilate_mask(mask: &[bool], width: usize, height: usize, radius: usize) -> Vec<bool> {
    let total = width * height;
    if radius == 0 || width == 0 || height == 0 || mask.len() < total {
        return mask.to_vec();
    }
    let r = radius as isize;
    let mut out = vec![false; total];
    for y in 0..height {
        for x in 0..width {
            if !mask[y * width + x] {
                continue;
            }
            let y0 = (y as isize - r).max(0) as usize;
            let y1 = (y as isize + r).min(height as isize - 1) as usize;
            let x0 = (x as isize - r).max(0) as usize;
            let x1 = (x as isize + r).min(width as isize - 1) as usize;
            for ny in y0..=y1 {
                let row = ny * width;
                for nx in x0..=x1 {
                    out[row + nx] = true;
                }
            }
        }
    }
    out
}

/// Marks the exterior near-white background of an RGBA bitmap: pixels connected (4-neighbour) to
/// the image border through pixels that are transparent (`alpha < 16`) or whose red, green and blue
/// are all at least `min_channel`. White regions enclosed by artwork stay unmarked.
pub fn exterior_background_mask(rgba: &[u8], width: usize, height: usize, min_channel: u8) -> Vec<bool> {
    let total = width * height;
    if width == 0 || height == 0 || rgba.len() < total * 4 {
        return vec![false; total];
    }
    let is_bg = |i: usize| {
        let p = i * 4;
        rgba[p + 3] < 16 || (rgba[p] >= min_channel && rgba[p + 1] >= min_channel && rgba[p + 2] >= min_channel)
    };
    let mut out = vec![false; total];
    let mut stack = Vec::new();
    let seed = |i: usize, out: &mut [bool], stack: &mut Vec<usize>| {
        if !out[i] && is_bg(i) {
            out[i] = true;
            stack.push(i);
        }
    };
    for x in 0..width {
        seed(x, &mut out, &mut stack);
        seed((height - 1) * width + x, &mut out, &mut stack);
    }
    for y in 0..height {
        seed(y * width, &mut out, &mut stack);
        seed(y * width + width - 1, &mut out, &mut stack);
    }
    while let Some(i) = stack.pop() {
        let (x, y) = (i % width, i / width);
        if x > 0 {
            seed(i - 1, &mut out, &mut stack);
        }
        if x + 1 < width {
            seed(i + 1, &mut out, &mut stack);
        }
        if y > 0 {
            seed(i - width, &mut out, &mut stack);
        }
        if y + 1 < height {
            seed(i + width, &mut out, &mut stack);
        }
    }
    out
}

/// Computes the average RGB color of all `mask == true` opaque pixels in `rgba`.
pub fn sample_average_rgb(rgba: &[u8], width: usize, height: usize, mask: &[bool]) -> Option<[u8; 3]> {
    let total = width * height;
    if width == 0 || height == 0 || rgba.len() < total * 4 || mask.len() < total {
        return None;
    }
    let (mut sr, mut sg, mut sb, mut count) = (0u64, 0u64, 0u64, 0u64);
    for (i, &on) in mask.iter().take(total).enumerate() {
        if on {
            let p = i * 4;
            if rgba[p + 3] > 0 {
                sr += u64::from(rgba[p]);
                sg += u64::from(rgba[p + 1]);
                sb += u64::from(rgba[p + 2]);
                count += 1;
            }
        }
    }
    (count > 0).then(|| [(sr / count) as u8, (sg / count) as u8, (sb / count) as u8])
}

/// Zeroes the alpha channel of `rgba` (`width × height`) wherever `consumed` (`mask_w × mask_h`)
/// is non-zero (`>= 128`), scaling coordinates when texture/trace resolution differs from the mask.
pub fn apply_consumed_mask_to_rgba(
    rgba: &mut [u8],
    width: usize,
    height: usize,
    consumed: &[u8],
    mask_w: usize,
    mask_h: usize,
) {
    if width == 0 || height == 0 || mask_w == 0 || mask_h == 0 || rgba.len() < width * height * 4 || consumed.len() < mask_w * mask_h {
        return;
    }
    for y in 0..height {
        let my = (y * mask_h / height).min(mask_h - 1);
        let mrow = my * mask_w;
        for x in 0..width {
            let mx = (x * mask_w / width).min(mask_w - 1);
            if consumed[mrow + mx] >= 128 {
                rgba[(y * width + x) * 4 + 3] = 0;
            }
        }
    }
}

/// Crops an RGBA buffer to normalized `[u0, v0, u1, v1]` (`0.0..=1.0`).
pub fn crop_rgba_normalized(rgba: &[u8], width: usize, height: usize, crop: [f64; 4]) -> (Vec<u8>, u32, u32) {
    if width == 0 || height == 0 || rgba.len() < width * height * 4 {
        return (Vec::new(), 0, 0);
    }
    let u0 = crop[0].clamp(0.0, 1.0);
    let v0 = crop[1].clamp(0.0, 1.0);
    let u1 = crop[2].clamp(u0, 1.0);
    let v1 = crop[3].clamp(v0, 1.0);
    let x0 = ((u0 * width as f64).floor() as usize).min(width.saturating_sub(1));
    let y0 = ((v0 * height as f64).floor() as usize).min(height.saturating_sub(1));
    let x1 = ((u1 * width as f64).ceil() as usize).clamp(x0 + 1, width);
    let y1 = ((v1 * height as f64).ceil() as usize).clamp(y0 + 1, height);
    let cw = x1 - x0;
    let ch = y1 - y0;
    let mut out = vec![0u8; cw * ch * 4];
    for y in 0..ch {
        let src_start = ((y0 + y) * width + x0) * 4;
        let dst_start = y * cw * 4;
        out[dst_start..dst_start + cw * 4].copy_from_slice(&rgba[src_start..src_start + cw * 4]);
    }
    (out, cw as u32, ch as u32)
}

/// Produces a tightly cropped transparent-background RGBA image keeping only `keep == true` pixels.
/// Returns `(rgba_bytes, (crop_x, crop_y, crop_w, crop_h))` or `None` if `keep` is empty.
pub fn mask_to_masked_rgba(
    rgba: &[u8],
    width: usize,
    height: usize,
    keep: &[bool],
) -> Option<(Vec<u8>, PixelCrop)> {
    let total = width * height;
    if width == 0 || height == 0 || rgba.len() < total * 4 || keep.len() < total {
        return None;
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (width, height, 0usize, 0usize);
    let mut any = false;
    for y in 0..height {
        for x in 0..width {
            if keep[y * width + x] {
                any = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if !any {
        return None;
    }
    let crop_w = max_x - min_x + 1;
    let crop_h = max_y - min_y + 1;
    let mut out = vec![0u8; crop_w * crop_h * 4];
    for y in 0..crop_h {
        for x in 0..crop_w {
            let src_i = (min_y + y) * width + (min_x + x);
            if keep[src_i] {
                let dst = (y * crop_w + x) * 4;
                let src = src_i * 4;
                out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
            }
        }
    }
    Some((out, (min_x as u32, min_y as u32, crop_w as u32, crop_h as u32)))
}

/// Traces `mask` (`width × height`, row-major) into closed paths in pixel coordinates.
/// Combine the paths in one compound object with even-odd fill to keep holes and islands.
pub fn trace_mask(mask: &[bool], width: usize, height: usize, opts: &TraceOptions) -> Vec<BezPath> {
    if width == 0 || height == 0 || mask.len() < width * height {
        return Vec::new();
    }
    let mut loops = boundary_loops(mask, width, height);
    loops.retain(|l| contour_area(l).abs() >= opts.min_area_px);
    if opts.outer_only {
        filter_outer_only(&mut loops);
    }
    loops.iter().map(|l| to_path(l, opts.smoothing, false)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flatten::to_contours;

    fn bitmap(w: usize, h: usize, f: impl Fn(usize, usize) -> bool) -> Vec<bool> {
        (0..w * h).map(|i| f(i % w, i / w)).collect()
    }

    fn signed_area(paths: &[BezPath]) -> f64 {
        to_contours(paths, 0.01).iter().map(|c| contour_area(c)).sum()
    }

    /// 24×24: a ring (outer 2..14, hole 6..10) and a separate 4×4 island at 18..22.
    fn ring_and_island() -> Vec<bool> {
        bitmap(24, 24, |x, y| {
            let ring = (2..14).contains(&x) && (2..14).contains(&y) && !((6..10).contains(&x) && (6..10).contains(&y));
            ring || ((18..22).contains(&x) && (18..22).contains(&y))
        })
    }

    #[test]
    fn traces_outer_edges_and_holes_exactly_without_smoothing() {
        let m = ring_and_island();
        let paths = trace_mask(&m, 24, 24, &TraceOptions { smoothing: 0.0, ..TraceOptions::default() });
        assert_eq!(paths.len(), 3);
        // outer 144 + island 16 − hole 16
        assert!((signed_area(&paths) - 144.0).abs() < 1e-6, "{}", signed_area(&paths));
        let b = crate::ops::bounds(&paths).unwrap();
        assert_eq!((b.x0, b.y0, b.x1, b.y1), (2.0, 2.0, 22.0, 22.0));
    }

    #[test]
    fn outer_only_drops_the_hole_but_keeps_separate_islands() {
        let m = ring_and_island();
        let paths = trace_mask(&m, 24, 24, &TraceOptions { smoothing: 0.0, outer_only: true, ..TraceOptions::default() });
        assert_eq!(paths.len(), 2);
        assert!((signed_area(&paths) - (144.0 + 16.0)).abs() < 1e-6);
    }

    #[test]
    fn an_island_inside_a_hole_is_not_outermost() {
        let m = bitmap(20, 20, |x, y| {
            let outer = (1..19).contains(&x) && (1..19).contains(&y);
            let hole = (5..15).contains(&x) && (5..15).contains(&y);
            let island = (8..12).contains(&x) && (8..12).contains(&y);
            (outer && !hole) || island
        });
        let all = trace_mask(&m, 20, 20, &TraceOptions { smoothing: 0.0, ..TraceOptions::default() });
        assert_eq!(all.len(), 3);
        let outer = trace_mask(&m, 20, 20, &TraceOptions { smoothing: 0.0, outer_only: true, ..TraceOptions::default() });
        assert_eq!(outer.len(), 1);
    }

    #[test]
    fn specks_are_ignored_and_diagonal_pixels_stay_separate() {
        let m = bitmap(10, 10, |x, y| (x == 1 && y == 1) || (x == 2 && y == 2) || ((4..9).contains(&x) && (4..9).contains(&y)));
        let paths = trace_mask(&m, 10, 10, &TraceOptions { smoothing: 0.0, min_area_px: 4.0, ..TraceOptions::default() });
        assert_eq!(paths.len(), 1);
        let both = trace_mask(&m, 10, 10, &TraceOptions { smoothing: 0.0, min_area_px: 0.0, ..TraceOptions::default() });
        assert_eq!(both.len(), 3, "touching corners must not merge into one loop");
    }

    #[test]
    fn smoothing_turns_a_disc_into_few_curves_close_to_the_pixels() {
        let m = bitmap(60, 60, |x, y| {
            let (dx, dy) = (x as f64 + 0.5 - 30.0, y as f64 + 0.5 - 30.0);
            dx * dx + dy * dy <= 20.0 * 20.0
        });
        let sharp = trace_mask(&m, 60, 60, &TraceOptions { smoothing: 0.0, ..TraceOptions::default() });
        let smooth = trace_mask(&m, 60, 60, &TraceOptions { smoothing: 0.5, ..TraceOptions::default() });
        assert_eq!((sharp.len(), smooth.len()), (1, 1));
        assert!(smooth[0].elements().len() < sharp[0].elements().len());
        let expected = std::f64::consts::PI * 400.0;
        assert!((signed_area(&smooth) - expected).abs() / expected < 0.03, "{}", signed_area(&smooth));
    }

    #[test]
    fn mask_uses_darkness_for_opaque_images_and_opacity_for_transparent_ones() {
        let opaque = [0, 0, 0, 255, 255, 255, 255, 255];
        assert_eq!(mask_from_rgba(&opaque, 2, 1, 128, false), [true, false]);
        assert_eq!(mask_from_rgba(&opaque, 2, 1, 128, true), [false, true]);
        let cutout = [255, 255, 255, 255, 255, 255, 255, 0];
        assert_eq!(mask_from_rgba(&cutout, 2, 1, 128, false), [true, false]);
    }

    #[test]
    fn empty_or_blank_input_gives_nothing() {
        assert!(trace_mask(&[], 0, 0, &TraceOptions::default()).is_empty());
        assert!(trace_mask(&[false; 16], 4, 4, &TraceOptions::default()).is_empty());
        assert!(trace_rgba(&[], 0, 0, &TraceOptions::default()).is_empty());
    }

    fn rgba_from_gray(w: usize, h: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let g = f(x, y);
                out.extend_from_slice(&[g, g, g, 255]);
            }
        }
        out
    }

    #[test]
    fn trace_rgba_fits_smooth_antialiased_circle_without_faceting() {
        // Anti-aliased disc: smooth ramp across radius 20 px on a 64x64 image.
        let rgba = rgba_from_gray(64, 64, |x, y| {
            let d = ((x as f64 - 32.0).hypot(y as f64 - 32.0) - 20.0).clamp(-1.0, 1.0);
            (((d + 1.0) * 0.5) * 255.0).round() as u8
        });
        let paths = trace_rgba(&rgba, 64, 64, &TraceOptions { smoothing: 0.5, ..TraceOptions::default() });
        assert_eq!(paths.len(), 1);
        let cubics = paths[0].elements().iter().filter(|e| matches!(e, kurbo::PathEl::CurveTo(..))).count();
        let lines = paths[0].elements().iter().filter(|e| matches!(e, kurbo::PathEl::LineTo(..))).count();
        assert!(cubics >= 2 && lines == 0, "expected smooth cubic Beziers on circle, got cubics={cubics} lines={lines}");
        let expected = std::f64::consts::PI * 400.0;
        let area = signed_area(&paths);
        assert!((area - expected).abs() / expected < 0.03, "area={area}, expected={expected}");
    }

    #[test]
    fn trace_rgba_preserves_crisp_antialiased_rectangle_corners() {
        // 40x30 rectangle with 1px anti-aliased edge on 64x64 background.
        let rgba = rgba_from_gray(64, 64, |x, y| {
            let dx = (12.0 - x as f64).max(x as f64 - 51.0).max(0.0);
            let dy = (17.0 - y as f64).max(y as f64 - 46.0).max(0.0);
            let d = dx.hypot(dy).clamp(0.0, 1.5);
            ((d / 1.5) * 255.0).round() as u8
        });
        let paths = trace_rgba(&rgba, 64, 64, &TraceOptions { smoothing: 0.5, ..TraceOptions::default() });
        assert_eq!(paths.len(), 1);
        let lines = paths[0].elements().iter().filter(|e| matches!(e, kurbo::PathEl::LineTo(..))).count();
        assert!(lines >= 3, "expected straight rectangle edges, got lines={lines} elements={:?}", paths[0].elements());
    }

    #[test]
    fn gaussian_pre_smoothing_cleans_noisy_bitmap_trace() {
        // Hard-edged disc with salt-and-pepper noise speckles around it.
        let rgba = rgba_from_gray(64, 64, |x, y| {
            let inside = (x as f64 - 32.0).hypot(y as f64 - 32.0) <= 18.0;
            let noise = (x * 7 + y * 13) % 29 == 0;
            if inside ^ noise { 20 } else { 245 }
        });
        let raw = trace_rgba(&rgba, 64, 64, &TraceOptions { blur_sigma: 0.0, min_area_px: 0.1, ..TraceOptions::default() });
        let blurred = trace_rgba(&rgba, 64, 64, &TraceOptions { blur_sigma: 1.5, min_area_px: 4.0, ..TraceOptions::default() });
        assert!(raw.len() > blurred.len(), "expected blur to remove speckles: raw={} blurred={}", raw.len(), blurred.len());
        assert_eq!(blurred.len(), 1);
    }

    #[test]
    fn magic_wand_contiguous_global_combine_invert_and_detach() {
        // 20x20 white background with two separated red squares (2..7, 2..7) and (13..18, 13..18),
        // plus a white hole inside the first red square (4..5, 4..5).
        let mut rgba = vec![255u8; 20 * 20 * 4];
        let mut paint = |x: usize, y: usize, c: [u8; 4]| {
            let i = (y * 20 + x) * 4;
            rgba[i..i + 4].copy_from_slice(&c);
        };
        for y in 2..7 {
            for x in 2..7 {
                paint(x, y, [220, 30, 30, 255]);
            }
        }
        paint(4, 4, [255, 255, 255, 255]); // interior hole
        for y in 13..18 {
            for x in 13..18 {
                paint(x, y, [220, 30, 30, 255]);
            }
        }

        // Contiguous click on first red square selects only the 24 red pixels of square 1.
        let mut mask = magic_wand_select(&rgba, 20, 20, (2, 2), &WandOptions { tolerance: 10.0, contiguous: true, ..WandOptions::default() });
        assert_eq!(mask.iter().filter(|&&b| b).count(), 24);

        // Shift+Click (Add) on second red square adds 25 more pixels -> 49.
        let add = magic_wand_select(&rgba, 20, 20, (14, 14), &WandOptions { tolerance: 10.0, contiguous: true, ..WandOptions::default() });
        combine_mask(&mut mask, &add, WandMode::Add);
        assert_eq!(mask.iter().filter(|&&b| b).count(), 49);

        // Alt+Click (Subtract) removes second square -> 24.
        combine_mask(&mut mask, &add, WandMode::Subtract);
        assert_eq!(mask.iter().filter(|&&b| b).count(), 24);

        // Non-contiguous click selects both red squares at once -> 49.
        let global = magic_wand_select(&rgba, 20, 20, (2, 2), &WandOptions { tolerance: 10.0, contiguous: false, ..WandOptions::default() });
        assert_eq!(global.iter().filter(|&&b| b).count(), 49);

        // Click background (0, 0) + invert selects everything except exterior white -> 50 (49 red + 1 interior white).
        let bg = magic_wand_select(&rgba, 20, 20, (0, 0), &WandOptions { tolerance: 10.0, contiguous: true, ..WandOptions::default() });
        let subject = invert_mask(&bg);
        assert_eq!(subject.iter().filter(|&&b| b).count(), 50);

        // fill_interior_holes on square 1 fills pixel (4,4) -> 25 pixels.
        let filled = fill_interior_holes(&mask, 20, 20, usize::MAX);
        assert_eq!(filled.iter().filter(|&&b| b).count(), 25);

        // mask_to_masked_rgba crops tightly to (2, 2, 5, 5).
        let (cropped, rect) = mask_to_masked_rgba(&rgba, 20, 20, &filled).unwrap();
        assert_eq!(rect, (2, 2, 5, 5));
        assert_eq!(cropped.len(), 5 * 5 * 4);

        // trace_soft_mask produces a clean contour for the filled mask.
        let paths = trace_soft_mask(&filled, 20, 20, &TraceOptions { blur_sigma: 0.5, ..TraceOptions::default() });
        assert_eq!(paths.len(), 1);

        // dilate_mask expands a 1px seed into a 3x3 block (9 pixels).
        let mut dot = vec![false; 10 * 10];
        dot[5 * 10 + 5] = true;
        let dilated = dilate_mask(&dot, 10, 10, 1);
        assert_eq!(dilated.iter().filter(|&&b| b).count(), 9);

        // sample_average_rgb returns the exact red color of square 1.
        assert_eq!(sample_average_rgb(&rgba, 20, 20, &mask), Some([220, 30, 30]));
    }

    /// Left half `left`, right half `right`, `w` x 4.
    fn two_tone(left: [u8; 4], right: [u8; 4], w: usize) -> Vec<u8> {
        (0..w * 4).flat_map(|i| if i % w < w / 2 { left } else { right }).collect()
    }

    fn wand_count(rgba: &[u8], w: usize, seed: (usize, usize), opts: &WandOptions) -> usize {
        magic_wand_select(rgba, w, 4, seed, opts).iter().filter(|&&b| b).count()
    }

    #[test]
    fn default_wand_tolerance_is_ten_and_point_sampled() {
        let d = WandOptions::default();
        assert_eq!((d.tolerance, d.contiguous, d.sample), (10.0, true, WandSample::Point));
    }

    #[test]
    fn wand_keeps_dark_blue_and_black_apart_at_default_tolerance() {
        let opts = WandOptions::default();
        for (navy, black) in [([12, 24, 92, 255], [8, 8, 10, 255]), ([20, 30, 70, 255], [10, 10, 12, 255]), ([0, 0, 40, 255], [0, 0, 0, 255])] {
            let img = two_tone(navy, black, 8);
            assert_eq!(wand_count(&img, 8, (1, 1), &opts), 16, "navy {navy:?} must not bleed into black {black:?}");
            assert_eq!(wand_count(&img, 8, (6, 1), &opts), 16, "black {black:?} must not bleed into navy {navy:?}");
        }
    }

    #[test]
    fn wand_keeps_dark_outlines_apart_from_warm_fills() {
        let opts = WandOptions::default();
        let outline_orange = two_tone([45, 35, 30, 255], [225, 140, 40, 255], 8);
        assert_eq!(wand_count(&outline_orange, 8, (1, 1), &opts), 16);
        let outline_yellow = two_tone([60, 45, 35, 255], [245, 205, 80, 255], 8);
        assert_eq!(wand_count(&outline_yellow, 8, (6, 1), &opts), 16);
        let yellow_orange = two_tone([245, 205, 80, 255], [230, 150, 50, 255], 8);
        assert_eq!(wand_count(&yellow_orange, 8, (1, 1), &opts), 16, "yellow stays apart from orange");
    }

    #[test]
    fn wand_tolerance_scales_the_perceptual_distance() {
        // Yellow vs a slightly shaded chalk yellow: close, so a looser tolerance joins them.
        let img = two_tone([245, 205, 80, 255], [232, 192, 76, 255], 8);
        let tight = WandOptions { tolerance: 2.0, ..WandOptions::default() };
        let loose = WandOptions { tolerance: 8.0, ..WandOptions::default() };
        assert_eq!(wand_count(&img, 8, (1, 1), &tight), 16);
        assert_eq!(wand_count(&img, 8, (1, 1), &loose), 32);
        let everything = WandOptions { tolerance: 100.0, ..WandOptions::default() };
        let bw = two_tone([0, 0, 0, 255], [255, 255, 255, 255], 8);
        assert_eq!(wand_count(&bw, 8, (1, 1), &everything), 32);
        let nothing = WandOptions { tolerance: 0.0, ..WandOptions::default() };
        assert_eq!(wand_count(&img, 8, (1, 1), &nothing), 16);
    }

    #[test]
    fn wand_treats_alpha_as_part_of_the_difference() {
        let img = two_tone([200, 40, 40, 255], [200, 40, 40, 0], 8);
        assert_eq!(wand_count(&img, 8, (1, 1), &WandOptions::default()), 16);
        let clear = two_tone([200, 40, 40, 0], [10, 90, 200, 0], 8);
        assert_eq!(wand_count(&clear, 8, (1, 1), &WandOptions::default()), 32, "transparent pixels all match");
    }

    #[test]
    fn three_by_three_average_smooths_paper_grain() {
        // A uniform yellow page with +-4 checkerboard grain.
        let (w, h) = (16usize, 4usize);
        let img: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let d: i16 = if (i % w + i / w) % 2 == 0 { 4 } else { -4 };
                let c = |v: i16| (v + d) as u8;
                [c(245), c(205), c(80), 255]
            })
            .collect();
        let point = WandOptions { tolerance: 1.0, ..WandOptions::default() };
        let average = WandOptions { sample: WandSample::Average3x3, ..point };
        let count = |o: &WandOptions| magic_wand_select(&img, w, h, (8, 2), o).iter().filter(|&&b| b).count();
        assert!(count(&point) < 4, "grain fragments a point-sampled selection, got {}", count(&point));
        assert_eq!(count(&average), w * h, "the 3x3 average selects the whole page");
        assert_eq!(wand_sample_color(&img, w, h, (8, 2), WandSample::Point), [249, 209, 84, 255], "the seed sits on a +4 grain cell");
        let avg = wand_sample_color(&img, w, h, (8, 2), WandSample::Average3x3);
        assert!(avg[0].abs_diff(245) <= 1 && avg[1].abs_diff(205) <= 1 && avg[2].abs_diff(80) <= 1, "{avg:?}");
    }

    #[test]
    fn explicit_target_colour_drives_the_selection() {
        let img = two_tone([245, 205, 80, 255], [8, 8, 10, 255], 8);
        let opts = WandOptions { contiguous: false, ..WandOptions::default() };
        // Seeded on the black half but matching yellow: only yellow pixels are chosen.
        let m = magic_wand_select_color(&img, 8, 4, (6, 1), [245, 205, 80, 255], &opts);
        assert_eq!(m.iter().filter(|&&b| b).count(), 16);
        assert!(m[0] && !m[7]);
    }

    /// Pixel distance from `p` to the nearest mask boundary pixel centre (searching 4 px around).
    fn boundary_distance(mask: &[bool], w: usize, h: usize, p: Point) -> f64 {
        let (mx, my) = (p.x - 0.5, p.y - 0.5);
        let on = |x: isize, y: isize| x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h && mask[y as usize * w + x as usize];
        let mut best = f64::MAX;
        for y in (my.floor() as isize - 4)..=(my.ceil() as isize + 4) {
            for x in (mx.floor() as isize - 4)..=(mx.ceil() as isize + 4) {
                let v = on(x, y);
                if [(1, 0), (0, 1), (-1, 0), (0, -1)].iter().any(|&(dx, dy)| on(x + dx, y + dy) != v) {
                    best = best.min((x as f64 - mx).hypot(y as f64 - my));
                }
            }
        }
        best
    }

    #[test]
    fn multi_contour_traces_have_no_stray_segments_or_border_overshoot() {
        use crate::flatten::flatten;
        let (w, h) = (96usize, 80usize);
        let mut state = 12345u64;
        let mut rnd = move || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((state >> 33) as f64) / f64::from(1u32 << 31)
        };
        for trial in 0..60 {
            let mut mask = vec![false; w * h];
            for _ in 0..2 + (rnd() * 6.0) as usize {
                let (cx, cy, r) = (rnd() * w as f64, rnd() * h as f64, 4.0 + rnd() * 20.0);
                let ring = rnd() < 0.5;
                for y in 0..h {
                    for x in 0..w {
                        let d = (x as f64 - cx).hypot(y as f64 - cy);
                        if d <= r && (!ring || d >= r * 0.6) {
                            mask[y * w + x] = true;
                        }
                    }
                }
            }
            for (sigma, smoothing, outer_only) in [(0.0, 0.5, false), (0.0, 0.0, false), (0.8, 0.5, false), (1.5, 1.0, false), (1.0, 0.7, true)] {
                let opts = TraceOptions { blur_sigma: sigma, smoothing, outer_only, min_area_px: 0.0, ..TraceOptions::default() };
                for path in trace_soft_mask(&mask, w, h, &opts) {
                    for pl in flatten(&path, 0.05) {
                        let n = pl.points.len();
                        for i in 0..n {
                            let (a, b) = (pl.points[i], pl.points[(i + 1) % n]);
                            let ctx = format!("trial {trial} sigma {sigma} smoothing {smoothing}: {a:?} -> {b:?}");
                            for p in [a, b] {
                                assert!(p.x >= -1.0 && p.y >= -1.0 && p.x <= w as f64 + 1.0 && p.y <= h as f64 + 1.0, "left the image: {ctx}");
                            }
                            // Blurring legitimately moves contours of thin features, so only the exact
                            // (unblurred) trace is held to the pixel boundary.
                            let d = if sigma == 0.0 { boundary_distance(&mask, w, h, a.midpoint(b)) } else { 0.0 };
                            assert!(d <= 2.0, "stray segment {d:.2} px from any edge: {ctx}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn small_pinholes_fill_while_large_outline_rings_stay_hollow() {
        // A 40x40 black outline ring (3 px thick) with a 34x34 hollow inside (1156 px), a pinhole
        // in its thickness, and an eye-sized 20x20 hole in a solid block.
        let (w, h) = (100usize, 50usize);
        let mut mask = bitmap(w, h, |x, y| {
            let ring = (2..42).contains(&x) && (2..42).contains(&y) && !((5..39).contains(&x) && (5..39).contains(&y));
            let block = (50..90).contains(&x) && (5..45).contains(&y) && !((60..80).contains(&x) && (15..35).contains(&y));
            ring || block
        });
        mask[3 * w + 20] = false; // paper-grain pinhole inside the ring's stroke
        mask[10 * w + 55] = false; // pinhole inside the solid block
        let filled = fill_interior_holes(&mask, w, h, DEFAULT_MAX_HOLE_PIXELS);
        assert!(filled[3 * w + 20] && filled[10 * w + 55], "single-pixel pinholes are filled");
        assert!(!filled[20 * w + 20], "the inside of the outline ring stays a hollow cut-out");
        assert!(!filled[25 * w + 70], "a 400 px eye stays hollow at the default 250 px limit");
        let all = fill_interior_holes(&mask, w, h, usize::MAX);
        assert!(all[20 * w + 20] && all[25 * w + 70], "usize::MAX fills every hole");
        let solid_ring = filled.iter().filter(|&&b| b).count();
        assert_eq!(solid_ring, mask.iter().filter(|&&b| b).count() + 2);
    }

    #[test]
    fn hole_limit_is_inclusive_and_never_fills_the_exterior() {
        let (w, h) = (20usize, 20usize);
        // 3x3 hole (9 px) in a 9x9 block, plus an open notch that reaches the image border.
        let mask = bitmap(w, h, |x, y| (4..13).contains(&x) && (4..13).contains(&y) && !((7..10).contains(&x) && (7..10).contains(&y)) && !(x == 4 && y == 4));
        assert_eq!(fill_interior_holes(&mask, w, h, 9).iter().filter(|&&b| b).count(), 9 * 9 - 1, "9 px hole fits a limit of 9");
        assert_eq!(fill_interior_holes(&mask, w, h, 8).iter().filter(|&&b| b).count(), 9 * 9 - 1 - 9, "limit of 8 leaves it hollow");
        assert!(!fill_interior_holes(&mask, w, h, usize::MAX)[0], "the exterior never fills");
        assert!(fill_interior_holes(&[], 0, 0, 5).is_empty());
    }
    #[test]
    fn shapes_touching_the_border_are_closed_on_the_border() {
        let (w, h) = (30usize, 20usize);
        let mask = bitmap(w, h, |x, y| (5..15).contains(&x) && y < 10);
        let paths = trace_soft_mask(&mask, w, h, &TraceOptions { smoothing: 0.0, min_area_px: 0.0, ..TraceOptions::default() });
        assert_eq!(paths.len(), 1);
        let r = kurbo::Shape::bounding_box(&paths[0]);
        assert!((r.y0 - 0.0).abs() < 1e-9, "top edge sits on the image border, got {}", r.y0);
        assert!((r.x0 - 5.0).abs() < 1e-9 && (r.x1 - 15.0).abs() < 1e-9 && (r.y1 - 10.0).abs() < 1e-9, "{r:?}");
    }
    #[test]
    fn exterior_background_mask_keeps_enclosed_white() {
        // 12x12 white page with a red ring (3..9) that encloses a white 4x4 core (4..8).
        let mut rgba = vec![255u8; 12 * 12 * 4];
        for y in 3..9 {
            for x in 3..9 {
                let inner = (4..8).contains(&x) && (4..8).contains(&y);
                if !inner {
                    let i = (y * 12 + x) * 4;
                    rgba[i..i + 4].copy_from_slice(&[200, 20, 20, 255]);
                }
            }
        }
        let bg = exterior_background_mask(&rgba, 12, 12, 235);
        assert!(bg[0] && bg[11 * 12 + 11]);
        assert!(!bg[5 * 12 + 5], "white enclosed by the ring is not exterior");
        assert!(!bg[3 * 12 + 3], "red is never background");
        assert_eq!(bg.iter().filter(|&&b| b).count(), 144 - 36);

        // A stricter threshold treats off-white as artwork; transparent pixels always count.
        let mut off = vec![240u8; 4 * 4 * 4];
        off.chunks_mut(4).for_each(|p| p[3] = 255);
        assert!(exterior_background_mask(&off, 4, 4, 250).iter().all(|&b| !b));
        off[3] = 0;
        assert!(exterior_background_mask(&off, 4, 4, 250)[0]);
        assert!(exterior_background_mask(&[], 0, 0, 235).is_empty());
    }
}
