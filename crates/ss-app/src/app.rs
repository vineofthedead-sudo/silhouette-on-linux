//! Application state, menus, shortcuts and file handling.

use std::path::{Path, PathBuf};

use egui::{Key, KeyboardShortcut, Modifiers, ViewportCommand};
use ss_config::{AppPaths, Settings, Theme, Units};
use ss_doc::{Align, CutAction, Document, ImageData, Object, ObjectId, ObjectKind, Page, TextData, ToolState};
use ss_geom::{Affine, Point, Vec2};
use ss_geom::offset::Join;

use crate::canvas::{ACTUAL_SIZE_ZOOM, Canvas, Tool, tool_key};
use crate::export_dialogs::{ExportDialog, ImageDialog, KitDialog, Outcome, SheetDialog};
use crate::icons;
use crate::mock_send::MockSendPanel;
use crate::panels;
use crate::quick_bar::QuickBar;
use crate::shell::{DockPanel, ShellState, WorkMode, tool_options_available};
use crate::trace_panel::TracePanel;
use crate::workspace::{CloseStep, DocumentTab, NEW_MAT_MEDIA, TabId, Workspace};

const OPEN_EXTENSIONS: &[&str] = &["studio3", "studio", "svg", "svgz", "dxf", "craft", "ssrs"];
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg"];
/// Pixel density assumed for placed images, which carry no reliable physical size.
const IMAGE_DPI: f64 = 96.0;
const PASTE_OFFSET_MM: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// New tab with the default media from the settings.
    New,
    /// New 12 × 12 in mat in a new tab.
    NewMat,
    CloseActiveTab,
    CloseTab(TabId),
    SwitchTab(usize),
    Open,
    OpenRecent(usize),
    Import,
    Save,
    SaveAs,
    ExportSvg,
    ExportDxf,
    ExportCraft,
    /// File → Export Image (JPEG / PNG)…
    ExportImage,
    ExportSheet,
    ExportKit,
    PlaceImage,
    SetBackground,
    ClearBackground,
    Quit,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Duplicate,
    Delete,
    SelectAll,
    SelectNone,
    Group,
    Ungroup,
    MakeCompound,
    ReleaseCompound,
    Weld,
    Subtract,
    Intersect,
    OffsetDialog,
    GroupByColor,
    ConvertTextToPaths,
    /// Opens the text dialog for a new text object with its top-left corner at (x, y) mm.
    NewText(f64, f64),
    EditText,
    FlipH,
    FlipV,
    Rotate(f64),
    Align(Align),
    Distribute(bool),
    Reorder { front: bool, all: bool },
    SetCut(CutAction),
    ZoomPage,
    ZoomSelection,
    ZoomActual,
    ZoomIn,
    ZoomOut,
    Nudge(f64, f64),
    SetTool(Tool),
    /// Switches between the Design and Send workflow tabs.
    SetMode(WorkMode),
    About,
}

#[derive(Debug, Clone, Copy)]
enum CloseAnswer {
    Save,
    Discard,
    Cancel,
}

struct OffsetDialog {
    distance: f64,
    join: Join,
}

struct TextDialog {
    /// The text object being edited, or `None` for a new one.
    target: Option<ObjectId>,
    at: Point,
    data: TextData,
    error: Option<String>,
}

pub struct StudioApp {
    paths: Option<AppPaths>,
    settings: Settings,
    ws: Workspace,
    last_active: TabId,
    canvas: Canvas,
    tool_state: ToolState,
    send: MockSendPanel,
    trace: TracePanel,
    status: String,
    allow_close: bool,
    offset: Option<OffsetDialog>,
    text: Option<TextDialog>,
    /// Loaded on first use; scanning the system fonts takes a moment.
    fonts: Option<(ss_text::FontLibrary, Vec<String>)>,
    last_text: TextData,
    about: bool,
    /// Open Export Image / Dimension Sheet / Kit Package dialog.
    export_dialog: Option<ExportDialog>,
    last_title: String,
    /// Workflow mode and the open right-dock drawer; never part of the document.
    shell: ShellState,
    /// Keep proportions when the Quick-Access W/H fields change the size.
    lock_aspect: bool,
}

fn shortcut(m: Modifiers, k: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(m, k)
}

fn shortcuts() -> Vec<(KeyboardShortcut, Action)> {
    let c = Modifiers::COMMAND;
    let cs = Modifiers::COMMAND | Modifiers::SHIFT;
    vec![
        (shortcut(cs, Key::Z), Action::Redo),
        (shortcut(c, Key::Z), Action::Undo),
        (shortcut(c, Key::Y), Action::Redo),
        (shortcut(cs, Key::S), Action::SaveAs),
        (shortcut(c, Key::S), Action::Save),
        (shortcut(c, Key::O), Action::Open),
        (shortcut(c, Key::N), Action::New),
        (shortcut(c, Key::T), Action::NewMat),
        (shortcut(c, Key::W), Action::CloseActiveTab),
        (shortcut(c, Key::I), Action::Import),
        (shortcut(c, Key::Q), Action::Quit),
        (shortcut(cs, Key::A), Action::SelectNone),
        (shortcut(c, Key::A), Action::SelectAll),
        (shortcut(c, Key::D), Action::Duplicate),
        (shortcut(cs, Key::E), Action::ReleaseCompound),
        (shortcut(c, Key::E), Action::MakeCompound),
        (shortcut(cs, Key::G), Action::Ungroup),
        (shortcut(c, Key::G), Action::Group),
        (shortcut(c, Key::C), Action::Copy),
        (shortcut(c, Key::X), Action::Cut),
        (shortcut(c, Key::V), Action::Paste),
        (shortcut(c, Key::Num0), Action::ZoomPage),
        (shortcut(c, Key::Num1), Action::ZoomActual),
        (shortcut(c, Key::Num2), Action::ZoomSelection),
        (shortcut(c, Key::Equals), Action::ZoomIn),
        (shortcut(c, Key::Plus), Action::ZoomIn),
        (shortcut(c, Key::Minus), Action::ZoomOut),
        (shortcut(Modifiers::NONE, Key::Delete), Action::Delete),
        (shortcut(Modifiers::NONE, Key::Backspace), Action::Delete),
    ]
}

impl StudioApp {
    pub fn new(cc: &eframe::CreationContext<'_>, file: Option<PathBuf>) -> Self {
        AppPaths::migrate_legacy();
        let paths = AppPaths::from_system().ok();
        let mut status = String::from("Ready");
        let settings = match paths.as_ref().map(Settings::load) {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                status = format!("Settings not loaded ({e}); using defaults");
                Settings::default()
            }
            None => Settings::default(),
        };
        let doc = Document { page: Page::preset(&settings.default_media).unwrap_or_default(), ..Document::default() };
        let mut app = Self {
            paths,
            ws: Workspace::new(doc, &settings.default_media, settings.curve_tolerance_mm),
            last_active: 1,
            settings,
            canvas: Canvas::default(),
            tool_state: ToolState::default(),
            send: MockSendPanel::default(),
            trace: TracePanel::default(),
            status,
            allow_close: false,
            offset: None,
            text: None,
            fonts: None,
            last_text: TextData { font_family: "DejaVu Sans".into(), ..TextData::default() },
            about: false,
            export_dialog: None,
            last_title: String::new(),
            shell: ShellState::default(),
            lock_aspect: true,
        };
        app.apply_theme(&cc.egui_ctx);
        let page = app.ws.tab().editor.doc.page.rect();
        app.canvas.fit_to(app.canvas.fit_rect(page));
        if let Some(f) = file {
            app.open_path(f);
        }
        app
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        ctx.set_theme(match self.settings.theme {
            Theme::System => egui::ThemePreference::System,
            Theme::Light => egui::ThemePreference::Light,
            Theme::Dark => egui::ThemePreference::Dark,
        });
    }

    fn save_settings(&mut self) {
        if let Some(p) = &self.paths
            && let Err(e) = self.settings.save(p)
        {
            self.status = format!("Could not save settings: {e}");
        }
    }

    /// Opens a file in a new tab (or in place of a blank unmodified `Untitled` tab). A file that is
    /// already open is just brought to the front.
    fn open_path(&mut self, path: PathBuf) {
        if let Some(i) = self.ws.find_by_path(&path) {
            self.ws.switch_to(&mut self.canvas, i);
            self.status = format!("{} is already open", display_name(&path));
            return;
        }
        match ss_formats::open(&path) {
            Ok(doc) => {
                let n = doc.objects.len();
                let native = path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ss_doc::NATIVE_EXTENSION));
                self.settings.push_recent(path.clone());
                self.save_settings();
                self.status = format!("Opened {} ({n} objects)", display_name(&path));
                // Only native projects are saved back in place; other formats are imported.
                self.ws.open_document(&mut self.canvas, doc, path.clone(), native.then_some(path));
                self.tool_state.cancel();
                self.trace.reset();
            }
            Err(e) => self.status = format!("Could not open {}: {e}", display_name(&path)),
        }
    }

    fn pick_open_file(&self, title: &str) -> Option<PathBuf> {
        let mut d = rfd::FileDialog::new()
            .set_title(title)
            .add_filter("All supported", OPEN_EXTENSIONS)
            .add_filter("Silhouette Studio files", &["studio3", "studio"])
            .add_filter("SVG", &["svg", "svgz"])
            .add_filter("DXF", &["dxf"])
            .add_filter("Craft project", &["craft"])
            .add_filter("Project", &[ss_doc::NATIVE_EXTENSION]);
        if let Some(dir) = self.settings.recent_files.first().and_then(|f| f.parent()) {
            d = d.set_directory(dir);
        }
        d.pick_file()
    }

    fn default_name(&self, ext: &str) -> String {
        format!("{}.{ext}", self.ws.tab().stem())
    }

    fn save(&mut self, as_new: bool) -> bool {
        let native = ss_doc::NATIVE_EXTENSION;
        let target = match self.ws.tab().project.clone() {
            Some(p) if !as_new => Some(p),
            _ => rfd::FileDialog::new().set_title("Save project").add_filter("Project", &[native]).set_file_name(self.default_name(native)).save_file(),
        };
        let Some(mut path) = target else { return false };
        if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case(native)) {
            path.set_extension(native);
        }
        match ss_formats::save(&self.ws.tab_mut().editor.doc, &path) {
            Ok(()) => {
                self.ws.tab_mut().editor.dirty = false;
                self.status = format!("Saved {}", display_name(&path));
                self.settings.push_recent(path.clone());
                self.save_settings();
                self.ws.tab_mut().project = Some(path);
                true
            }
            Err(e) => {
                self.status = format!("Could not save {}: {e}", display_name(&path));
                false
            }
        }
    }

    fn export(&mut self, ext: &str, label: &str) {
        let Some(mut path) = rfd::FileDialog::new()
            .set_title(format!("Export {label}"))
            .add_filter(label, &[ext])
            .set_file_name(self.default_name(ext))
            .save_file()
        else {
            return;
        };
        if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case(ext)) {
            path.set_extension(ext);
        }
        self.status = match ss_formats::save(&self.ws.tab_mut().editor.doc, &path) {
            Ok(()) => format!("Exported {}", display_name(&path)),
            Err(e) => format!("Export failed: {e}"),
        };
    }

    fn import(&mut self) {
        let Some(path) = self.pick_open_file("Import into the current design") else { return };
        match ss_formats::open(&path) {
            Ok(imported) => {
                let layer = self.ws.tab_mut().active_layer;
                let r = self.ws.tab_mut().editor.apply("Import", |d, sel| {
                    sel.clear();
                    for mut o in imported.objects {
                        o.reassign_ids();
                        o.layer = layer;
                        sel.push(o.id);
                        d.objects.push(o);
                    }
                    Ok(())
                });
                self.status = match r {
                    Ok(()) => format!("Imported {} objects from {}", self.ws.tab_mut().editor.selection.len(), display_name(&path)),
                    Err(e) => e.to_string(),
                };
            }
            Err(e) => self.status = format!("Could not import {}: {e}", display_name(&path)),
        }
    }

    fn place_image(&mut self) {
        let Some(path) = rfd::FileDialog::new().set_title("Place image").add_filter("Images", IMAGE_EXTENSIONS).pick_file() else {
            return;
        };
        let mut img = match load_image(&path) {
            Ok(img) => img,
            Err(e) => {
                self.status = format!("Could not load {}: {e}", display_name(&path));
                return;
            }
        };
        let page = &self.ws.tab_mut().editor.doc.page;
        let m = page.margin_mm;
        let (mut w, mut h) = (f64::from(img.width_px) * 25.4 / IMAGE_DPI, f64::from(img.height_px) * 25.4 / IMAGE_DPI);
        let fit = ((page.width_mm - 2.0 * m) / w).min((page.height_mm - 2.0 * m) / h).min(1.0);
        if fit > 0.0 {
            w *= fit;
            h *= fit;
        }
        img.rect = [0.0, 0.0, w, h];
        let name = path.file_stem().map_or("Image".into(), |s| s.to_string_lossy().into_owned());
        let mut o = Object::image(name, self.ws.tab_mut().active_layer, img);
        o.transform = Affine::translate(Vec2::new(m, m));
        self.ws.tab_mut().editor.add(o);
        self.status = format!("Placed {}", display_name(&path));
    }

    fn fonts(&mut self) -> &(ss_text::FontLibrary, Vec<String>) {
        self.fonts.get_or_insert_with(|| {
            let lib = ss_text::FontLibrary::system();
            let families = lib.families();
            (lib, families)
        })
    }

    fn open_text_dialog(&mut self, target: Option<ObjectId>, at: Point, mut data: TextData) {
        let (lib, families) = self.fonts();
        if !families.contains(&data.font_family)
            && let Some(face) = lib.resolve(&data.font_family, data.bold, data.italic)
        {
            data.font_family = face.family;
        }
        let error = lib.is_empty().then(|| ss_text::TextError::NoFonts.to_string());
        self.text = Some(TextDialog { target, at, data, error });
    }

    /// Lays out the dialog's text and adds or updates the object. Returns false on failure.
    fn commit_text(&mut self) -> bool {
        let Some(dlg) = &self.text else { return true };
        let (target, at, data) = (dlg.target, dlg.at, dlg.data.clone());
        if data.text.trim().is_empty() {
            if let Some(d) = &mut self.text {
                d.error = Some("Type some text first".into());
            }
            return false;
        }
        let layout = match self.fonts().0.layout(&data) {
            Ok(l) => l,
            Err(e) => {
                if let Some(d) = &mut self.text {
                    d.error = Some(e.to_string());
                }
                return false;
            }
        };
        let r = match target {
            Some(id) => self.ws.tab_mut().editor.update_text(id, data.clone(), layout.outlines),
            None => {
                let mut o = Object::text(self.ws.tab_mut().active_layer, data.clone(), layout.outlines);
                o.transform = Affine::translate(at.to_vec2());
                self.ws.tab_mut().editor.add(o);
                Ok(())
            }
        };
        self.report(r);
        self.status = if layout.missing_glyphs > 0 {
            format!("{} has no glyph for {} character(s)", layout.face.family, layout.missing_glyphs)
        } else if layout.face.family != data.font_family {
            format!("Using {} in place of {}", layout.face.family, data.font_family)
        } else {
            format!("Text set in {}", layout.face.family)
        };
        self.last_text = TextData { text: String::new(), ..data };
        true
    }

    /// Starts closing the app: asks about each unsaved tab in turn, then closes the window.
    fn begin_quit(&mut self, ctx: &egui::Context) {
        if self.ws.request_quit(&mut self.canvas) == CloseStep::Done {
            self.allow_close = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// Applies the answer to the "Save changes to '<name>' before closing?" prompt.
    fn answer_close(&mut self, ctx: &egui::Context, answer: CloseAnswer) {
        let Some(p) = self.ws.pending else { return };
        match answer {
            CloseAnswer::Cancel => {
                self.ws.cancel_pending();
                return;
            }
            CloseAnswer::Save => {
                if self.ws.tab().id != p.tab
                    && let Some(i) = self.ws.index_of(p.tab)
                {
                    self.ws.switch_to(&mut self.canvas, i);
                }
                // A cancelled or failed save keeps the prompt open.
                if !self.save(false) {
                    return;
                }
            }
            CloseAnswer::Discard => {}
        }
        if self.ws.finish_pending(&mut self.canvas) == CloseStep::Done && p.quit {
            self.allow_close = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn report<T>(&mut self, r: Result<T, ss_doc::EditError>) {
        if let Err(e) = r {
            self.status = e.to_string();
        }
    }

    fn run(&mut self, a: Action, ctx: &egui::Context) {
        match a {
            Action::New => {
                let media = self.settings.default_media.clone();
                self.ws.new_tab(&mut self.canvas, &media);
                self.status = "New design".into();
            }
            Action::NewMat => {
                self.ws.new_tab(&mut self.canvas, NEW_MAT_MEDIA);
                self.status = "New 12 × 12 in mat".into();
            }
            Action::CloseActiveTab => {
                let id = self.ws.tab().id;
                self.run(Action::CloseTab(id), ctx);
            }
            Action::CloseTab(id) => {
                self.ws.request_close(&mut self.canvas, id);
            }
            Action::SwitchTab(i) => {
                self.ws.switch_to(&mut self.canvas, i);
            }
            Action::Open => {
                if let Some(p) = self.pick_open_file("Open") {
                    self.open_path(p);
                }
            }
            Action::OpenRecent(i) => {
                if let Some(p) = self.settings.recent_files.get(i).cloned() {
                    self.open_path(p);
                }
            }
            Action::Import => self.import(),
            Action::Save => {
                self.save(false);
            }
            Action::SaveAs => {
                self.save(true);
            }
            Action::ExportSvg => self.export("svg", "SVG"),
            Action::ExportDxf => self.export("dxf", "DXF"),
            Action::ExportCraft => self.export("craft", "Craft project"),
            Action::ExportImage => self.export_dialog = Some(ExportDialog::Image(ImageDialog::default())),
            Action::ExportSheet => self.export_dialog = Some(ExportDialog::Sheet({
                let editor = &self.ws.tab().editor;
                Box::new(SheetDialog::new(&editor.doc, &editor.selection))
            })),
            Action::ExportKit => self.export_dialog = Some(ExportDialog::Kit(KitDialog::new(self.ws.tab().stem()))),
            Action::PlaceImage => self.place_image(),
            Action::SetBackground => {
                if let Some(path) = rfd::FileDialog::new().set_title("Background image").add_filter("Images", IMAGE_EXTENSIONS).pick_file() {
                    match load_image(&path) {
                        Ok(mut img) => {
                            let p = self.ws.tab_mut().editor.doc.page.rect();
                            img.rect = [p.x0, p.y0, p.x1, p.y1];
                            let r = self.ws.tab_mut().editor.set_background(Some(img));
                            self.report(r);
                        }
                        Err(e) => self.status = format!("Could not load {}: {e}", display_name(&path)),
                    }
                }
            }
            Action::ClearBackground => {
                let r = self.ws.tab_mut().editor.set_background(None);
                self.report(r);
            }
            Action::Quit => self.begin_quit(ctx),
            Action::Undo => match self.ws.tab_mut().editor.undo() {
                Some(l) => self.status = format!("Undid {l}"),
                None => self.status = "Nothing to undo".into(),
            },
            Action::Redo => match self.ws.tab_mut().editor.redo() {
                Some(l) => self.status = format!("Redid {l}"),
                None => self.status = "Nothing to redo".into(),
            },
            Action::Copy | Action::Cut => {
                let n = self.ws.copy_selection();
                if n == 0 {
                    self.status = ss_doc::EditError::EmptySelection.to_string();
                } else if a == Action::Cut {
                    let r = self.ws.tab_mut().editor.delete_selected();
                    self.report(r);
                } else {
                    self.status = format!("Copied {n} object(s)");
                }
            }
            Action::Paste => {
                if self.ws.clipboard.is_empty() {
                    return;
                }
                let r = self.ws.paste(PASTE_OFFSET_MM);
                self.report(r);
            }
            Action::Duplicate => {
                let r = self.ws.tab_mut().editor.duplicate_selected(Vec2::new(PASTE_OFFSET_MM, PASTE_OFFSET_MM));
                self.report(r);
            }
            Action::Delete => {
                // With Edit Points, Delete removes the selected point instead of the whole path.
                let node_deleted = self.tool_state.active() == Tool::EditPoints
                    && self.canvas.delete_selected_node(&mut self.ws.tab_mut().editor, &mut self.status);
                if !node_deleted {
                    let r = self.ws.tab_mut().editor.delete_selected();
                    self.report(r);
                }
            }
            Action::SelectAll => self.ws.tab_mut().editor.select_all(),
            Action::SelectNone => self.ws.tab_mut().editor.selection.clear(),
            Action::Group => {
                let r = self.ws.tab_mut().editor.group_selected();
                self.report(r);
            }
            Action::Ungroup => {
                let r = self.ws.tab_mut().editor.ungroup_selected();
                self.report(r);
            }
            Action::MakeCompound => {
                let r = self.ws.tab_mut().editor.make_compound();
                self.report(r);
            }
            Action::ReleaseCompound => {
                let r = self.ws.tab_mut().editor.release_compound();
                self.report(r);
            }
            Action::Weld => {
                let r = self.ws.tab_mut().editor.weld();
                self.report(r);
            }
            Action::Subtract => {
                let r = self.ws.tab_mut().editor.subtract();
                self.report(r);
            }
            Action::Intersect => {
                let r = self.ws.tab_mut().editor.intersect();
                self.report(r);
            }
            Action::OffsetDialog => {
                if self.ws.tab_mut().editor.selection.is_empty() {
                    self.status = ss_doc::EditError::EmptySelection.to_string();
                } else {
                    self.offset = Some(OffsetDialog { distance: 2.0, join: Join::Round });
                }
            }
            Action::GroupByColor => match self.ws.tab_mut().editor.group_by_color() {
                Ok(n) => self.status = format!("Made {n} color group(s)"),
                Err(e) => self.status = e.to_string(),
            },
            Action::ConvertTextToPaths => match self.ws.tab_mut().editor.convert_text_to_paths() {
                Ok(n) => self.status = format!("Converted {n} text object(s) to paths"),
                Err(e) => self.status = e.to_string(),
            },
            Action::NewText(x, y) => {
                let data = self.last_text.clone();
                self.open_text_dialog(None, Point::new(x, y), data);
            }
            Action::EditText => {
                let ed = &self.ws.tab().editor;
                let found = ed.selection.first().and_then(|id| ed.doc.find(*id)).and_then(|o| match &o.kind {
                    ObjectKind::Text { data, .. } => Some((o.id, data.clone())),
                    _ => None,
                });
                match found {
                    Some((id, data)) => self.open_text_dialog(Some(id), Point::ZERO, data),
                    None => self.status = "Select a text object to edit".into(),
                }
            }
            Action::FlipH => {
                let r = self.ws.tab_mut().editor.flip_selected(true);
                self.report(r);
            }
            Action::FlipV => {
                let r = self.ws.tab_mut().editor.flip_selected(false);
                self.report(r);
            }
            Action::Rotate(deg) => {
                let r = self.ws.tab_mut().editor.rotate_selected(deg);
                self.report(r);
            }
            Action::Align(how) => {
                let r = self.ws.tab_mut().editor.align_selected(how);
                self.report(r);
            }
            Action::Distribute(h) => {
                let r = self.ws.tab_mut().editor.distribute_selected(h);
                self.report(r);
            }
            Action::Reorder { front, all } => {
                let r = self.ws.tab_mut().editor.reorder_selected(front, all);
                self.report(r);
            }
            Action::SetCut(c) => {
                let r = self.ws.tab_mut().editor.set_cut_action(c);
                self.report(r);
            }
            Action::ZoomPage => self.canvas.fit_to(self.canvas.fit_rect(self.ws.tab_mut().editor.doc.page.rect())),
            Action::ZoomSelection => {
                let ids = if self.ws.tab_mut().editor.selection.is_empty() {
                    self.ws.tab_mut().editor.doc.objects.iter().map(|o| o.id).collect()
                } else {
                    self.ws.tab_mut().editor.selection.clone()
                };
                if let Some(b) = self.canvas.bounds_of(&ids) {
                    self.canvas.fit_to(b.inflate(2.0, 2.0));
                }
            }
            Action::ZoomActual => self.canvas.zoom_actual(),
            Action::ZoomIn => self.canvas.zoom_by(1.25),
            Action::ZoomOut => self.canvas.zoom_by(0.8),
            Action::Nudge(dx, dy) => {
                if !self.ws.tab_mut().editor.selection.is_empty() {
                    let r = self.ws.tab_mut().editor.move_selected(Vec2::new(dx, dy));
                    self.report(r);
                }
            }
            Action::SetTool(t) => {
                self.canvas.abort_node_drag(&mut self.ws.tab_mut().editor);
                self.tool_state.set_active(t);
                self.canvas.cancel_interaction();
                if t == Tool::MagicWand {
                    self.shell.open_if_closed(DockPanel::TraceWand);
                }
                if t == Tool::EditPoints {
                    self.status = "Edit Points: select one ungrouped path, then drag its points and handles".into();
                }
            }
            Action::SetMode(mode) => {
                if self.shell.set_mode(mode) {
                    self.canvas.abort_node_drag(&mut self.ws.tab_mut().editor);
                    self.canvas.cancel_crop();
                    self.canvas.cancel_interaction();
                    self.tool_state.cancel();
                    self.status = format!("{} mode", mode.label());
                }
            }
            Action::About => self.about = true,
        }
    }

    fn keyboard(&self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let designing = self.shell.mode == WorkMode::Design;
        for (s, a) in shortcuts() {
            // Sending is read-only: nothing on the mat can be deleted by a stray key.
            if !designing && a == Action::Delete {
                continue;
            }
            if ctx.input_mut(|i| i.consume_shortcut(&s)) {
                actions.push(a);
            }
        }
        if !designing {
            return;
        }
        ctx.input(|i| {
            if i.modifiers.any() {
                return;
            }
            for t in Tool::ALL {
                if i.key_pressed(tool_key(t)) {
                    actions.push(Action::SetTool(t));
                }
            }
        });
        let step = ctx.input(|i| if i.modifiers.shift { 10.0 } else { 1.0 });
        for (k, dx, dy) in [(Key::ArrowLeft, -1.0, 0.0), (Key::ArrowRight, 1.0, 0.0), (Key::ArrowUp, 0.0, -1.0), (Key::ArrowDown, 0.0, 1.0)] {
            if ctx.input(|i| i.key_pressed(k) && !i.modifiers.command) {
                actions.push(Action::Nudge(dx * step, dy * step));
            }
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let sc: std::collections::HashMap<String, String> = shortcuts()
            .into_iter()
            .map(|(s, a)| (format!("{a:?}"), ui.ctx().format_shortcut(&s)))
            .rev()
            .collect();
        let any = !self.ws.tab_mut().editor.selection.is_empty();
        let many = self.ws.tab_mut().editor.selection.len() >= 2;
        let item = |ui: &mut egui::Ui, label: &str, a: Action, enabled: bool, actions: &mut Vec<Action>| {
            let mut b = egui::Button::new(label);
            if let Some(s) = sc.get(&format!("{a:?}")) {
                b = b.shortcut_text(s.clone());
            }
            if ui.add_enabled(enabled, b).clicked() {
                actions.push(a);
                ui.close();
            }
        };
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                item(ui, "New", Action::New, true, actions);
                item(ui, "New mat (12 × 12 in)", Action::NewMat, true, actions);
                item(ui, "Open…", Action::Open, true, actions);
                ui.menu_button("Open recent", |ui| {
                    if self.settings.recent_files.is_empty() {
                        ui.label("No recent files");
                    }
                    for (i, f) in self.settings.recent_files.iter().enumerate() {
                        if ui.button(f.display().to_string()).clicked() {
                            actions.push(Action::OpenRecent(i));
                            ui.close();
                        }
                    }
                });
                item(ui, "Import…", Action::Import, true, actions);
                item(ui, "Place image…", Action::PlaceImage, true, actions);
                ui.separator();
                item(ui, "Save", Action::Save, true, actions);
                item(ui, "Save as…", Action::SaveAs, true, actions);
                ui.separator();
                item(ui, "Export SVG…", Action::ExportSvg, true, actions);
                item(ui, "Export DXF…", Action::ExportDxf, true, actions);
                item(ui, "Export Craft project…", Action::ExportCraft, true, actions);
                ui.separator();
                item(ui, "Export Image (JPEG / PNG)…", Action::ExportImage, true, actions);
                item(ui, "Export Dimension Sheet…", Action::ExportSheet, true, actions);
                item(ui, "Export Kit Package…", Action::ExportKit, true, actions);
                ui.separator();
                item(ui, "Close tab", Action::CloseActiveTab, true, actions);
                item(ui, "Quit", Action::Quit, true, actions);
            });
            ui.menu_button("Edit", |ui| {
                let undo = self.ws.tab_mut().editor.history.undo_label().map_or("Undo".into(), |l| format!("Undo {l}"));
                let redo = self.ws.tab_mut().editor.history.redo_label().map_or("Redo".into(), |l| format!("Redo {l}"));
                item(ui, &undo, Action::Undo, self.ws.tab_mut().editor.history.can_undo(), actions);
                item(ui, &redo, Action::Redo, self.ws.tab_mut().editor.history.can_redo(), actions);
                ui.separator();
                item(ui, "Cut", Action::Cut, any, actions);
                item(ui, "Copy", Action::Copy, any, actions);
                item(ui, "Paste", Action::Paste, !self.ws.clipboard.is_empty(), actions);
                item(ui, "Duplicate", Action::Duplicate, any, actions);
                item(ui, "Delete", Action::Delete, any, actions);
                ui.separator();
                item(ui, "Select all", Action::SelectAll, true, actions);
                item(ui, "Deselect", Action::SelectNone, any, actions);
            });
            ui.menu_button("Object", |ui| {
                item(ui, "Group", Action::Group, many, actions);
                item(ui, "Ungroup", Action::Ungroup, any, actions);
                item(ui, "Make compound path (Ctrl+E)", Action::MakeCompound, many, actions);
                item(ui, "Release compound path (Ctrl+Shift+E)", Action::ReleaseCompound, any, actions);
                ui.separator();
                item(ui, "Weld", Action::Weld, many, actions);
                item(ui, "Subtract", Action::Subtract, many, actions);
                item(ui, "Intersect", Action::Intersect, many, actions);
                item(ui, "Offset…", Action::OffsetDialog, any, actions);
                ui.separator();
                item(ui, "Group by color", Action::GroupByColor, true, actions);
                item(ui, "Edit text…", Action::EditText, self.ws.tab_mut().editor.selection.len() == 1, actions);
                item(ui, "Convert text to path", Action::ConvertTextToPaths, any, actions);
                ui.separator();
                item(ui, "Flip horizontally", Action::FlipH, any, actions);
                item(ui, "Flip vertically", Action::FlipV, any, actions);
                item(ui, "Rotate 90° clockwise", Action::Rotate(90.0), any, actions);
                item(ui, "Rotate 90° counter-clockwise", Action::Rotate(-90.0), any, actions);
                ui.menu_button("Align", |ui| {
                    for (l, a) in [
                        ("Left", Align::Left),
                        ("Center horizontally", Align::CenterH),
                        ("Right", Align::Right),
                        ("Top", Align::Top),
                        ("Center vertically", Align::CenterV),
                        ("Bottom", Align::Bottom),
                    ] {
                        item(ui, l, Action::Align(a), many, actions);
                    }
                    ui.separator();
                    item(ui, "Distribute horizontally", Action::Distribute(true), self.ws.tab_mut().editor.selection.len() >= 3, actions);
                    item(ui, "Distribute vertically", Action::Distribute(false), self.ws.tab_mut().editor.selection.len() >= 3, actions);
                });
                ui.menu_button("Arrange", |ui| {
                    item(ui, "Bring to front", Action::Reorder { front: true, all: true }, any, actions);
                    item(ui, "Bring forward", Action::Reorder { front: true, all: false }, any, actions);
                    item(ui, "Send backward", Action::Reorder { front: false, all: false }, any, actions);
                    item(ui, "Send to back", Action::Reorder { front: false, all: true }, any, actions);
                });
            });
            ui.menu_button("View", |ui| {
                item(ui, "Fit", Action::ZoomPage, true, actions);
                item(ui, "Zoom to selection", Action::ZoomSelection, true, actions);
                item(ui, "Actual size", Action::ZoomActual, true, actions);
                item(ui, "Zoom in", Action::ZoomIn, true, actions);
                item(ui, "Zoom out", Action::ZoomOut, true, actions);
                ui.separator();
                let mut changed = ui.checkbox(&mut self.settings.show_grid, "Show grid").changed();
                changed |= ui.checkbox(&mut self.settings.snap_to_grid, "Snap to grid").changed();
                ui.menu_button("Units", |ui| {
                    changed |= ui.radio_value(&mut self.settings.units, Units::Mm, "Millimeters").changed();
                    changed |= ui.radio_value(&mut self.settings.units, Units::Inch, "Inches").changed();
                });
                ui.menu_button("Theme", |ui| {
                    let mut t = false;
                    t |= ui.radio_value(&mut self.settings.theme, Theme::System, "Follow system").changed();
                    t |= ui.radio_value(&mut self.settings.theme, Theme::Light, "Light").changed();
                    t |= ui.radio_value(&mut self.settings.theme, Theme::Dark, "Dark").changed();
                    if t {
                        self.apply_theme(ui.ctx());
                        changed = true;
                    }
                });
                if changed {
                    self.save_settings();
                }
            });
            ui.menu_button("Help", |ui| item(ui, "About", Action::About, true, actions));
            let avail = egui::vec2(ui.available_width(), ui.available_height().max(ui.spacing().interact_size.y));
            if avail.x > 0.0 && avail.y > 0.0 {
                let drag = ui.allocate_response(avail, egui::Sense::click_and_drag());
                if drag.drag_started_by(egui::PointerButton::Primary) {
                    ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                }
            }
        });
    }

    fn tab_bar(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let mut picked = None;
        egui::Sides::new().shrink_left().show(ui, |ui| self.document_tabs(ui, actions), |ui| {
            // Right-to-left, so Send is added first to read "Design | Send".
            for mode in WorkMode::ALL.into_iter().rev() {
                let tip = match mode {
                    WorkMode::Design => "Design: draw, trace and arrange on the mat",
                    WorkMode::Send => "Send: choose cut settings and send the job to the cutter",
                };
                let label = egui::RichText::new(mode.label()).strong();
                if ui.add(egui::Button::selectable(self.shell.mode == mode, label).min_size(egui::vec2(64.0, 24.0))).on_hover_text(tip).clicked() {
                    picked = Some(mode);
                }
            }
        });
        if let Some(mode) = picked {
            actions.push(Action::SetMode(mode));
        }
    }

    fn document_tabs(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        egui::ScrollArea::horizontal().id_salt("tab-scroll").auto_shrink([false, true]).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, t) in self.ws.tabs.iter().enumerate() {
                    let label = if t.is_dirty() { format!("{} •", t.name()) } else { t.name() };
                    let r = ui.add(egui::Button::selectable(i == self.ws.active, label));
                    let r = match t.path() {
                        Some(p) => r.on_hover_text(p.display().to_string()),
                        None => r,
                    };
                    if r.clicked() {
                        actions.push(Action::SwitchTab(i));
                    }
                    if r.middle_clicked() {
                        actions.push(Action::CloseTab(t.id));
                    }
                    if ui.small_button("×").on_hover_text("Close tab (Ctrl+W)").clicked() {
                        actions.push(Action::CloseTab(t.id));
                    }
                    ui.add_space(6.0);
                }
                if ui.button("+").on_hover_text("New 12 × 12 in mat (Ctrl+T)").clicked() {
                    actions.push(Action::NewMat);
                }
            });
        });
    }

    /// The slim bar under the tabs: size, colors and quick actions for a selection, zoom and mat
    /// information otherwise.
    fn quick_bar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let zoom_percent = self.canvas.view.zoom / ACTUAL_SIZE_ZOOM * 100.0;
        let mat = self.canvas.mat;
        egui::Panel::top("quick").show(ui, |ui| {
            let editor = &mut self.ws.tab_mut().editor;
            let bounds = self.canvas.bounds_of(&editor.selection);
            QuickBar { editor, bounds, settings: &self.settings, mat, zoom_percent, lock_aspect: &mut self.lock_aspect }.show(ui, actions, &mut self.status);
        });
    }

    /// The left rail of drawing tools.
    fn tool_rail(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        egui::Panel::left("tools").resizable(false).exact_size(46.0).show(ui, |ui| {
            ui.add_space(4.0);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (i, t) in Tool::ALL.into_iter().enumerate() {
                    if i == 2 || i == 8 {
                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(2.0);
                    }
                    let r = icons::icon_button(ui, egui::vec2(38.0, 34.0), self.tool_state.active() == t, true, |p, c, s, col| icons::paint_tool(p, c, s, t, col));
                    let r = r.on_hover_ui(|ui| {
                        ui.set_max_width(260.0);
                        ui.strong(format!("{} ({:?})", t.label(), tool_key(t)));
                        ui.weak(t.hint());
                    });
                    if r.clicked() {
                        actions.push(Action::SetTool(t));
                    }
                }
            });
        });
    }

    /// The narrow icon strip on the right edge that opens one drawer at a time.
    fn right_dock(&mut self, ui: &mut egui::Ui) {
        let tool = self.tool_state.active();
        egui::Panel::right("dock").resizable(false).exact_size(46.0).show(ui, |ui| {
            ui.add_space(4.0);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let dock_button = |ui: &mut egui::Ui, shell: &mut ShellState, panel: DockPanel| {
                    let open = shell.active_panel == Some(panel);
                    let r = icons::icon_button(ui, egui::vec2(38.0, 34.0), open, true, |p, c, s, col| icons::paint_dock(p, c, s, panel, col));
                    if r.on_hover_text(panel.tooltip()).clicked() {
                        shell.toggle_panel(panel);
                    }
                };
                dock_button(ui, &mut self.shell, DockPanel::PageSetup);
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(2.0);
                if tool_options_available(tool) {
                    dock_button(ui, &mut self.shell, DockPanel::ToolOptions);
                }
                for panel in DockPanel::EDITING {
                    dock_button(ui, &mut self.shell, panel);
                }
            });
        });
    }

    /// The open drawer, if any. Returns whether settings changed and should be saved.
    fn drawer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, actions: &mut Vec<Action>) -> bool {
        let tool = self.tool_state.active();
        let mut save_settings = false;
        if let Some(panel) = self.shell.active_panel {
            let close = show_drawer(ui, panel.label(), |ui| {
                {
                    let DocumentTab { editor, active_layer, .. } = self.ws.tab_mut();
                    let layer = *active_layer;
                    match panel {
                        DockPanel::PageSetup => {
                            let change = panels::page(ui, editor, &mut self.settings, &mut self.canvas.mat, actions, &mut self.status);
                            save_settings |= change.settings;
                            if change.page {
                                self.canvas.fit_to(self.canvas.fit_rect(editor.doc.page.rect()));
                            }
                        }
                        DockPanel::Properties => {
                            let b = self.canvas.bounds_of(&editor.selection);
                            panels::properties(ui, editor, b, self.settings.units, actions, &mut self.status);
                        }
                        DockPanel::ImageEffects => self.trace.effects_ui(ui, editor, &mut self.canvas, &mut self.status),
                        DockPanel::TraceWand => {
                            if tool == Tool::MagicWand {
                                self.trace.wand_ui(ui, editor, &mut self.canvas);
                                ui.separator();
                            }
                            self.trace.ui(ui, editor, layer, &mut self.canvas, &mut self.status);
                        }
                        DockPanel::Replicate => panels::replicate(ui, editor, self.settings.units, &mut self.status),
                        DockPanel::Layers => panels::layers(ui, editor, active_layer),
                        DockPanel::ToolOptions => match tool {
                            Tool::EditPoints => self.canvas.edit_points_ui(ui, editor, &mut self.status),
                            Tool::Eraser => {
                                ui.horizontal(|ui| {
                                    ui.label("Brush");
                                    ui.selectable_value(&mut self.canvas.eraser_shape, ss_geom::tools::BrushShape::Round, "Round");
                                    ui.selectable_value(&mut self.canvas.eraser_shape, ss_geom::tools::BrushShape::Square, "Square");
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Radius");
                                    ui.add(egui::DragValue::new(&mut self.canvas.eraser_radius_mm).range(0.2..=50.0).speed(0.1).suffix(" mm"));
                                });
                            }
                            _ => {}
                        },
                    }
                }
            });
            if close {
                self.shell.close_panel();
            }
        }
        let editor = &mut self.ws.tab_mut().editor;
        // Undo, redo and the sliders all land here, so the wand follows the image's colors.
        self.trace.sync_adjustments(ctx, editor, &mut self.canvas);
        if self.shell.active_panel != Some(DockPanel::TraceWand)
            && tool != Tool::MagicWand
            && !self.trace.has_wand_selection()
            && !self.canvas.trace_preview.is_empty()
        {
            self.canvas.trace_preview.clear();
            self.canvas.clear_wand_overlay();
            self.trace.reset();
        }
        save_settings
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(p) = self.ws.pending {
            let name = self.ws.index_of(p.tab).map_or_else(String::new, |i| self.ws.tabs[i].name());
            let mut answer = None;
            egui::Modal::new(egui::Id::unique("confirm-close")).show(ctx, |ui| {
                ui.heading("Save changes?");
                ui.label(format!("Save changes to '{name}' before closing?"));
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        answer = Some(CloseAnswer::Save);
                    }
                    if ui.button("Don't Save").clicked() {
                        answer = Some(CloseAnswer::Discard);
                    }
                    if ui.button("Cancel").clicked() {
                        answer = Some(CloseAnswer::Cancel);
                    }
                });
            });
            if let Some(ans) = answer {
                self.answer_close(ctx, ans);
            }
        }
        if let Some(dlg) = &mut self.offset {
            let mut done = None;
            egui::Modal::new(egui::Id::unique("offset")).show(ctx, |ui| {
                ui.heading("Offset");
                ui.horizontal(|ui| {
                    ui.label("Distance");
                    ui.add(egui::DragValue::new(&mut dlg.distance).speed(0.1).range(-100.0..=100.0).suffix(" mm"));
                });
                ui.label("Negative values make an internal offset.");
                ui.horizontal(|ui| {
                    ui.label("Corners");
                    ui.radio_value(&mut dlg.join, Join::Round, "Round");
                    ui.radio_value(&mut dlg.join, Join::Miter, "Sharp");
                    ui.radio_value(&mut dlg.join, Join::Bevel, "Bevel");
                });
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
            if let Some(ok) = done {
                let (d, j) = (dlg.distance, dlg.join);
                self.offset = None;
                if ok {
                    let r = self.ws.tab_mut().editor.offset_selected(d, j);
                    self.report(r);
                }
            }
        }
        self.text_dialog(ctx);
        self.export_dialogs(ctx);
        if self.about {
            let r = egui::Modal::new(egui::Id::unique("about")).show(ctx, |ui| {
                ui.heading("Shadowbox Studio");
                ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                ui.label("An independent, native Linux layered vector and cutter studio. Not affiliated with Silhouette America or Graphtec.");
                ui.label("Licensed under the GNU GPL, version 3 or later.");
                ui.button("Close").clicked()
            });
            if r.inner || r.should_close() {
                self.about = false;
            }
        }
    }

    fn export_dialogs(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.export_dialog.take() else { return };
        let has_background = self.ws.tab().editor.doc.background.is_some();
        let mut outcome = Outcome::Open;
        let modal = egui::Modal::new(egui::Id::unique("export-dialog")).show(ctx, |ui| {
            outcome = match &mut dlg {
                ExportDialog::Image(d) => d.ui(ui, has_background),
                ExportDialog::Sheet(d) => d.ui(ui),
                ExportDialog::Kit(d) => d.ui(ui),
            };
        });
        if modal.should_close() {
            outcome = Outcome::Cancel;
        }
        match outcome {
            Outcome::Open => self.export_dialog = Some(dlg),
            Outcome::Cancel => {}
            Outcome::PickFolder => {
                if let ExportDialog::Kit(k) = &mut dlg
                    && let Some(dir) = rfd::FileDialog::new().set_title("Choose the kit folder").pick_folder()
                {
                    k.dir = Some(dir);
                }
                self.export_dialog = Some(dlg);
            }
            // Cancelling the file dialog returns to the options.
            Outcome::Export => self.export_dialog = self.run_export(dlg),
        }
    }

    /// Runs the confirmed export. Returns the dialog when the user backed out of the file dialog.
    fn run_export(&mut self, dlg: ExportDialog) -> Option<ExportDialog> {
        let doc = self.ws.tab().editor.doc.clone();
        let stem = self.ws.tab().stem();
        let pick = |title: &str, name: String, format: ss_formats::raster::ImageFormat| {
            let mut path = rfd::FileDialog::new().set_title(title).add_filter("Image", &[format.extension(), if format == ss_formats::raster::ImageFormat::Jpeg { "jpeg" } else { "png" }]).set_file_name(name).save_file()?;
            if ss_formats::raster::ImageFormat::from_path(&path) != Some(format) {
                path.set_extension(format.extension());
            }
            Some(path)
        };
        match &dlg {
            ExportDialog::Image(d) => {
                let Some(path) = pick("Export Image", format!("{stem}.{}", d.format.extension()), d.format) else { return Some(dlg) };
                self.status = match ss_formats::raster::export_image(&doc, &path, &d.raster_options(), d.quality) {
                    Ok(()) => format!("Exported {}", display_name(&path)),
                    Err(e) => format!("Export failed: {e}"),
                };
            }
            ExportDialog::Sheet(d) => {
                let Some(path) = pick("Export Dimension Sheet", format!("{stem}_Dimensions.{}", d.format.extension()), d.format) else { return Some(dlg) };
                let opts = d.options();
                let (dpi, quality) = (d.dpi, d.quality);
                let result = ss_formats::dimension_sheet::export_sheet(&doc, &path, &opts, &self.fonts().0, dpi, quality);
                self.status = match result {
                    Ok(()) => format!("Exported {}", display_name(&path)),
                    Err(e) => format!("Export failed: {e}"),
                };
            }
            ExportDialog::Kit(d) => {
                let Some(dir) = d.dir.clone() else { return Some(dlg) };
                let opts = d.options();
                let fonts = (opts.kind == ss_formats::kit::KitKind::Kit).then(|| &self.fonts().0);
                let result = ss_formats::kit::export_kit(&doc, &dir, &opts, fonts);
                self.status = match result {
                    Ok(files) => format!("Exported {} kit files to {}", files.len(), dir.display()),
                    Err(e) => format!("Export failed: {e}"),
                };
            }
        }
        None
    }

    fn text_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.text.take() else { return };
        let families = self.fonts.as_ref().map(|(_, f)| f.clone()).unwrap_or_default();
        let (f, unit) = units(self.settings.units);
        let mut done = None;
        egui::Modal::new(egui::Id::unique("text-dialog")).show(ctx, |ui| {
            ui.heading(if dlg.target.is_some() { "Edit text" } else { "New text" });
            ui.add(egui::TextEdit::multiline(&mut dlg.data.text).desired_rows(3).desired_width(320.0).hint_text("Type here"));
            egui::Grid::new("text-style").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                ui.label("Font");
                egui::ComboBox::from_id_salt("text-font").selected_text(&dlg.data.font_family).width(220.0).height(320.0).show_ui(ui, |ui| {
                    for fam in &families {
                        ui.selectable_value(&mut dlg.data.font_family, fam.clone(), fam);
                    }
                });
                ui.end_row();
                ui.label("Style");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut dlg.data.bold, "Bold");
                    ui.checkbox(&mut dlg.data.italic, "Italic");
                });
                ui.end_row();
                ui.label("Size");
                let mut size = dlg.data.size_mm * f;
                if ui.add(egui::DragValue::new(&mut size).speed(0.1 * f).range((0.5 * f)..=(500.0 * f)).suffix(format!(" {unit}"))).on_hover_text("Em size of the font").changed() {
                    dlg.data.size_mm = size / f;
                }
                ui.end_row();
                ui.label("Letter spacing");
                let mut ls = dlg.data.letter_spacing_mm * f;
                if ui.add(egui::DragValue::new(&mut ls).speed(0.05 * f).range((-50.0 * f)..=(50.0 * f)).suffix(format!(" {unit}"))).changed() {
                    dlg.data.letter_spacing_mm = ls / f;
                }
                ui.end_row();
                ui.label("Line spacing");
                ui.add(egui::DragValue::new(&mut dlg.data.line_spacing).speed(0.01).range(0.5..=5.0).suffix(" ×"));
                ui.end_row();
            });
            if let Some(e) = &dlg.error {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            ui.horizontal(|ui| {
                if ui.button("OK").clicked() {
                    done = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    done = Some(false);
                }
            });
        });
        self.text = Some(dlg);
        match done {
            Some(true) => {
                if self.commit_text() {
                    self.text = None;
                }
            }
            Some(false) => self.text = None,
            None => {}
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let tab = self.ws.tab();
        let title = format!("{}{} — Shadowbox Studio", tab.name(), if tab.is_dirty() { " *" } else { "" });
        if title != self.last_title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let (f, unit) = units(self.settings.units);
        egui::Sides::new().shrink_right().truncate().show(
            ui,
            |ui| {
                match self.canvas.cursor_mm {
                    Some(p) => ui.monospace(format!("{:8.2}, {:8.2} {unit}", p.x * f, p.y * f)),
                    None => ui.monospace(format!("{:>20}", "")),
                };
                ui.separator();
                ui.label(format!("{:.0} %", self.canvas.view.zoom / crate::canvas::ACTUAL_SIZE_ZOOM * 100.0));
                if ui.small_button("Fit").on_hover_text("Center and fit cutting mat in the viewport").clicked() {
                    actions.push(Action::ZoomPage);
                }
                ui.separator();
                let ed = &self.ws.tab().editor;
                ui.label(format!("{} objects, {} selected", ed.doc.objects.len(), ed.selection.len()));
                ui.separator();
                ui.add(egui::Label::new(&self.status).truncate());
            },
            |ui| {
                ui.weak(self.tool_state.active().hint());
            },
        );
    }
}

/// Reads a PNG or JPEG file. The placement rectangle is left empty for the caller to set.
fn load_image(path: &Path) -> Result<ImageData, String> {
    let encoded = std::fs::read(path).map_err(|e| e.to_string())?;
    let reader = image::ImageReader::new(std::io::Cursor::new(&encoded)).with_guessed_format().map_err(|e| e.to_string())?;
    if !matches!(reader.format(), Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)) {
        return Err("only PNG and JPEG images are supported".into());
    }
    let (width_px, height_px) = reader.into_dimensions().map_err(|e| e.to_string())?;
    if width_px == 0 || height_px == 0 {
        return Err("the image is empty".into());
    }
    Ok(ImageData { encoded: encoded.into(), width_px, height_px, rect: [0.0; 4], consumed_mask: None, crop_rect: None, adjustments: ss_doc::ImageAdjustments::default(), adjusted: ss_doc::AdjustedCache::default() })
}

fn display_name(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Display factor from mm and the unit suffix.
pub fn units(u: Units) -> (f64, &'static str) {
    match u {
        Units::Mm => (1.0, "mm"),
        Units::Inch => (1.0 / 25.4, "in"),
    }
}

impl eframe::App for StudioApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.ws.dirty_count() > 0 && !self.allow_close {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.begin_quit(&ctx);
            } else {
                self.save_settings();
            }
        }
        let mut actions = Vec::new();
        self.keyboard(&ctx, &mut actions);
        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui, &mut actions));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui, &mut actions));
        egui::Panel::top("tabs").show(ui, |ui| self.tab_bar(ui, &mut actions));
        let designing = self.shell.mode == WorkMode::Design;
        self.canvas.view_only = !designing;
        let tool = self.tool_state.active();
        self.shell.sync_tool(tool);
        let mut save_settings = false;
        if designing {
            self.quick_bar(ui, &mut actions);
            self.tool_rail(ui, &mut actions);
            self.right_dock(ui);
            save_settings = self.drawer(ui, &ctx, &mut actions);
            if self.trace.take_select_request() {
                self.tool_state.set_active(Tool::Select);
            }
        } else {
            egui::Panel::right("send").default_size(340.0).min_size(280.0).show(ui, |ui| {
                ui.add_space(4.0);
                ui.heading("Send to Cutter");
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let editor = &mut self.ws.tab_mut().editor;
                    self.send.ui(ui, editor, &mut self.status);
                });
            });
        }
        if let Some(overlay) = self.send.poll(&ctx, &mut self.status) {
            self.canvas.overlay = overlay;
        }
        if save_settings {
            self.save_settings();
        }
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let DocumentTab { editor, active_layer, .. } = self.ws.tab_mut();
            self.canvas.show(ui, editor, &mut self.tool_state, &self.settings, *active_layer, &mut actions, &mut self.status);
        });
        if let Some((pos, add, sub)) = self.canvas.wand_click.take() {
            let editor = &mut self.ws.tab_mut().editor;
            self.trace.handle_wand_click(&ctx, pos, add, sub, editor, &mut self.canvas, &mut self.status);
        }

        self.dialogs(&ctx);
        for a in actions {
            self.run(a, &ctx);
        }
        let tab = self.ws.tab_mut();
        if tab.editor.doc.layer(tab.active_layer).is_none() {
            tab.active_layer = tab.editor.doc.default_layer();
        }
        let active = tab.id;
        if active != self.last_active {
            self.last_active = active;
            self.tool_state.cancel();
            self.trace.reset();
        }
        self.update_title(&ctx);
    }

    fn on_exit(&mut self) {
        self.save_settings();
    }
}

/// Width a right-hand drawer opens at, and the narrowest it can be dragged to. Every drawer's
/// rows must fit inside the minimum.
pub(crate) const DRAWER_DEFAULT_WIDTH: f32 = 310.0;
pub(crate) const DRAWER_MIN_WIDTH: f32 = 290.0;

/// The right-hand drawer: a resizable side panel with a title row, a close button and a scroll
/// area whose content is held to the width the panel gives it. Returns whether Close was clicked.
pub(crate) fn show_drawer(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) -> bool {
    let mut close = false;
    egui::Panel::right("drawer").resizable(true).default_size(DRAWER_DEFAULT_WIDTH).min_size(DRAWER_MIN_WIDTH).max_size(560.0).show(ui, |ui| {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.heading(title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("×").on_hover_text("Close").clicked() {
                    close = true;
                }
            });
        });
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width());
            add_contents(ui);
        });
    });
    close
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_facing_text_uses_american_spelling() {
        let sources = [
            ("app.rs", include_str!("app.rs")),
            ("panels.rs", include_str!("panels.rs")),
            ("trace_panel.rs", include_str!("trace_panel.rs")),
            ("mock_send.rs", include_str!("mock_send.rs")),
            ("quick_bar.rs", include_str!("quick_bar.rs")),
            ("shell.rs", include_str!("shell.rs")),
            ("icons.rs", include_str!("icons.rs")),
            ("cursors.rs", include_str!("cursors.rs")),
            ("export_dialogs.rs", include_str!("export_dialogs.rs")),
        ];
        for (name, src) in sources {
            // Built at run time so this test does not match itself.
            let lower = src.to_lowercase();
            for word in [["col", "our"].concat(), ["cen", "tre"].concat()] {
                assert!(!lower.contains(&word), "{name} uses the British spelling '{word}'");
            }
        }
    }

    #[test]
    fn canvas_accepts_pointer_tools_by_default() {
        assert!(!Canvas::default().view_only);
    }

    #[test]
    fn load_image_accepts_png_and_jpeg_only() {
        let dir = std::env::temp_dir().join(format!("ss-app-load-image-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("a.png");
        let jpg = dir.join("b.jpg");
        let txt = dir.join("c.png");
        image::RgbImage::new(7, 3).save(&png).unwrap();
        image::RgbImage::new(5, 9).save(&jpg).unwrap();
        std::fs::write(&txt, b"not an image").unwrap();

        let a = load_image(&png).unwrap();
        assert_eq!((a.width_px, a.height_px, a.mime()), (7, 3, "image/png"));
        let b = load_image(&jpg).unwrap();
        assert_eq!((b.width_px, b.height_px, b.mime()), (5, 9, "image/jpeg"));
        assert!(load_image(&txt).is_err());
        assert!(load_image(&dir.join("missing.png")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
