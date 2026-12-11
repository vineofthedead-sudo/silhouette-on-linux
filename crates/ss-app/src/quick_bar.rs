//! The slim Quick-Access bar under the document tabs: size, colors and common object actions for
//! a selection, or zoom and mat information when nothing is selected.

use egui::{Color32, Popup, Sense, Stroke, StrokeKind, Ui, vec2};
use ss_config::{Settings, Units};
use ss_doc::{CuttingMat, Editor, Rgba};
use ss_geom::Rect;

use crate::app::{Action, units};
use crate::canvas::color32;
use crate::icons::{self, QuickIcon};
use crate::panels::{self, Draft};

const BUTTON: f32 = 26.0;

/// Where the bar reads and writes its state.
pub struct QuickBar<'a> {
    pub editor: &'a mut Editor,
    /// Selection bounding box in page mm.
    pub bounds: Option<Rect>,
    pub settings: &'a Settings,
    pub mat: CuttingMat,
    /// Zoom as a percentage of actual size.
    pub zoom_percent: f32,
    pub lock_aspect: &'a mut bool,
}

enum Pick {
    NoFill,
    Color(Rgba),
}

fn action_button(ui: &mut Ui, icon: QuickIcon, tip: &str, enabled: bool) -> bool {
    icons::icon_button(ui, vec2(BUTTON, BUTTON), false, enabled, |p, c, s, col| icons::paint_quick(p, c, s, icon, col))
        .on_hover_text(tip)
        .clicked()
}

/// A color chip that opens a palette. `current` is `None` for mixed colors, `Some(None)` for no color.
fn color_chip(ui: &mut Ui, label: &str, current: Option<Option<Rgba>>, allow_none: bool) -> Option<Pick> {
    ui.weak(label);
    let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 18.0), Sense::click());
    let painter = ui.painter();
    match current {
        Some(Some(c)) => {
            painter.rect_filled(rect, 3.0, color32(c));
        }
        Some(None) => {
            painter.rect_filled(rect, 3.0, Color32::WHITE);
            painter.line_segment([rect.left_bottom(), rect.right_top()], Stroke::new(1.5, Color32::from_rgb(0xd0, 0x20, 0x20)));
        }
        None => {
            painter.rect_filled(rect, 3.0, Color32::from_gray(150));
        }
    }
    painter.rect_stroke(rect, 3.0, Stroke::new(1.0, ui.visuals().widgets.inactive.fg_stroke.color), StrokeKind::Outside);
    let resp = resp.on_hover_text(format!("{label} color"));
    let mut picked = None;
    Popup::menu(&resp).show(|ui| {
        ui.set_max_width(150.0);
        if allow_none && ui.selectable_label(current == Some(None), "No fill").clicked() {
            picked = Some(Pick::NoFill);
            ui.close();
        }
        if let Some(c) = panels::swatches(ui, current.flatten()) {
            picked = Some(Pick::Color(c));
            ui.close();
        }
    });
    picked
}

impl QuickBar<'_> {
    pub fn show(self, ui: &mut Ui, actions: &mut Vec<Action>, status: &mut String) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            match self.bounds.filter(|_| !self.editor.selection.is_empty()) {
                Some(b) => self.selection_controls(ui, b, actions, status),
                None => self.workspace_controls(ui, actions),
            }
        });
    }

    fn selection_controls(self, ui: &mut Ui, b: Rect, actions: &mut Vec<Action>, status: &mut String) {
        let Self { editor, settings, lock_aspect, .. } = self;
        let (f, unit) = units(settings.units);
        let decimals = if settings.units == Units::Inch { 3 } else { 2 };
        let step = if settings.units == Units::Inch { 0.01 } else { 0.1 };
        let suffix = format!(" {unit}");

        let mut draft = Draft::new(ui, "quick-size", [b.width() * f, b.height() * f]);
        ui.label("W");
        draft.field(ui, 0, step, &suffix, decimals);
        ui.label("H");
        draft.field(ui, 1, step, &suffix, decimals);
        if let Some(v) = draft.finish(ui) {
            panels::resize_selection(editor, b, v[0] / f, v[1] / f, *lock_aspect, status);
        }
        let (icon, tip) = if *lock_aspect {
            (QuickIcon::LockClosed, "Proportions locked: changing W or H scales both")
        } else {
            (QuickIcon::LockOpen, "Proportions unlocked")
        };
        if icons::icon_button(ui, vec2(BUTTON, BUTTON), false, true, |p, c, s, col| icons::paint_quick(p, c, s, icon, col))
            .on_hover_text(tip)
            .clicked()
        {
            *lock_aspect = !*lock_aspect;
        }
        ui.separator();

        let selected = editor.selected();
        let stroke = selected.first().map(|o| o.style.stroke).filter(|c| selected.iter().all(|o| o.style.stroke == *c));
        let fill = selected.first().map(|o| o.style.fill).filter(|c| selected.iter().all(|o| o.style.fill == *c));
        drop(selected);
        if let Some(pick) = color_chip(ui, "Fill", fill, true) {
            let value = match pick {
                Pick::NoFill => None,
                Pick::Color(c) => Some(c),
            };
            panels::report(status, editor.set_style(|s| s.fill = value));
        }
        if let Some(Pick::Color(c)) = color_chip(ui, "Line", stroke.map(Some), false) {
            panels::report(status, editor.set_style(|s| s.stroke = c));
        }
        ui.separator();

        let many = editor.selection.len() >= 2;
        for (icon, tip, action, enabled) in [
            (QuickIcon::Group, "Group (Ctrl+G)", Action::Group, many),
            (QuickIcon::Ungroup, "Ungroup (Ctrl+Shift+G)", Action::Ungroup, true),
            (QuickIcon::Weld, "Weld the selected shapes into one", Action::Weld, many),
            (QuickIcon::Duplicate, "Duplicate (Ctrl+D)", Action::Duplicate, true),
            (QuickIcon::Delete, "Delete (Del)", Action::Delete, true),
        ] {
            if action_button(ui, icon, tip, enabled) {
                actions.push(action);
            }
        }
    }

    fn workspace_controls(self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let (f, unit) = units(self.settings.units);
        let decimals = if self.settings.units == Units::Inch { 2 } else { 1 };
        if ui.small_button("−").on_hover_text("Zoom out (Ctrl+−)").clicked() {
            actions.push(Action::ZoomOut);
        }
        ui.label(format!("{:.0} %", self.zoom_percent));
        if ui.small_button("+").on_hover_text("Zoom in (Ctrl+=)").clicked() {
            actions.push(Action::ZoomIn);
        }
        if ui.small_button("Fit").on_hover_text("Center and fit the page in the window (Ctrl+0)").clicked() {
            actions.push(Action::ZoomPage);
        }
        if ui.small_button("100%").on_hover_text("Actual size (Ctrl+1)").clicked() {
            actions.push(Action::ZoomActual);
        }
        ui.separator();
        let page = &self.editor.doc.page;
        let mat = if self.mat == CuttingMat::None { "No mat".to_owned() } else { self.mat.label().to_owned() };
        ui.label(format!("Mat: {mat}"));
        ui.weak(format!("Page {:.decimals$} × {:.decimals$} {unit}", page.width_mm * f, page.height_mm * f));
    }
}
