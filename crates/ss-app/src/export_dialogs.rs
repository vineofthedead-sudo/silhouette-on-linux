//! Dialogs behind File → Export Image, Export Dimension Sheet and Export Kit Package. They only
//! collect choices; the app runs the export (and the native file dialogs) when one is confirmed.

use std::collections::HashSet;
use std::path::PathBuf;

use ss_doc::{Document, LayerId, ObjectId};
use ss_formats::bounds::ExportBounds;
use ss_formats::dimension_sheet::{self, DEFAULT_MIN_PIECE_IN, DEFAULT_ROUNDING_STEP_IN, Element, SheetOptions};
use ss_formats::kit::{self, KitKind, KitOptions};
use ss_formats::raster::{Backdrop, DEFAULT_DPI, DEFAULT_JPEG_QUALITY, ImageFormat, RasterOptions};

/// Rounding steps offered for dimension labels, inches.
const ROUNDING_STEPS: [(f64, &str); 3] = [(0.25, "¼\""), (0.1, "0.1\""), (0.05, "0.05\"")];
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
    Sheet(Box<SheetDialog>),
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

/// Which part of the design plane the picture covers.
fn bounds_row(ui: &mut egui::Ui, all_objects: &mut bool) {
    ui.horizontal(|ui| {
        ui.label("Area");
        ui.radio_value(all_objects, false, "Mat / Page")
            .on_hover_text("Exactly the cutting mat. Pieces parked off the mat are not shown.");
        ui.radio_value(all_objects, true, "All objects (fit content)")
            .on_hover_text("Grow the picture to include every visible object, such as colors parked beside the mat.");
    });
}

fn bounds_for(all_objects: bool) -> ExportBounds {
    if all_objects { ExportBounds::all_objects() } else { ExportBounds::MatPage }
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
    /// Fit every object instead of cropping to the mat.
    pub all_objects: bool,
}

impl Default for ImageDialog {
    fn default() -> Self {
        Self { format: ImageFormat::Jpeg, dpi: DEFAULT_DPI, quality: DEFAULT_JPEG_QUALITY, transparent: false, include_background: true, all_objects: false }
    }
}

impl ImageDialog {
    /// Transparency only exists in PNG; a JPEG is always on white.
    pub fn raster_options(&self) -> RasterOptions {
        let transparent = self.transparent && self.format == ImageFormat::Png;
        RasterOptions {
            dpi: self.dpi,
            backdrop: if transparent { Backdrop::Transparent } else { Backdrop::White },
            include_background: self.include_background,
            bounds: bounds_for(self.all_objects),
            ..RasterOptions::default()
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, has_background: bool) -> Outcome {
        ui.heading("Export Image");
        format_row(ui, &mut self.format, &mut self.quality);
        dpi_row(ui, &mut self.dpi);
        bounds_row(ui, &mut self.all_objects);
        ui.add_enabled(self.format == ImageFormat::Png, egui::Checkbox::new(&mut self.transparent, "Transparent background"))
            .on_hover_text("PNG only. JPEG is always on white.");
        ui.add_enabled(has_background, egui::Checkbox::new(&mut self.include_background, "Include page background"));
        buttons(ui, "Export…", true)
    }
}

/// Export Dimension Sheet.
#[derive(Debug, Clone, PartialEq)]
pub struct SheetDialog {
    pub format: ImageFormat,
    pub dpi: f64,
    pub quality: u8,
    pub group_repeats: bool,
    pub group_label: String,
    /// Round sizes to a multiple of this many inches.
    pub step_in: f64,
    /// Skip pieces whose longest side is under this many inches.
    pub min_piece_in: f64,
    /// Leave placed pictures (reference screenshots) off the sheet.
    pub exclude_images: bool,
    /// Objects that were selected on the canvas when the dialog opened.
    pub selection: Vec<ObjectId>,
    /// Measure only `selection`.
    pub selection_only: bool,
    pub layers: Vec<(LayerId, String, bool)>,
    /// Elements the current filters list, in drawing order.
    pub elements: Vec<Element>,
    /// Elements the user unchecked.
    pub unchecked: HashSet<ObjectId>,
    doc: Document,
    listed_for: (u64, u64, bool, bool),
}

impl SheetDialog {
    /// `selection` is the canvas selection; when it is not empty the dialog starts in
    /// selection-only mode.
    pub fn new(doc: &Document, selection: &[ObjectId]) -> Self {
        let mut d = Self {
            format: ImageFormat::Jpeg,
            dpi: DEFAULT_DPI,
            quality: DEFAULT_JPEG_QUALITY,
            group_repeats: true,
            group_label: String::new(),
            step_in: DEFAULT_ROUNDING_STEP_IN,
            min_piece_in: DEFAULT_MIN_PIECE_IN,
            exclude_images: true,
            selection: selection.to_vec(),
            selection_only: !selection.is_empty(),
            layers: doc.layers.iter().map(|l| (l.id, l.name.clone(), true)).collect(),
            elements: Vec::new(),
            unchecked: HashSet::new(),
            doc: doc.clone(),
            listed_for: (0, 0, false, false),
        };
        d.refresh(true);
        d
    }

    /// Filters only; the layer and per-element checkboxes are layered on top by [`Self::options`].
    fn filter_options(&self) -> SheetOptions {
        SheetOptions {
            rounding_step_in: self.step_in,
            min_piece_in: self.min_piece_in,
            include_images: !self.exclude_images,
            only_objects: (self.selection_only && !self.selection.is_empty()).then(|| self.selection.clone()),
            ..SheetOptions::default()
        }
    }

    /// Re-lists the elements when a filter changed (or `force`).
    fn refresh(&mut self, force: bool) {
        let key = (self.step_in.to_bits(), self.min_piece_in.to_bits(), self.exclude_images, self.selection_only);
        if force || key != self.listed_for {
            self.listed_for = key;
            self.elements = dimension_sheet::collect_elements(&self.doc, &self.filter_options());
        }
    }

    /// Sheet options for the current choices: unchecked layers and elements are left out.
    pub fn options(&self) -> SheetOptions {
        let label = self.group_label.trim();
        SheetOptions {
            group_repeats: self.group_repeats,
            group_label: (!label.is_empty()).then(|| label.to_string()),
            exclude_layers: self.layers.iter().filter(|l| !l.2).map(|l| l.0).collect(),
            exclude_objects: self.unchecked.iter().copied().collect(),
            ..self.filter_options()
        }
    }

    fn layer_on(&self, id: LayerId) -> bool {
        self.layers.iter().find(|l| l.0 == id).is_none_or(|l| l.2)
    }

    /// Elements that will appear on the sheet.
    pub fn included(&self) -> usize {
        self.elements.iter().filter(|e| !self.unchecked.contains(&e.id) && self.layer_on(e.layer)).count()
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
        ui.horizontal_wrapped(|ui| {
            ui.label("Round sizes to");
            for (step, label) in ROUNDING_STEPS {
                ui.radio_value(&mut self.step_in, step, label);
            }
        });
        ui.horizontal(|ui| {
            ui.label("Min piece size (in)");
            ui.add(egui::DragValue::new(&mut self.min_piece_in).speed(0.05).range(0.0..=24.0).fixed_decimals(2))
                .on_hover_text("Pieces whose longest side is shorter than this, such as pattern dots and specks, are left off");
        });
        ui.checkbox(&mut self.exclude_images, "Exclude placed images").on_hover_text("Reference pictures parked in the design are not cut pieces");
        let has_selection = !self.selection.is_empty();
        ui.add_enabled(has_selection, egui::Checkbox::new(&mut self.selection_only, "Export selected objects only"))
            .on_hover_text(if has_selection { "Measure only the objects selected on the canvas" } else { "Select objects on the canvas first" });
        self.refresh(false);
        if self.layers.len() > 1 {
            ui.separator();
            ui.label("Layers");
            for (_, name, on) in &mut self.layers {
                ui.checkbox(on, name.as_str());
            }
        }
        ui.separator();
        ui.label("Elements");
        let step = self.step_in;
        let excluded: Vec<LayerId> = self.layers.iter().filter(|l| !l.2).map(|l| l.0).collect();
        egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
            for e in &self.elements {
                let off = excluded.contains(&e.layer);
                let mut on = !self.unchecked.contains(&e.id);
                if ui.add_enabled(!off, egui::Checkbox::new(&mut on, format!("{}  ({})", e.name, e.dimensions(step)))).changed() {
                    if on {
                        self.unchecked.remove(&e.id);
                    } else {
                        self.unchecked.insert(e.id);
                    }
                }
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
    /// SVG and preview cover every object (a kit's default) instead of the mat (a paper pack's).
    pub all_objects: bool,
}

impl KitDialog {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            dir: None,
            kind: KitKind::Kit,
            dpi: DEFAULT_DPI,
            group_repeats: true,
            group_label: String::new(),
            all_objects: ExportBounds::default_for(KitKind::Kit) != ExportBounds::MatPage,
        }
    }

    /// Switches between Kit and Paper, which also resets the area to that type's default.
    pub fn set_kind(&mut self, kind: KitKind) {
        if self.kind != kind {
            self.kind = kind;
            self.all_objects = ExportBounds::default_for(kind) != ExportBounds::MatPage;
        }
    }

    pub fn options(&self) -> KitOptions {
        let mut o = KitOptions::new(self.name.clone(), self.kind);
        o.dpi = self.dpi;
        let label = self.group_label.trim();
        o.sheet.group_repeats = self.group_repeats;
        o.sheet.group_label = (!label.is_empty()).then(|| label.to_string());
        o.bounds = bounds_for(self.all_objects);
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
            let mut kind = self.kind;
            ui.radio_value(&mut kind, KitKind::Kit, "Kit");
            ui.radio_value(&mut kind, KitKind::Paper, "Paper");
            self.set_kind(kind);
        });
        dpi_row(ui, &mut self.dpi);
        bounds_row(ui, &mut self.all_objects);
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
        assert_eq!(d.raster_options().bounds, ExportBounds::MatPage, "the mat is the default area");
        d.all_objects = true;
        assert_eq!(d.raster_options().bounds, ExportBounds::all_objects());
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
        let mut d = SheetDialog::new(&doc, &[]);
        assert_eq!(d.elements.len(), 3);
        assert_eq!(d.included(), 3);
        assert!(d.group_repeats, "grouping starts on");
        assert_eq!(d.step_in, 0.25, "sizes snap to quarter inches by default");
        assert_eq!(d.elements[0].dimensions(d.step_in), "5\"X5\"");

        d.layers[1].2 = false;
        assert_eq!(d.included(), 2, "the overlay layer is switched off");
        assert_eq!(d.options().exclude_layers, vec![doc.layers[1].id]);
        let first = d.elements[0].id;
        d.unchecked.insert(first);
        assert_eq!(d.included(), 1);
        assert_eq!(d.options().exclude_objects, vec![first]);
        let sheet_elements = dimension_sheet::collect_elements(&doc, &d.options());
        assert_eq!(sheet_elements.len(), 1);
        assert_eq!(sheet_elements[0].name, "Piece 1");
    }

    #[test]
    fn sheet_dialog_group_name_and_rounding_flow_into_the_options() {
        let mut d = SheetDialog::new(&doc(), &[]);
        assert_eq!(d.options().group_label, None);
        assert_eq!((d.options().rounding_step_in, d.options().min_piece_in, d.options().include_images), (0.25, 0.5, false));
        d.group_label = "  hearts ".into();
        d.step_in = 0.1;
        d.group_repeats = false;
        let o = d.options();
        assert_eq!((o.group_label.as_deref(), o.rounding_step_in, o.group_repeats), (Some("hearts"), 0.1, false));
    }

    /// The test document plus a 0.3 in dot and a placed screenshot.
    fn doc_with_dots_and_picture() -> (Document, ObjectId) {
        use image::ImageEncoder as _;
        let mut doc = doc();
        let l = doc.default_layer();
        let mut dot = Object::path("Dot", l, Rect::new(0.0, 0.0, 7.62, 7.62).to_path(0.0));
        dot.style = Style::paper(Rgba::BLACK);
        doc.objects.push(dot);
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(&[0, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8).unwrap();
        let pic = Object::image("Screenshot", l, ss_doc::ImageData::from_png(png, Rect::new(0.0, 0.0, 200.0, 100.0)).unwrap());
        let id = pic.id;
        doc.objects.push(pic);
        (doc, id)
    }

    #[test]
    fn sheet_dialog_filters_specks_and_pictures_and_follows_its_controls() {
        let (doc, pic) = doc_with_dots_and_picture();
        let mut d = SheetDialog::new(&doc, &[]);
        assert!(d.exclude_images, "pictures are excluded by default");
        assert_eq!(d.min_piece_in, 0.5);
        assert_eq!(d.elements.len(), 3, "no dot, no picture");

        d.min_piece_in = 0.0;
        d.refresh(false);
        assert_eq!(d.elements.len(), 4, "the dot is listed once the minimum is lowered");

        d.exclude_images = false;
        d.refresh(false);
        assert_eq!(d.elements.len(), 5);
        assert!(d.elements.iter().any(|e| e.id == pic));
        assert!(d.options().include_images);
    }

    #[test]
    fn sheet_dialog_starts_in_selection_only_mode_when_objects_are_selected() {
        let doc = doc();
        let none = SheetDialog::new(&doc, &[]);
        assert!(!none.selection_only);
        assert_eq!(none.options().only_objects, None);

        let picked = [doc.objects[1].id];
        let mut d = SheetDialog::new(&doc, &picked);
        assert!(d.selection_only, "checked automatically when something is selected");
        assert_eq!(d.options().only_objects, Some(picked.to_vec()));
        assert_eq!(d.elements.len(), 1);
        assert_eq!(d.elements[0].name, "Piece 1");
        assert_eq!(d.included(), 1);

        d.selection_only = false;
        d.refresh(false);
        assert_eq!(d.elements.len(), 3);
        assert_eq!(d.options().only_objects, None);
        let sheet = dimension_sheet::collect_elements(&doc, &SheetDialog::new(&doc, &picked).options());
        assert_eq!(sheet.len(), 1);
    }

    #[test]
    fn dialog_widgets_render_without_panicking() {
        let (doc, _) = doc_with_dots_and_picture();
        let mut sheet = SheetDialog::new(&doc, &[doc.objects[0].id]);
        let mut image = ImageDialog::default();
        let mut kit = KitDialog::new("Fox");
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                assert_eq!(sheet.ui(ui), Outcome::Open);
                assert_eq!(image.ui(ui, true), Outcome::Open);
                assert_eq!(kit.ui(ui), Outcome::Open);
            });
            out.drop_without_applying_deltas();
        }
    }

    #[test]
    fn kit_dialog_needs_a_folder_and_a_name_and_previews_the_file_names() {
        let mut d = KitDialog::new("Spring Hearts");
        assert!(!d.can_export(), "no folder yet");
        d.dir = Some(PathBuf::from("/tmp/out"));
        assert!(d.can_export());
        assert_eq!(d.file_names(), ["Spring Hearts_Kit.svg", "Spring Hearts_Kit.jpg", "Spring Hearts_Dimensions.jpg"]);
        assert_eq!(d.options().bounds, ExportBounds::all_objects(), "a kit fits every object by default");
        d.set_kind(KitKind::Paper);
        assert_eq!(d.options().bounds, ExportBounds::MatPage, "a paper pack keeps the mat");
        assert_eq!(d.file_names(), ["Spring Hearts_Paper.svg", "Spring Hearts_Paper.jpg"]);
        d.all_objects = true;
        assert_eq!(d.options().bounds, ExportBounds::all_objects(), "the user can still choose all objects");
        d.set_kind(KitKind::Kit);
        d.set_kind(KitKind::Paper);
        d.name = "  ".into();
        assert!(!d.can_export());
        d.name = "x".into();
        d.group_label = "hearts".into();
        let o = d.options();
        assert_eq!((o.kind, o.dpi, o.sheet.group_label.as_deref()), (KitKind::Paper, 150.0, Some("hearts")));
    }
}
