//! Crisp vector icons drawn with `egui::Painter`, so they stay sharp at any display scale.
//!
//! Every icon is described in a `-1.0..=1.0` square that is scaled by the icon's half-size.

use egui::{Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2};

use crate::canvas::Tool;
use crate::shell::DockPanel;

/// Small buttons of the Quick-Access bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickIcon {
    Group,
    Ungroup,
    Weld,
    Duplicate,
    Delete,
    LockClosed,
    LockOpen,
}

type Pt = (f32, f32);

struct Pen<'a> {
    painter: &'a Painter,
    center: Pos2,
    scale: f32,
    color: Color32,
    width: f32,
}

impl<'a> Pen<'a> {
    fn new(painter: &'a Painter, center: Pos2, scale: f32, color: Color32) -> Self {
        Self { painter, center, scale, color, width: 1.6 }
    }

    fn pt(&self, (x, y): Pt) -> Pos2 {
        pos2(self.center.x + x * self.scale, self.center.y + y * self.scale)
    }

    fn stroke(&self) -> Stroke {
        Stroke::new(self.width, self.color)
    }

    fn line(&self, a: Pt, b: Pt) {
        self.painter.line_segment([self.pt(a), self.pt(b)], self.stroke());
    }

    fn thick_line(&self, a: Pt, b: Pt, width: f32) {
        self.painter.line_segment([self.pt(a), self.pt(b)], Stroke::new(width, self.color));
    }

    fn poly(&self, pts: &[Pt], closed: bool) {
        let v: Vec<Pos2> = pts.iter().map(|&p| self.pt(p)).collect();
        self.painter.add(if closed { Shape::closed_line(v, self.stroke()) } else { Shape::line(v, self.stroke()) });
    }

    fn rect(&self, (x0, y0): Pt, (x1, y1): Pt) {
        self.painter.rect_stroke(Rect::from_two_pos(self.pt((x0, y0)), self.pt((x1, y1))), 0.0, self.stroke(), StrokeKind::Middle);
    }

    fn rect_filled(&self, (x0, y0): Pt, (x1, y1): Pt, fill: Color32) {
        self.painter.rect_filled(Rect::from_two_pos(self.pt((x0, y0)), self.pt((x1, y1))), 0.0, fill);
    }

    /// A node marker: a small filled square.
    fn node(&self, p: Pt) {
        let h = (self.scale * 0.17).max(1.6);
        self.painter.rect_filled(Rect::from_center_size(self.pt(p), Vec2::splat(h * 2.0)), 0.0, self.color);
    }

    fn dot(&self, p: Pt, r: f32) {
        self.painter.circle_filled(self.pt(p), r * self.scale, self.color);
    }

    fn ellipse_points(c: Pt, rx: f32, ry: f32, n: usize) -> Vec<Pt> {
        (0..n)
            .map(|i| {
                let a = std::f32::consts::TAU * i as f32 / n as f32;
                (c.0 + rx * a.cos(), c.1 + ry * a.sin())
            })
            .collect()
    }

    fn ellipse(&self, c: Pt, rx: f32, ry: f32) {
        self.poly(&Self::ellipse_points(c, rx, ry, 40), true);
    }

    fn dashed_rect(&self, (x0, y0): Pt, (x1, y1): Pt) {
        let pts: Vec<Pos2> = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)].iter().map(|&p| self.pt(p)).collect();
        self.painter.extend(Shape::dashed_line(&pts, self.stroke(), 2.6, 2.2));
    }
}

/// Icon of an on-canvas tool.
pub fn paint_tool(painter: &Painter, center: Pos2, scale: f32, tool: Tool, color: Color32) {
    let p = Pen::new(painter, center, scale, color);
    match tool {
        Tool::Select => p.poly(&[(-0.55, -0.85), (-0.55, 0.65), (-0.18, 0.3), (0.12, 0.9), (0.38, 0.78), (0.1, 0.2), (0.6, 0.2)], true),
        Tool::EditPoints => {
            let (p0, p1, p2, p3) = ((-0.8, 0.7), (-0.5, -0.9), (0.3, 0.9), (0.8, -0.6));
            let curve: Vec<Pt> = (0..=24)
                .map(|i| {
                    let t = i as f32 / 24.0;
                    let u = 1.0 - t;
                    let mix = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
                    (mix(p0.0, p1.0, p2.0, p3.0), mix(p0.1, p1.1, p2.1, p3.1))
                })
                .collect();
            p.poly(&curve, false);
            p.node(p0);
            p.node(p3);
            p.painter.line_segment([p.pt(p0), p.pt(p1)], Stroke::new(1.0, color.gamma_multiply(0.6)));
            p.dot(p1, 0.12);
        }
        Tool::Line => {
            p.line((-0.8, 0.8), (0.8, -0.8));
            p.node((-0.8, 0.8));
            p.node((0.8, -0.8));
        }
        Tool::Rectangle => p.rect((-0.82, -0.6), (0.82, 0.6)),
        Tool::RoundedRect => {
            let r = Rect::from_two_pos(p.pt((-0.82, -0.6)), p.pt((0.82, 0.6)));
            p.painter.rect_stroke(r, 0.38 * scale, p.stroke(), StrokeKind::Middle);
        }
        Tool::Ellipse => p.ellipse((0.0, 0.0), 0.85, 0.62),
        Tool::Polygon => {
            let star: Vec<Pt> = (0..10)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 5.0;
                    let r = if i % 2 == 0 { 0.92 } else { 0.42 };
                    (r * a.cos(), 0.08 + r * a.sin())
                })
                .collect();
            p.poly(&star, true);
        }
        Tool::Pen => {
            p.poly(&[(0.0, 0.9), (-0.5, 0.05), (-0.25, -0.5), (0.25, -0.5), (0.5, 0.05)], true);
            p.line((0.0, 0.9), (0.0, 0.15));
            p.dot((0.0, 0.1), 0.1);
            p.rect((-0.3, -0.88), (0.3, -0.62));
        }
        Tool::StyleEyedropper => {
            p.thick_line((0.42, -0.42), (-0.45, 0.45), 3.0);
            p.line((-0.45, 0.45), (-0.82, 0.82));
            p.dot((0.6, -0.6), 0.24);
            p.line((0.15, -0.72), (0.72, -0.15));
        }
        Tool::Polyline => {
            let pts = [(-0.85, 0.6), (-0.4, -0.6), (0.1, 0.3), (0.85, -0.5)];
            p.poly(&pts, false);
            for pt in pts {
                p.dot(pt, 0.11);
            }
        }
        Tool::Freehand => {
            let wave: Vec<Pt> = (0..=24).map(|i| (-0.9 + 1.8 * i as f32 / 24.0, 0.45 * (i as f32 / 24.0 * 7.0).sin())).collect();
            p.poly(&wave, false);
        }
        Tool::Text => {
            p.line((-0.7, -0.7), (0.7, -0.7));
            p.line((0.0, -0.7), (0.0, 0.8));
            p.line((-0.28, 0.8), (0.28, 0.8));
        }
        Tool::Knife => {
            p.poly(&[(-0.85, 0.85), (-0.05, -0.15), (0.25, 0.15)], true);
            p.thick_line((0.1, 0.0), (0.8, -0.7), 3.2);
        }
        Tool::Eraser => {
            p.poly(&[(-0.85, 0.15), (-0.1, -0.7), (0.85, 0.2), (0.1, 0.9)], true);
            p.line((-0.375, 0.525), (0.375, -0.25));
        }
        Tool::MagicWand => {
            p.thick_line((-0.8, 0.8), (0.15, -0.15), 2.4);
            p.line((0.55, -0.95), (0.55, -0.15));
            p.line((0.15, -0.55), (0.95, -0.55));
            p.dot((0.9, 0.15), 0.08);
            p.dot((-0.1, -0.85), 0.08);
        }
    }
}

/// Icon of a right-dock drawer.
pub fn paint_dock(painter: &Painter, center: Pos2, scale: f32, panel: DockPanel, color: Color32) {
    let p = Pen::new(painter, center, scale, color);
    match panel {
        DockPanel::PageSetup => {
            p.rect((-0.85, -0.85), (0.85, 0.85));
            for t in [-0.28, 0.28] {
                p.line((t, -0.85), (t, 0.85));
                p.line((-0.85, t), (0.85, t));
            }
        }
        DockPanel::Properties => {
            p.rect_filled((-0.85, -0.85), (0.2, 0.2), color.gamma_multiply(0.55));
            p.rect((-0.2, -0.2), (0.85, 0.85));
        }
        DockPanel::ImageEffects => {
            p.rect((-0.85, -0.7), (0.85, 0.7));
            p.poly(&[(-0.85, 0.45), (-0.3, -0.1), (0.1, 0.35), (0.4, 0.05), (0.85, 0.55)], false);
            p.dot((0.4, -0.3), 0.13);
        }
        DockPanel::TraceWand => {
            p.dashed_rect((-0.85, -0.85), (0.85, 0.85));
            p.thick_line((-0.35, 0.4), (0.3, -0.25), 2.2);
            p.line((0.42, -0.6), (0.42, -0.1));
            p.line((0.17, -0.35), (0.67, -0.35));
        }
        DockPanel::Replicate => {
            p.rect((-0.9, 0.0), (0.0, 0.9));
            p.rect((-0.45, -0.45), (0.45, 0.45));
            p.rect((0.0, -0.9), (0.9, 0.0));
        }
        DockPanel::Layers => {
            for y in [-0.5, 0.0, 0.5] {
                p.poly(&[(0.0, y - 0.38), (0.88, y), (0.0, y + 0.38), (-0.88, y)], true);
            }
        }
        DockPanel::ToolOptions => {
            for (y, x) in [(-0.6, -0.3), (0.0, 0.4), (0.6, -0.1)] {
                p.line((-0.85, y), (0.85, y));
                p.dot((x, y), 0.22);
            }
        }
    }
}

/// Icon of a Quick-Access button.
pub fn paint_quick(painter: &Painter, center: Pos2, scale: f32, icon: QuickIcon, color: Color32) {
    let p = Pen::new(painter, center, scale, color);
    match icon {
        QuickIcon::Group => {
            p.dashed_rect((-0.9, -0.9), (0.9, 0.9));
            p.rect((-0.6, -0.6), (0.05, 0.05));
            p.rect((-0.05, -0.05), (0.6, 0.6));
        }
        QuickIcon::Ungroup => {
            p.rect((-0.9, -0.9), (-0.1, -0.1));
            p.rect((0.1, 0.1), (0.9, 0.9));
        }
        QuickIcon::Weld => {
            let circles = [((-0.32, 0.0), 0.62_f32), ((0.32, 0.0), 0.62_f32)];
            for (i, &(c, r)) in circles.iter().enumerate() {
                let (oc, or) = circles[1 - i];
                let n = 48;
                let ring = Pen::ellipse_points(c, r, r, n);
                for k in 0..n {
                    let (a, b) = (ring[k], ring[(k + 1) % n]);
                    let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                    if (mid.0 - oc.0).hypot(mid.1 - oc.1) >= or {
                        p.line(a, b);
                    }
                }
            }
        }
        QuickIcon::Duplicate => {
            p.rect((-0.9, -0.9), (0.25, 0.25));
            p.rect((-0.25, -0.25), (0.9, 0.9));
        }
        QuickIcon::Delete => {
            p.line((-0.8, -0.5), (0.8, -0.5));
            p.poly(&[(-0.25, -0.5), (-0.25, -0.85), (0.25, -0.85), (0.25, -0.5)], false);
            p.poly(&[(-0.6, -0.5), (-0.5, 0.9), (0.5, 0.9), (0.6, -0.5)], false);
            p.line((-0.2, -0.2), (-0.2, 0.6));
            p.line((0.2, -0.2), (0.2, 0.6));
        }
        QuickIcon::LockClosed | QuickIcon::LockOpen => {
            p.rect_filled((-0.6, 0.0), (0.6, 0.85), color);
            let latch = if icon == QuickIcon::LockClosed { (0.35, 0.0) } else { (0.35, -0.3) };
            p.poly(&[(-0.35, 0.0), (-0.35, -0.5), (-0.1, -0.85), (0.1, -0.85), (0.35, -0.5), latch], false);
        }
    }
}

/// A square icon button. `paint` draws the icon centered with a half-size that fits the button.
pub fn icon_button(ui: &mut Ui, size: Vec2, selected: bool, enabled: bool, paint: impl FnOnce(&Painter, Pos2, f32, Color32)) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    if ui.is_rect_visible(rect) {
        let v = ui.visuals();
        let (bg, fg) = if !enabled {
            (Color32::TRANSPARENT, v.weak_text_color().gamma_multiply(0.6))
        } else if selected {
            (v.selection.bg_fill, v.selection.stroke.color)
        } else if resp.hovered() {
            (v.widgets.hovered.weak_bg_fill, v.widgets.hovered.fg_stroke.color)
        } else {
            (Color32::TRANSPARENT, v.widgets.inactive.fg_stroke.color)
        };
        ui.painter().rect_filled(rect, 5.0, bg);
        paint(ui.painter(), rect.center(), rect.width().min(rect.height()) * 0.31, fg);
    }
    resp
}
