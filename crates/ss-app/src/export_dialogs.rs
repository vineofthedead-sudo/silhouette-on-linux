//! Dialogs behind File → Export Image, Export Dimension Sheet and Export Kit Package. They only
//! collect choices; the app runs the export (and the native file dialogs) when one is confirmed.

use std::path::PathBuf;

use ss_doc::{Document, LayerId};
use ss_formats::dimension_sheet::{self, DEFAULT_ROUNDING_STEP_IN, Element, SheetOptions};
use ss_formats::kit::{self, KitKind, KitOptions};
use ss_formats::raster::{Backdrop, DEFAULT_DPI, DEFAULT_JPEG_QUALITY, ImageFormat, RasterOptions};

/// Largest step offered for rounding sizes, inches.
const QUARTER_INCH: f64 = 0.25;
const UI_MIN_DPI: f64 = 72.0;
const UI_MAX_DPI: f64 = 600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Keep the dialog open.
    Open,
    Cancel,
    Export,
    /// Kit package only: choose the output folder.
    PickFolder,
}

pub enum ExportDialog {
    Image(ImageDialog),
    Sheet(SheetDialog),
    Kit(KitDialog),
}

fn dpi_row(ui: &mut egui::Ui, dpi: &mut f64) {
    ui.horizontal(|ui| {
        ui.label("Resolution");
        ui.add(egui::DragValue::new(dpi).speed(1.0).range(UI_MIN_DPI..=UI_MAX_DPI).suffix(" DPI"));
    });
}

fn format_row(ui: &mut egui::Ui, format: &mut ImageFormat, quality: &mut u8) {
    ui.horizontal(|ui| {
        ui.label("Format");
        ui.radio_value(format, ImageFormat::Jpeg, "JPEG");
        ui.radio_value(format, ImageFormat::Png, "PNG");
    });
    if *format == ImageFormat::Jpeg {
        ui.horizontal(|ui| {
            ui.label("Quality");
            ui.add(egui::Slider::new(quality, 50..=100));
        });
    }
}

fn buttons(ui: &mut egui::Ui, confirm: &str, can_confirm: bool) -> Outcome {
    let mut out = Outcome::Open;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ui.add_enabled(can_confirm, egui::Button::new(confirm)).clicked() {
            out = Outcome::Export;
        }
        if ui.button("Cancel").clicked() {
            out = Outcome::Cancel;
        }
    });
    out
}

/// Export Image (JPEG / PNG).
#[derive(Debug, Clone, PartialEq)]
pub struct ImageDialog {
    pub format: ImageFormat,
    pub dpi: f64,
    pub quality: u8,
    pub transparent: bool,
    pub include_background: bool,
}

impl Default for ImageDialog {
    fn default() -> Self {
        Self { format: ImageFormat::Jpeg, dpi: DEFAULT_DPI, quality: DEFAULT_JPEG_QUALITY, transparent: false, include_background: true }
    }
}

impl ImageDialog {
    /// Transparency only exists in PNG; a JPEG is always on white.
    pub fn raster_options(&self) -> RasterOptions {
        let transparent = self.transparent && self.format == ImageFormat::Png;
        RasterOptions { dpi: self.dpi, backdrop: if transparent { Backdrop::Transparent } else { Backdrop::White }, include_background: self.include_background }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, has_background: bool) -> Outcome {
        ui.heading("Export Image");
        format_row(ui, &mut self.format, &mut self.quality);
        dpi_row(ui, &mut self.dpi);
        ui.add_enabled(self.format == ImageFormat::Png, egui::Checkbox::new(&mut self.transparent, "Transparent background"))
            .on_hover_text("PNG only. JPEG is always on white.");
        ui.add_enabled(has_background, egui::Checkbox::new(&mut self.include_background, "Include page background"));
        buttons(ui, "Export…", true)
    }
}

/// One row of the element list in the dimension sheet dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct ElementRow {
    pub element: Element,
    pub include: bool,
}

/// Export Dimension Sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct SheetDialog {
    pub format: ImageFormat,
    pub dpi: f64,
    pub quality: u8,
    pub group_repeats: bool,
    pub group_label: String,
    /// Round sizes to the nearest quarter inch instead of 0.05".
    pub quarter_inch: bool,
    pub layers: Vec<(LayerId, String, bool)>,
    pub elements: Vec<ElementRow>,
}

impl SheetDialog {
    pub fn new(doc: &Document) -> Self {
        let elements = dimension_sheet::collect_elements(doc, &SheetOptions::default()).into_iter().map(|element| ElementRow { element, include: true }).collect();
        let layers = doc.layers.iter().map(|l| (l.id, l.name.clone(), true)).collect();
        Self {
            format: ImageFormat::Jpeg,
            dpi: DEFAULT_DPI,
            quality: DEFAULT_JPEG_QUALITY,
            group_repeats: true,
            group_label: String::new(),
            quarter_inch: false,
            layers,
            elements,
        }
    }

    pub fn step(&self) -> f64 {
        if self.quarter_inch { QUARTER_INCH } else { DEFAULT_ROUNDING_STEP_IN }
    }

    /// Sheet options for the current choices: unchecked layers and elements are left out.
    pub fn options(&self) -> SheetOptions {
        let label = self.group_label.trim();
        SheetOptions {
            group_repeats: self.group_repeats,
            group_label: (!label.is_empty()).then(|| label.to_string()),
            rounding_step_in: self.step(),
            exclude_layers: self.layers.iter().filter(|l| !l.2).map(|l| l.0).collect(),
            exclude_objects: self.elements.iter().filter(|e| !e.include).map(|e| e.element.id).collect(),
            ..SheetOptions::default()
        }
    }

    /// Elements that will appear on the sheet.
    pub fn included(&self) -> usize {
        let opts = self.options();
        self.elements.iter().filter(|e| !opts.exclude_objects.contains(&e.element.id) && !opts.exclude_layers.contains(&e.element.layer)).count()
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Outcome {
        ui.heading("Export Dimension Sheet");
        ui.set_max_width(420.0);
        format_row(ui, &mut self.format, &mut self.quality);
        dpi_row(ui, &mut self.dpi);
        ui.checkbox(&mut self.group_repeats, "Group identical pieces").on_hover_text("Show repeats once, such as 5\"X5\" ALL 4 PIECES");
        ui.add_enabled_ui(self.group_repeats, |ui| {
            ui.horizontal(|ui| {
                ui.label("Group name");
                ui.add(egui::TextEdit::singleline(&mut self.group_label).hint_text("PIECES").desired_width(160.0));
            });
        });
        ui.checkbox(&mut self.quarter_inch, "Round sizes to ¼ inch").on_hover_text("Off: sizes snap to 0.05 inch");
        if self.layers.len() > 1 {
            ui.separator();
            ui.label("Layers");
            for (_, name, on) in &mut self.layers {
                ui.checkbox(on, name.as_str());
            }
        }
        ui.separator();
        ui.label("Elements");
        let step = self.step();
        let excluded: Vec<LayerId> = self.layers.iter().filter(|l| !l.2).map(|l| l.0).collect();
        egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
            for row in &mut self.elements {
                let off = excluded.contains(&row.element.layer);
                ui.add_enabled(!off, egui::Checkbox::new(&mut row.include, format!("{}  ({})", row.element.name, row.element.dimensions(step))));
            }
        });
        let n = self.included();
        ui.weak(format!("{n} element{} on the sheet", if n == 1 { "" } else { "s" }));
        buttons(ui, "Export…", n > 0)
    }
}

/// Export Kit Package.
#[derive(Debug, Clone, PartialEq)]
pub struct KitDialog {
    pub name: String,
    pub dir: Option<PathBuf>,
    pub kind: KitKind,
    pub dpi: f64,
    pub group_repeats: bool,
    pub group_label: String,
}

impl KitDialog {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), dir: None, kind: KitKind::Kit, dpi: DEFAULT_DPI, group_repeats: true, group_label: String::new() }
    }

    pub fn options(&self) -> KitOptions {
        let mut o = KitOptions::new(self.name.clone(), self.kind);
        o.dpi = self.dpi;
        let label = self.group_label.trim();
        o.sheet.group_repeats = self.group_repeats;
        o.sheet.group_label = (!label.is_empty()).then(|| label.to_string());
        o
    }

    pub fn file_names(&self) -> Vec<String> {
        kit::file_names(&self.name, self.kind)
    }

    pub fn can_export(&self) -> bool {
        self.dir.is_some() && !self.name.trim().is_empty()
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Outcome {
        ui.heading("Export Kit Package");
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(220.0));
        });
        ui.horizontal(|ui| {
            ui.label("Type");
            ui.radio_value(&mut self.kind, KitKind::Kit, "Kit");
            ui.radio_value(&mut self.kind, KitKind::Paper, "Paper");
        });
        dpi_row(ui, &mut self.dpi);
        ui.add_enabled_ui(self.kind == KitKind::Kit, |ui| {
            ui.checkbox(&mut self.group_repeats, "Group identical pieces on the dimension sheet");
            ui.horizontal(|ui| {
                ui.label("Group name");
                ui.add_enabled(self.group_repeats, egui::TextEdit::singleline(&mut self.group_label).hint_text("PIECES").desired_width(160.0));
            });
        });
        let mut out = Outcome::Open;
        ui.horizontal(|ui| {
            if ui.button("Choose folder…").clicked() {
                out = Outcome::PickFolder;
            }
            match &self.dir {
                Some(d) => ui.label(d.display().to_string()),
                None => ui.weak("No folder chosen"),
            };
        });
        ui.separator();
        for f in self.file_names() {
            ui.weak(f);
        }
        match buttons(ui, "Export", self.can_export()) {
            Outcome::Open => out,
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_doc::{Layer, Object, Rgba, Style};
    use ss_geom::{Rect, Shape as _};

    fn doc() -> Document {
        let mut doc = Document::default();
        let l = doc.default_layer();
        let overlay = Layer::new("Overlay");
        let overlay_id = overlay.id;
        doc.layers.push(overlay);
        for (i, layer) in [l, l, overlay_id].into_iter().enumerate() {
            let mut o = Object::path(format!("Piece {i}"), layer, Rect::new(0.0, 0.0, 127.0, 127.0).to_path(0.0));
            o.style = Style::paper(Rgba::BLACK);
            doc.objects.push(o);
        }
        doc
    }

    #[test]
    fn image_dialog_defaults_and_transparency_only_for_png() {
        let mut d = ImageDialog::default();
        assert_eq!((d.format, d.dpi, d.quality), (ImageFormat::Jpeg, 150.0, 92));
        d.transparent = true;
        assert_eq!(d.raster_options().backdrop, Backdrop::White, "JPEG is always on white");
        d.format = ImageFormat::Png;
        assert_eq!(d.raster_options().backdrop, Backdrop::Transparent);
        d.include_background = false;
        assert!(!d.raster_options().include_background);
    }

    #[test]
    fn sheet_dialog_lists_every_element_and_unchecking_layers_or_elements_excludes_them() {
        let doc = doc();
        let mut d = SheetDialog::new(&doc);
        assert_eq!(d.elements.len(), 3);
        assert_eq!(d.included(), 3);
        assert!(d.group_repeats, "grouping starts on");
        assert_eq!(d.step(), 0.05);
        assert_eq!(d.elements[0].element.dimensions(d.step()), "5\"X5\"");

        d.layers[1].2 = false;
        assert_eq!(d.included(), 2, "the overlay layer is switched off");
        assert_eq!(d.options().exclude_layers, vec![doc.layers[1].id]);
        d.elements[0].include = false;
        assert_eq!(d.included(), 1);
        assert_eq!(d.options().exclude_objects, vec![d.elements[0].element.id]);
        let sheet_elements = dimension_sheet::collect_elements(&doc, &d.options());
        assert_eq!(sheet_elements.len(), 1);
        assert_eq!(sheet_elements[0].name, "Piece 1");
    }

    #[test]
    fn sheet_dialog_group_name_and_rounding_flow_into_the_options() {
        let mut d = SheetDialog::new(&doc());
        assert_eq!(d.options().group_label, None);
        d.group_label = "  hearts ".into();
        d.quarter_inch = true;
        d.group_repeats = false;
        let o = d.options();
        assert_eq!((o.group_label.as_deref(), o.rounding_step_in, o.group_repeats), (Some("hearts"), 0.25, false));
    }

    #[test]
    fn kit_dialog_needs_a_folder_and_a_name_and_previews_the_file_names() {
        let mut d = KitDialog::new("Spring Hearts");
        assert!(!d.can_export(), "no folder yet");
        d.dir = Some(PathBuf::from("/tmp/out"));
        assert!(d.can_export());
        assert_eq!(d.file_names(), ["Spring Hearts_Kit.svg", "Spring Hearts_Kit.jpg", "Spring Hearts_Dimensions.jpg"]);
        d.kind = KitKind::Paper;
        assert_eq!(d.file_names(), ["Spring Hearts_Paper.svg", "Spring Hearts_Paper.jpg"]);
        d.name = "  ".into();
        assert!(!d.can_export());
        d.name = "x".into();
        d.group_label = "hearts".into();
        let o = d.options();
        assert_eq!((o.kind, o.dpi, o.sheet.group_label.as_deref()), (KitKind::Paper, 150.0, Some("hearts")));
    }
}
