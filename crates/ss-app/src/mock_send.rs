//! V5 Material → Action → Send wizard wired to `ss_gpgl` job generation, Virtual Cutter
//! simulation, Tool Path Preview, `.gpgl` file export, and live USB cutter probing/sending.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use egui::Ui;
use ss_device::{
    Cutter, FileTransport, JobEvent, JobHandle, ProtocolEra, RunOptions, UsbDeviceInfo, UsbTransport, VirtualCutter, VirtualHandle,
    spawn_cut_job,
};
use ss_doc::{CutAction, Editor, Object, ObjectKind, Rgba};
use ss_geom::boolean;
use ss_geom::fit::FitOptions;
use ss_geom::{BezPath, FillRule, Point, Vec2, ops};
use ss_gpgl::{DetectedTool, EndAction, Job, JobSettings, JobStage, OffMedia, Protocol, Registration, Tool, ToolSettings};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum SendStep {
    #[default]
    Material,
    Action,
    Send,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
enum Mode {
    Simple,
    #[default]
    Line,
    Fill,
    Layer,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Simple => "Simple",
            Self::Line => "By Line Color",
            Self::Fill => "By Fill Color",
            Self::Layer => "By Layer",
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum OutputTarget {
    #[default]
    Virtual,
    File,
    Usb,
}

#[derive(Debug, Clone)]
struct UsbProbe {
    firmware: Option<String>,
    status: String,
    tool1: Option<DetectedTool>,
    tool2: Option<DetectedTool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Material {
    name: &'static str,
    force: u32,
    speed: u32,
    passes: u32,
    blade_depth: f64,
}

// SPEC_S/condition.csv, Cameo leaf rows. Depth is the adjustable-blade value
// (0.1–0.9), not an AutoBlade dial number. Passes in this resource are 1–2.
const MATERIALS: &[Material] = &[
    Material { name: "Cardstock", force: 20, speed: 4, passes: 1, blade_depth: 0.3 },
    Material { name: "Vinyl", force: 10, speed: 5, passes: 1, blade_depth: 0.1 },
    Material { name: "Print Paper", force: 15, speed: 10, passes: 1, blade_depth: 0.2 },
    Material { name: "Adhesive-Backed Cardstock", force: 29, speed: 3, passes: 1, blade_depth: 0.4 },
    Material { name: "Adhesive Magnet Paper", force: 33, speed: 1, passes: 2, blade_depth: 0.6 },
    Material { name: "Chipboard", force: 33, speed: 1, passes: 2, blade_depth: 0.5 },
    Material { name: "Clear Sticker Paper", force: 33, speed: 4, passes: 2, blade_depth: 0.3 },
    Material { name: "Coverstock", force: 33, speed: 1, passes: 2, blade_depth: 0.7 },
    Material { name: "Glitter Cardstock", force: 33, speed: 3, passes: 2, blade_depth: 0.6 },
    Material { name: "Kraft Paper", force: 20, speed: 3, passes: 1, blade_depth: 0.3 },
    Material { name: "Printable Sticker Paper", force: 14, speed: 8, passes: 1, blade_depth: 0.2 },
    Material { name: "Stamp Material", force: 18, speed: 1, passes: 1, blade_depth: 0.9 },
];

/// Cutter conditions that can differ per color or layer group.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Condition {
    force: u32,
    speed: u32,
    passes: u32,
    blade_depth: f64,
}

impl From<Material> for Condition {
    fn from(m: Material) -> Self {
        Self { force: m.force, speed: m.speed, passes: m.passes, blade_depth: m.blade_depth }
    }
}

#[derive(Debug, Clone, Copy)]
struct GroupSettings {
    enabled: bool,
    action: CutAction,
    tool: usize,
    pause_after: bool,
    /// Union the overlapping shapes of this group before cutting (By Fill Color only).
    auto_weld: bool,
    /// Overrides the material's conditions for this group only.
    condition: Option<Condition>,
}

impl Default for GroupSettings {
    fn default() -> Self {
        Self { enabled: true, action: CutAction::Cut, tool: 1, pause_after: false, auto_weld: false, condition: None }
    }
}

/// Group label for shapes without a fill in By Fill Color mode.
const NO_FILL_GROUP: &str = "No Fill / Unfilled";

struct Running {
    handle: JobHandle,
    virtual_cutter: Option<VirtualHandle>,
    origin: Vec2,
    progress: f32,
    state: String,
}

fn to_page(strokes: Vec<Vec<Point>>, origin: Vec2) -> Vec<Vec<Point>> {
    if origin == Vec2::ZERO {
        return strokes;
    }
    strokes.into_iter().map(|s| s.into_iter().map(|p| p + origin).collect()).collect()
}

fn job_summary(job: &Job) -> String {
    let s = &job.stats;
    format!(
        "{} strokes, {:.0} mm cut, {:.0} mm travel, {} commands ({} bytes)",
        s.strokes,
        s.cut_mm,
        s.travel_mm,
        s.commands,
        job.bytes.len()
    )
}

pub struct MockSendPanel {
    step: SendStep,
    mode: Mode,
    material: usize,
    custom_material: Option<String>,
    condition: Material,
    edited: bool,
    saved: bool,
    action: CutAction,
    overcut: bool,
    groups: HashMap<(Mode, String), GroupSettings>,
    group_order: HashMap<Mode, Vec<String>>,
    output_tool: usize,
    target: OutputTarget,
    devices: Vec<UsbDeviceInfo>,
    selected_usb: usize,
    usb_probe: Option<UsbProbe>,
    usb_error: Option<String>,
    use_registration: bool,
    auto_search: bool,
    show_preview: bool,
    running: Option<Running>,
    last_summary: Option<String>,
    pending_overlay: Option<Vec<Vec<Point>>>,
}

impl Default for MockSendPanel {
    fn default() -> Self {
        Self {
            step: SendStep::Material,
            mode: Mode::Line,
            material: 0,
            custom_material: None,
            condition: MATERIALS[0],
            edited: false,
            saved: false,
            action: CutAction::Cut,
            overcut: true,
            groups: HashMap::new(),
            group_order: HashMap::new(),
            output_tool: 1,
            target: OutputTarget::Virtual,
            devices: Vec::new(),
            selected_usb: 0,
            usb_probe: None,
            usb_error: None,
            use_registration: true,
            auto_search: true,
            show_preview: false,
            running: None,
            last_summary: None,
            pending_overlay: None,
        }
    }
}

fn object_group_key(editor: &Editor, object: &Object, mode: Mode) -> (String, Option<Rgba>) {
    match mode {
        Mode::Line => (object.style.stroke.to_hex(), Some(object.style.stroke)),
        Mode::Fill => (
            object.style.fill.map_or_else(|| NO_FILL_GROUP.into(), |color| color.to_hex()),
            object.style.fill,
        ),
        Mode::Layer => (
            editor.doc.layer(object.layer).map_or_else(|| "Unknown layer".into(), |layer| layer.name.clone()),
            None,
        ),
        Mode::Simple => unreachable!("simple mode has no color or layer groups"),
    }
}

fn groups(editor: &Editor, mode: Mode) -> BTreeMap<String, (Option<Rgba>, usize)> {
    let mut groups = BTreeMap::new();
    for object in editor.doc.visible_objects().filter(|object| !matches!(object.kind, ObjectKind::Image(_))) {
        let (label, color) = object_group_key(editor, object, mode);
        let entry = groups.entry(label).or_insert((color, 0));
        entry.1 += 1;
    }
    groups
}

/// Unions the overlapping shapes of one fill-color group so the cutter traces each merged
/// outline once. Groups of a single shape are returned unchanged.
fn weld_group(members: &[&Object], tolerance: f64) -> Vec<BezPath> {
    let shapes: Vec<BezPath> = members.iter().map(|o| ops::combine(&o.cut_paths())).filter(|p| !p.elements().is_empty()).collect();
    if shapes.len() < 2 {
        return shapes;
    }
    let polys = boolean::weld(&shapes, FillRule::EvenOdd, tolerance);
    let welded = boolean::polygons_to_path(&polys, Some(FitOptions::default()));
    if welded.elements().is_empty() { shapes } else { vec![welded] }
}

fn color_swatch(ui: &mut Ui, color: Option<Rgba>) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    if let Some(color) = color {
        ui.painter().rect_filled(rect, 2.0, crate::canvas::color32(color));
    } else {
        ui.painter().rect_stroke(rect, 2.0, egui::Stroke::new(1.0, egui::Color32::GRAY), egui::StrokeKind::Inside);
    }
}

fn cut_action_label(action: CutAction) -> &'static str {
    match action {
        CutAction::Cut => "Cut",
        CutAction::CutEdge => "Cut Edge",
        CutAction::Sketch => "Sketch",
        CutAction::NoCut => "No Cut",
        CutAction::Perforate => "Perforate",
    }
}

impl MockSendPanel {
    fn registration(&self, editor: &Editor) -> Option<Registration> {
        let page = &editor.doc.page;
        page.registration.filter(|_| self.use_registration).map(|m| Registration::from_marks(&m, page, self.auto_search))
    }

    fn origin(&self, editor: &Editor) -> Vec2 {
        self.registration(editor).map_or(Vec2::ZERO, |r| Vec2::new(r.origin_mm.0, r.origin_mm.1))
    }

    fn selected_usb_info(&self) -> Option<&UsbDeviceInfo> {
        (self.target == OutputTarget::Usb).then(|| self.devices.get(self.selected_usb)).flatten()
    }

    fn protocol(&self) -> Protocol {
        self.selected_usb_info()
            .and_then(|info| info.model)
            .map_or(Protocol::Classic, |m| m.gpgl_protocol())
    }

    fn tool_settings(&self, action: CutAction, holder: usize) -> ToolSettings {
        self.tool_settings_with(self.condition.into(), action, holder)
    }

    fn tool_settings_with(&self, condition: Condition, action: CutAction, holder: usize) -> ToolSettings {
        let pen = action == CutAction::Sketch;
        let depth = ((condition.blade_depth * 10.0).round() as u32).clamp(1, 9);
        let manual_blade_on_era3 = self.protocol() == Protocol::Era3
            && holder == 1
            && self.usb_probe.as_ref().and_then(|p| p.tool1.as_ref()) == Some(&DetectedTool::ManualBlade);
        ToolSettings {
            tool: if pen { Tool::Pen } else { Tool::Blade },
            force: condition.force.clamp(1, 33),
            speed: condition.speed.clamp(1, 10),
            passes: condition.passes.clamp(1, 5),
            blade_offset: if pen { 0 } else { 18 },
            overcut_mm: if !pen && self.overcut { 0.2 } else { 0.0 },
            tool_holder: Some(u8::try_from(holder.clamp(1, 2)).unwrap_or(1)),
            blade_depth: (!pen && !manual_blade_on_era3).then_some(depth),
        }
    }

    pub fn job_settings(&self, editor: &Editor) -> JobSettings {
        let page = &editor.doc.page;
        JobSettings {
            media_mm: (page.width_mm, page.height_mm),
            tool: self.tool_settings(self.action, self.output_tool),
            track_enhancing: false,
            end: EndAction::Home,
            tolerance_mm: editor.tolerance.max(0.005),
            optimize_order: true,
            off_media: OffMedia::Error,
            perforation: None,
            registration: self.registration(editor),
            protocol: self.protocol(),
        }
    }

    fn ordered_keys(&self, editor: &Editor, mode: Mode) -> Vec<String> {
        let current = groups(editor, mode);
        let mut order: Vec<String> = self
            .group_order
            .get(&mode)
            .into_iter()
            .flatten()
            .filter(|k| current.contains_key(*k))
            .cloned()
            .collect();
        for key in current.keys() {
            if !order.contains(key) {
                order.push(key.clone());
            }
        }
        order
    }

    pub fn build_stages(&self, editor: &Editor) -> Vec<JobStage> {
        if self.mode == Mode::Simple {
            if self.action == CutAction::NoCut {
                return Vec::new();
            }
            let raw: Vec<BezPath> = editor
                .doc
                .visible_objects()
                .filter(|o| !matches!(o.kind, ObjectKind::Image(_)))
                .flat_map(|o| o.cut_paths())
                .collect();
            let paths = if self.action == CutAction::CutEdge { ss_gpgl::cut_edge_paths(&raw) } else { raw };
            if paths.is_empty() {
                return Vec::new();
            }
            return vec![JobStage {
                paths,
                tool: self.tool_settings(self.action, self.output_tool),
                perforation: (self.action == CutAction::Perforate).then_some(ss_gpgl::Perforation { cut_mm: 2.0, gap_mm: 1.0 }),
                pause_after: false,
            }];
        }

        let keys = self.ordered_keys(editor, self.mode);
        let mut stages = Vec::new();
        for key in keys {
            let settings = self.groups.get(&(self.mode, key.clone())).copied().unwrap_or_default();
            if !settings.enabled || settings.action == CutAction::NoCut {
                continue;
            }
            let members: Vec<&Object> = editor
                .doc
                .visible_objects()
                .filter(|o| !matches!(o.kind, ObjectKind::Image(_)))
                .filter(|o| object_group_key(editor, o, self.mode).0 == key)
                .collect();
            let filled = !members.is_empty() && members.iter().all(|o| o.style.fill.is_some());
            let raw: Vec<BezPath> = if settings.auto_weld && self.mode == Mode::Fill && filled {
                weld_group(&members, editor.tolerance.max(0.005))
            } else {
                members.iter().flat_map(|o| o.cut_paths()).collect()
            };
            let paths = if settings.action == CutAction::CutEdge { ss_gpgl::cut_edge_paths(&raw) } else { raw };
            if !paths.is_empty() {
                let condition = settings.condition.unwrap_or_else(|| self.condition.into());
                stages.push(JobStage {
                    paths,
                    tool: self.tool_settings_with(condition, settings.action, settings.tool),
                    perforation: (settings.action == CutAction::Perforate).then_some(ss_gpgl::Perforation { cut_mm: 2.0, gap_mm: 1.0 }),
                    pause_after: settings.pause_after,
                });
            }
        }
        stages
    }

    pub fn build_job(&self, editor: &Editor) -> Result<Job, String> {
        let stages = self.build_stages(editor);
        if stages.is_empty() {
            return Err("No active cut or sketch paths in the current Send selection".into());
        }
        ss_gpgl::encode_stages(&stages, &self.job_settings(editor)).map_err(|e| e.to_string())
    }

    fn refresh_preview(&mut self, editor: &Editor, status: &mut String) {
        if !self.show_preview {
            self.pending_overlay = Some(Vec::new());
            return;
        }
        match self.build_job(editor) {
            Ok(job) => {
                self.last_summary = Some(job_summary(&job));
                let sim = ss_gpgl::simulate(&job.bytes);
                self.pending_overlay = Some(to_page(sim.strokes, self.origin(editor)));
            }
            Err(e) => {
                *status = e;
                self.pending_overlay = Some(Vec::new());
            }
        }
    }

    fn refresh_usb(&mut self) {
        self.usb_probe = None;
        self.usb_error = None;
        match ss_device::enumerate() {
            Ok(devs) => {
                self.devices = devs;
                if self.selected_usb >= self.devices.len() {
                    self.selected_usb = 0;
                }
                if !self.devices.is_empty() {
                    self.probe_usb();
                }
            }
            Err(e) => {
                self.devices.clear();
                self.usb_error = Some(match e {
                    ss_device::DeviceError::UsbUnavailable => e.to_string(),
                    e => format!("USB scan failed: {e}"),
                });
            }
        }
    }

    fn probe_usb(&mut self) {
        self.usb_error = None;
        let Some(info) = self.devices.get(self.selected_usb).cloned() else {
            self.usb_probe = None;
            return;
        };
        let transport = match UsbTransport::open(&info) {
            Ok(t) => t,
            Err(e) => {
                self.usb_probe = None;
                self.usb_error = Some(format!("Cannot open {}: {e}", info.name()));
                return;
            }
        };
        let mut cutter = Cutter::new(transport);
        let era = info.model.map_or(ProtocolEra::Classic, |m| m.era);
        let firmware = if era == ProtocolEra::Era3 {
            cutter.wakeup().or_else(|_| cutter.firmware())
        } else {
            cutter.firmware()
        };
        let firmware = match firmware {
            Ok(fw) => fw,
            Err(e) => {
                self.usb_probe = None;
                self.usb_error = Some(format!("Firmware query failed: {e}"));
                return;
            }
        };
        let status_str = match cutter.status() {
            Ok(s) => format!("{s:?}"),
            Err(e) => format!("Error ({e})"),
        };
        let tool1 = if era == ProtocolEra::Era3 || info.model.is_some_and(|m| m.two_tools) {
            cutter.query_tool(1).ok()
        } else {
            None
        };
        let tool2 = if info.model.is_some_and(|m| m.two_tools) {
            cutter.query_tool(2).ok()
        } else {
            None
        };
        self.usb_probe = Some(UsbProbe { firmware, status: status_str, tool1, tool2 });
    }

    fn send_job(&mut self, editor: &Editor, status: &mut String) {
        let job = match self.build_job(editor) {
            Ok(j) => j,
            Err(e) => {
                *status = e;
                return;
            }
        };
        self.last_summary = Some(job_summary(&job));
        let origin = self.origin(editor);
        let mut virtual_cutter = None;
        let handle = match self.target {
            OutputTarget::Virtual => {
                let (vc, h) = VirtualCutter::new();
                virtual_cutter = Some(h);
                let opts = RunOptions { poll_interval: Duration::from_millis(20), ..RunOptions::default() };
                spawn_cut_job(vc, job, opts)
            }
            OutputTarget::File => {
                let Some(mut path) = rfd::FileDialog::new()
                    .set_title("Export GPGL cut job")
                    .add_filter("GPGL job", &["gpgl"])
                    .set_file_name("job.gpgl")
                    .save_file()
                else {
                    return;
                };
                if path.extension().is_none() {
                    path.set_extension("gpgl");
                }
                match FileTransport::create(&path) {
                    Ok(t) => {
                        let opts = RunOptions { poll_interval: Duration::from_millis(1), ..RunOptions::default() };
                        spawn_cut_job(t, job, opts)
                    }
                    Err(e) => {
                        *status = format!("Could not create {}: {e}", path.display());
                        return;
                    }
                }
            }
            OutputTarget::Usb => {
                if !ss_device::USB_AVAILABLE {
                    *status = ss_device::USB_UNAVAILABLE_MESSAGE.into();
                    return;
                }
                let Some(info) = self.devices.get(self.selected_usb).cloned() else {
                    *status = "No USB cutter selected — click Refresh USB first".into();
                    return;
                };
                if let Some(m) = info.model
                    && editor.doc.page.width_mm > m.width_mm + 0.5
                {
                    *status = format!("Page is wider than {} can cut ({:.0} mm)", m.name, m.width_mm);
                    return;
                }
                match UsbTransport::open(&info) {
                    Ok(t) => spawn_cut_job(t, job, RunOptions::default()),
                    Err(e) => {
                        *status = format!("Cannot open {}: {e}", info.name());
                        return;
                    }
                }
            }
        };
        *status = match self.target {
            OutputTarget::Virtual => "Running job on Virtual Cutter…".into(),
            OutputTarget::File => "Writing .gpgl job file…".into(),
            OutputTarget::Usb => "Sending job to USB cutter…".into(),
        };
        self.running = Some(Running { handle, virtual_cutter, origin, progress: 0.0, state: "Starting…".into() });
    }

    /// Processes background job events. Returns a new tool-path overlay for the canvas when ready.
    pub fn poll(&mut self, ctx: &egui::Context, status: &mut String) -> Option<Vec<Vec<Point>>> {
        let mut finished = false;
        if let Some(run) = &mut self.running {
            for ev in run.handle.events.try_iter() {
                match &ev {
                    JobEvent::Connected { device, firmware } => {
                        run.state = match firmware {
                            Some(f) => format!("Connected to {device} ({f})"),
                            None => format!("Connected to {device}"),
                        };
                    }
                    JobEvent::WaitingForMedia => run.state = "Waiting for media…".into(),
                    JobEvent::Sending { sent, total } => {
                        run.progress = if *total == 0 { 1.0 } else { *sent as f32 / *total as f32 };
                        run.state = format!("Sending {sent} / {total} bytes");
                    }
                    JobEvent::Registering => run.state = "Searching for registration marks…".into(),
                    JobEvent::Registered => run.state = "Registration marks aligned".into(),
                    JobEvent::Finishing => run.state = "Simulating cut…".into(),
                    JobEvent::Finished => *status = "Job finished".into(),
                    JobEvent::Cancelled => *status = "Job cancelled".into(),
                    JobEvent::Failed(e) => *status = format!("Job failed: {e}"),
                }
                if ev.is_terminal() {
                    finished = true;
                    if ev == JobEvent::Finished
                        && let Some(v) = &run.virtual_cutter
                    {
                        self.pending_overlay = Some(to_page(v.simulation().strokes, run.origin));
                    }
                }
            }
            if !finished {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if finished {
            self.running = None;
        }
        self.pending_overlay.take()
    }

    pub fn ui(&mut self, ui: &mut Ui, editor: &Editor, status: &mut String) {
        let busy = self.running.is_some();
        ui.add_enabled_ui(!busy, |ui| {
            self.cut_mode_ui(ui);
            ui.separator();
            self.step_tabs(ui);
            ui.separator();
            match self.step {
                SendStep::Material => self.material_ui(ui),
                SendStep::Action => self.action_ui(ui, editor),
                SendStep::Send => self.send_ui(ui, editor, status),
            }
            ui.separator();
            self.output_ui(ui, editor, status);
        });
        if let Some(run) = &self.running {
            ui.separator();
            ui.label(&run.state);
            ui.add(egui::ProgressBar::new(run.progress).show_percentage());
            if ui.button("Cancel").clicked() {
                run.handle.cancel();
            }
        }
        if let Some(sum) = &self.last_summary {
            ui.weak(sum);
        }
    }

    /// How the design is split into cutting passes. Shown above every step of the wizard.
    fn cut_mode_ui(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Cut Mode:");
            for mode in [Mode::Simple, Mode::Line, Mode::Fill, Mode::Layer] {
                ui.selectable_value(&mut self.mode, mode, mode.label());
            }
        });
    }

    fn step_tabs(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.step, SendStep::Material, "Material (1)");
            ui.selectable_value(&mut self.step, SendStep::Action, "Action (2)");
            ui.selectable_value(&mut self.step, SendStep::Send, "Send (3)");
            ui.add_enabled(false, egui::Button::new("⚙ Advanced")).on_hover_text("Advanced Send options are not yet wired");
        });
    }

    fn go_next(&mut self) {
        self.step = match self.step {
            SendStep::Material => SendStep::Action,
            SendStep::Action | SendStep::Send => SendStep::Send,
        };
    }

    fn go_previous(&mut self) {
        self.step = match self.step {
            SendStep::Material | SendStep::Action => SendStep::Material,
            SendStep::Send => SendStep::Action,
        };
    }

    fn navigation(&mut self, ui: &mut Ui, previous: bool, next_enabled: bool) {
        let mut movement = None;
        ui.horizontal(|ui| {
            if previous && ui.button("< Previous").clicked() {
                movement = Some(-1);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(next_enabled, egui::Button::new("Next >")).clicked() {
                    movement = Some(1);
                }
            });
        });
        match movement {
            Some(1) => self.go_next(),
            Some(-1) => self.go_previous(),
            _ => {}
        }
    }

    fn material_name(&self) -> &str {
        self.custom_material.as_deref().unwrap_or(MATERIALS[self.material].name)
    }

    fn material_ui(&mut self, ui: &mut Ui) {
        ui.add_space(12.0);
        ui.label("Select your material type:");
        let selected_name = self.material_name().to_owned();
        let mut selected = None;
        egui::ComboBox::from_id_salt("v5-material").selected_text(selected_name).width(210.0).show_ui(ui, |ui| {
            for (index, material) in MATERIALS.iter().enumerate() {
                if ui
                    .selectable_label(self.custom_material.is_none() && self.material == index, material.name)
                    .clicked()
                {
                    selected = Some(index);
                }
            }
            if let Some(custom) = &self.custom_material {
                let _ = ui.selectable_label(true, custom);
            }
        });
        if let Some(index) = selected {
            self.material = index;
            self.custom_material = None;
            self.condition = MATERIALS[index];
            self.edited = false;
            self.saved = false;
        }
        ui.add_space(18.0);
        ui.separator();
        ui.add_space(18.0);
        ui.label("Not finding your material type?");
        if ui.button("＋ Add new material type").clicked() {
            self.custom_material = Some("User Defined Material".into());
            self.condition = MATERIALS[self.material];
            self.edited = false;
            self.saved = false;
        }
        ui.add_space(12.0);
        self.navigation(ui, false, true);
    }

    fn action_ui(&mut self, ui: &mut Ui, editor: &Editor) {
        ui.label("Select what action would you like to perform:");
        if self.mode == Mode::Simple {
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut self.action, CutAction::NoCut, "No Cut");
                ui.radio_value(&mut self.action, CutAction::Cut, "Cut");
                ui.radio_value(&mut self.action, CutAction::CutEdge, "Cut Edge");
                ui.radio_value(&mut self.action, CutAction::Perforate, "Perforate");
                ui.radio_value(&mut self.action, CutAction::Sketch, "Sketch");
            });
        } else {
            self.action_groups_ui(ui, editor);
        }
        self.condition_ui(ui);
        self.navigation(ui, true, true);
    }

    fn action_groups_ui(&mut self, ui: &mut Ui, editor: &Editor) {
        let mode = self.mode;
        let groups = groups(editor, mode);
        self.groups.retain(|(group_mode, key), _| *group_mode != mode || groups.contains_key(key));
        let order = self.ordered_keys(editor, mode);
        self.group_order.insert(mode, order.clone());

        if order.is_empty() {
            ui.weak("No visible vector objects.");
            return;
        }
        let global: Condition = self.condition.into();
        let mut swap: Option<(usize, usize)> = None;
        egui::ScrollArea::vertical().id_salt("v5-action-groups").max_height(320.0).show(ui, |ui| {
            let len = order.len();
            for (idx, key) in order.iter().enumerate() {
                let Some(&(color, count)) = groups.get(key) else { continue };
                let settings = self.groups.entry((mode, key.clone())).or_default();
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        if ui.add_enabled(idx > 0, egui::Button::new("▲").small()).clicked() {
                            swap = Some((idx, idx - 1));
                        }
                        if ui.add_enabled(idx + 1 < len, egui::Button::new("▼").small()).clicked() {
                            swap = Some((idx, idx + 1));
                        }
                        ui.checkbox(&mut settings.enabled, "Cut").on_hover_text("Turn this group off to leave it out of the job");
                        color_swatch(ui, color);
                        let pieces = if count == 1 { "piece" } else { "pieces" };
                        ui.label(format!("{key} ({count} {pieces})"));
                        if settings.pause_after {
                            ui.label("⏸");
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt(("v5-group-action", mode, key))
                            .selected_text(cut_action_label(settings.action))
                            .width(72.0)
                            .show_ui(ui, |ui| {
                                for action in [CutAction::Cut, CutAction::CutEdge, CutAction::Perforate, CutAction::Sketch, CutAction::NoCut] {
                                    ui.selectable_value(&mut settings.action, action, cut_action_label(action));
                                }
                            });
                        ui.radio_value(&mut settings.tool, 1, "Tool 1");
                        ui.radio_value(&mut settings.tool, 2, "Tool 2");
                    });
                    ui.horizontal_wrapped(|ui| {
                        if mode == Mode::Fill && color.is_some() {
                            ui.checkbox(&mut settings.auto_weld, "Auto-Weld")
                                .on_hover_text("Merge overlapping pieces of this color into one outline before cutting");
                        }
                        ui.checkbox(&mut settings.pause_after, "Pause after")
                            .on_hover_text("Stop here so you can load the next sheet of cardstock");
                    });
                    egui::CollapsingHeader::new(if settings.condition.is_some() { "Cutting settings (custom)" } else { "Cutting settings" })
                        .id_salt(("v5-group-condition", mode, key))
                        .show(ui, |ui| {
                            let mut c = settings.condition.unwrap_or(global);
                            let mut changed = false;
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Force");
                                changed |= ui.add(egui::DragValue::new(&mut c.force).range(2..=33)).changed();
                                ui.label("Speed");
                                changed |= ui.add(egui::DragValue::new(&mut c.speed).range(1..=10)).changed();
                                ui.label("Passes");
                                changed |= ui.add(egui::DragValue::new(&mut c.passes).range(1..=5)).changed();
                                ui.label("Blade Depth");
                                changed |= ui.add(egui::DragValue::new(&mut c.blade_depth).speed(0.1).range(0.1..=0.9).fixed_decimals(1)).changed();
                            });
                            if changed {
                                settings.condition = Some(c);
                            }
                            if settings.condition.is_some() && ui.small_button("Use material settings").clicked() {
                                settings.condition = None;
                            }
                        });
                });
            }
        });
        if let Some((a, b)) = swap
            && let Some(list) = self.group_order.get_mut(&mode)
        {
            list.swap(a, b);
        }
    }

    fn condition_ui(&mut self, ui: &mut Ui) {
        ui.separator();
        let name = self.material_name().to_owned();
        let heading = if self.edited { format!("{name}* (User Edited Setting)") } else { name };
        let mut restore = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(heading);
            restore = ui.button("Restore Default Settings").clicked();
        });
        if restore {
            self.condition = MATERIALS[self.material];
            self.overcut = true;
            self.edited = false;
            self.saved = false;
        }

        let mut speed = self.condition.speed;
        let mut thickness = self.condition.force;
        let mut passes = self.condition.passes.clamp(1, 5);
        let mut overcut = self.overcut;
        let mut blade_depth = self.condition.blade_depth;
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label("Speed");
                    changed |= ui.add(egui::DragValue::new(&mut speed).range(1..=10)).changed();
                });
                ui.horizontal(|ui| {
                    ui.label("Thickness").on_hover_text("V5 Thickness corresponds to cutter force (1–33)");
                    changed |= ui.add(egui::DragValue::new(&mut thickness).range(2..=33)).changed();
                });
                ui.horizontal(|ui| {
                    ui.label("Passes");
                    changed |= ui.add(egui::DragValue::new(&mut passes).range(1..=5)).changed();
                });
                changed |= ui.checkbox(&mut overcut, "Line Segment Overcut △").changed();
            });
            ui.vertical(|ui| {
                ui.label("Blade Depth");
                changed |= ui
                    .add(egui::DragValue::new(&mut blade_depth).speed(0.1).range(0.1..=0.9).fixed_decimals(1))
                    .changed();
            });
        });
        if changed {
            self.condition.speed = speed;
            self.condition.force = thickness;
            self.condition.passes = passes;
            self.condition.blade_depth = blade_depth;
            self.overcut = overcut;
            self.edited = true;
            self.saved = false;
        }
        if ui.button(if self.saved { "Saved ✓" } else { "Save Settings" }).clicked() {
            self.saved = true;
        }
    }

    fn send_ui(&mut self, ui: &mut Ui, editor: &Editor, status: &mut String) {
        ui.label("Set up to send to Silhouette:");
        ui.label("Step 1: Place your material onto the cutting mat as shown in the preview");
        ui.label("Step 2: Adjust the rollers to the 13\" CAMEO mat setting");
        ui.label("Step 3: Load the mat into Silhouette using the machine's \"Load Mat\" button");
        ui.label("Step 4: Load the BLADE into Tool 1 (red) or a pen into Tool 2 (blue)");
        ui.separator();
        ui.heading("Registration Marks");
        let enabled = editor.doc.page.registration.is_some();
        ui.label(format!("Page registration marks: {}.", if enabled { "ON" } else { "OFF" }));
        if enabled {
            ui.checkbox(&mut self.use_registration, "Align job to registration marks");
            ui.add_enabled(
                self.use_registration,
                egui::Checkbox::new(&mut self.auto_search, "Automatic mark search (uncheck for manual)"),
            );
        }
        ui.separator();
        ui.heading("Send to the Silhouette:");
        ui.label("Run on the Virtual Cutter or export a .gpgl job file below.");
        ui.vertical_centered(|ui| {
            if ui.button("Send").clicked() {
                self.send_job(editor, status);
            }
        });
        ui.add_space(8.0);
        self.navigation(ui, true, false);
    }

    fn output_ui(&mut self, ui: &mut Ui, editor: &Editor, status: &mut String) {
        ui.heading("Send to:");
        ui.radio_value(&mut self.target, OutputTarget::Virtual, "Virtual Cutter (simulate)");
        ui.radio_value(&mut self.target, OutputTarget::File, "Export .gpgl File…");
        ui.radio_value(&mut self.target, OutputTarget::Usb, "USB Cutter");

        if self.target == OutputTarget::Usb && !ss_device::USB_AVAILABLE {
            ui.colored_label(egui::Color32::from_rgb(235, 170, 80), ss_device::USB_UNAVAILABLE_MESSAGE);
        } else if self.target == OutputTarget::Usb {
            ui.horizontal(|ui| {
                if ui.button("Refresh USB").clicked() {
                    self.refresh_usb();
                }
                if !self.devices.is_empty() && ui.button("Probe").clicked() {
                    self.probe_usb();
                }
            });
            if self.devices.is_empty() {
                ui.weak("No USB cutters scanned — plug in a cutter and click Refresh USB.");
            } else {
                let current_label = self
                    .devices
                    .get(self.selected_usb)
                    .map_or_else(|| "Select cutter…".into(), |d| format!("{} ({:04x}:{:04x})", d.name(), d.vendor_id, d.product_id));
                let mut changed_dev = false;
                egui::ComboBox::from_id_salt("usb-device-select")
                    .selected_text(current_label)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for (i, d) in self.devices.iter().enumerate() {
                            let label = format!("{i}: {} ({:04x}:{:04x})", d.name(), d.vendor_id, d.product_id);
                            changed_dev |= ui.selectable_value(&mut self.selected_usb, i, label).changed();
                        }
                    });
                if changed_dev {
                    self.probe_usb();
                }
            }
            if let Some(err) = &self.usb_error {
                ui.colored_label(egui::Color32::from_rgb(235, 100, 100), err);
            }
            if let Some(p) = &self.usb_probe {
                let fw = p.firmware.as_deref().unwrap_or("<unknown>");
                ui.weak(format!("Firmware: {fw}  |  Status: {}", p.status));
                if let Some(t1) = &p.tool1 {
                    ui.weak(format!("Carriage 1: {t1:?}"));
                }
                if let Some(t2) = &p.tool2 {
                    ui.weak(format!("Carriage 2: {t2:?}"));
                }
            }
        }

        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(self.material_name().to_owned());
                ui.weak(format!("Force {}  |  Speed {}", self.condition.force, self.condition.speed));
                ui.weak(format!(
                    "Passes {}  |  Depth {:.1} mm",
                    self.condition.passes, self.condition.blade_depth
                ));
            });
            ui.vertical(|ui| {
                ui.radio_value(&mut self.output_tool, 1, "Blade / Tool 1");
                ui.radio_value(&mut self.output_tool, 2, "Pen / Tool 2");
            });
        });

        if ui.checkbox(&mut self.show_preview, "Tool Path Preview").changed() {
            self.refresh_preview(editor, status);
        }
        if self.show_preview && ui.button("Refresh Preview").clicked() {
            self.refresh_preview(editor, status);
        }

        if self.target == OutputTarget::Usb {
            let dev_name = self
                .devices
                .get(self.selected_usb)
                .map_or_else(|| "No USB cutter selected".to_owned(), |d| d.name().to_owned());
            let tool_note = self
                .usb_probe
                .as_ref()
                .and_then(|p| p.tool1.as_ref())
                .map_or_else(|| "Unprobed".to_owned(), |t| format!("{t:?}"));
            let proto = self.protocol();
            ui.group(|ui| {
                ui.strong("Pre-Send Summary");
                ui.small(format!("Target: {dev_name} ({proto:?})"));
                ui.small(format!(
                    "Force: {}  |  Speed: {}  |  Passes: {}  |  Tool 1: {tool_note}",
                    self.condition.force, self.condition.speed, self.condition.passes
                ));
            });
        }

        let width = ui.available_width();
        let can_send = self.target != OutputTarget::Usb || self.devices.get(self.selected_usb).is_some();
        let label = match self.target {
            OutputTarget::Virtual => "Run Virtual Cutter",
            OutputTarget::File => "Export .gpgl File…",
            OutputTarget::Usb => "Send to USB Cutter",
        };
        if ui.add_enabled(can_send, egui::Button::new(label).min_size(egui::vec2(width, 32.0))).clicked() {
            self.send_job(editor, status);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_doc::{Document, Layer, Object};
    use ss_geom::{Rect, Shape};

    #[test]
    fn reference_materials_fit_resource_bounds() {
        for m in MATERIALS {
            assert!((2..=33).contains(&m.force));
            assert!((1..=10).contains(&m.speed));
            assert!((1..=2).contains(&m.passes));
            assert!((0.1..=0.9).contains(&m.blade_depth));
        }
        let c = MockSendPanel::default().condition;
        assert_eq!((c.force, c.speed, c.passes, c.blade_depth), (20, 4, 1, 0.3));
    }

    #[test]
    fn grouping_uses_line_or_fill_without_mutating_document() {
        let mut editor = Editor::new(Document::default());
        let layer = editor.doc.default_layer();
        for fill in [None, Some(Rgba::rgb(0, 0, 255))] {
            let mut o = Object::path("Shape", layer, BezPath::new());
            o.style.fill = fill;
            editor.add(o);
        }
        let before = editor.doc.clone();
        assert_eq!(groups(&editor, Mode::Line).len(), 1);
        assert_eq!(groups(&editor, Mode::Fill).len(), 2);
        assert_eq!(groups(&editor, Mode::Layer).len(), 1);
        assert_eq!(editor.doc, before);
    }

    #[test]
    fn wizard_navigation_and_defaults_match_the_v5_flow() {
        let mut panel = MockSendPanel::default();
        assert_eq!(panel.step, SendStep::Material);
        assert_eq!(panel.mode, Mode::Line);
        panel.go_next();
        assert_eq!(panel.step, SendStep::Action);
        panel.go_next();
        assert_eq!(panel.step, SendStep::Send);
        panel.go_next();
        assert_eq!(panel.step, SendStep::Send);
        panel.go_previous();
        assert_eq!(panel.step, SendStep::Action);
        panel.go_previous();
        assert_eq!(panel.step, SendStep::Material);
        panel.go_previous();
        assert_eq!(panel.step, SendStep::Material);
    }

    #[test]
    fn material_customization_and_restoration() {
        let mut panel = MockSendPanel::default();
        assert_eq!(panel.material_name(), "Cardstock");
        panel.custom_material = Some("My Glitter Vinyl".into());
        assert_eq!(panel.material_name(), "My Glitter Vinyl");
        panel.condition.force = 30;
        panel.edited = true;
        assert_eq!(panel.condition.force, 30);
        assert!(panel.edited);
    }

    #[test]
    fn multi_group_line_color_job_encodes_per_group_tools_and_pauses() {
        let mut editor = Editor::new(Document::default());
        let l2 = Layer::new("Sketch");
        let l2_id = l2.id;
        editor.doc.layers.push(l2);
        let l1 = editor.doc.default_layer();

        let mut red = Object::path("Cut", l1, Rect::new(20.0, 20.0, 40.0, 40.0).to_path(0.0));
        red.style.stroke = Rgba::RED;
        editor.add(red);

        let mut blue = Object::path("Sketch", l2_id, Rect::new(50.0, 20.0, 70.0, 40.0).to_path(0.0));
        blue.style.stroke = Rgba::rgb(0, 0, 255);
        editor.add(blue);

        let mut panel = MockSendPanel::default();
        panel.groups.insert(
            (Mode::Line, Rgba::RED.to_hex()),
            GroupSettings { pause_after: true, ..GroupSettings::default() },
        );
        panel.groups.insert(
            (Mode::Line, Rgba::rgb(0, 0, 255).to_hex()),
            GroupSettings { action: CutAction::Sketch, tool: 2, ..GroupSettings::default() },
        );
        panel.group_order.insert(Mode::Line, vec![Rgba::RED.to_hex(), Rgba::rgb(0, 0, 255).to_hex()]);

        let job = panel.build_job(&editor).unwrap();
        let sim = ss_gpgl::simulate(&job.bytes);
        assert!(sim.errors.is_empty());
        assert_eq!(sim.strokes.len(), 2);
        assert_eq!(sim.tool_holder, Some(2));
        assert_eq!(sim.blade_depth, Some(3));
        assert_eq!(sim.homes, 2);
    }

    fn filled_square(editor: &mut Editor, x: f64, y: f64, fill: Option<Rgba>) {
        let layer = editor.doc.default_layer();
        let mut o = Object::path("Piece", layer, Rect::new(x, y, x + 20.0, y + 20.0).to_path(0.0));
        o.style.fill = fill;
        editor.add(o);
    }

    #[test]
    fn by_fill_color_groups_weld_overlaps_and_use_per_group_conditions() {
        let (red, blue) = (Rgba::rgb(200, 30, 30), Rgba::rgb(20, 60, 200));
        let mut editor = Editor::new(Document::default());
        filled_square(&mut editor, 10.0, 10.0, Some(red));
        filled_square(&mut editor, 20.0, 10.0, Some(red)); // overlaps the first red piece
        filled_square(&mut editor, 100.0, 10.0, Some(blue));
        filled_square(&mut editor, 150.0, 10.0, None);

        let mut panel = MockSendPanel { mode: Mode::Fill, ..MockSendPanel::default() };
        let found = groups(&editor, Mode::Fill);
        assert_eq!(found.len(), 3);
        assert_eq!(found[&red.to_hex()].1, 2);
        assert_eq!(found[NO_FILL_GROUP], (None, 1));

        // Defaults: every group is cut, each piece separately.
        let stages = panel.build_stages(&editor);
        assert_eq!(stages.iter().map(|s| s.paths.len()).sum::<usize>(), 4);

        let red_key = (Mode::Fill, red.to_hex());
        panel.groups.insert(red_key.clone(), GroupSettings { auto_weld: true, pause_after: true, ..GroupSettings::default() });
        panel.groups.insert(
            (Mode::Fill, blue.to_hex()),
            GroupSettings { condition: Some(Condition { force: 7, speed: 2, passes: 2, blade_depth: 0.8 }), ..GroupSettings::default() },
        );
        panel.groups.insert((Mode::Fill, NO_FILL_GROUP.into()), GroupSettings { enabled: false, ..GroupSettings::default() });
        panel.group_order.insert(Mode::Fill, vec![blue.to_hex(), red.to_hex(), NO_FILL_GROUP.into()]);

        let stages = panel.build_stages(&editor);
        assert_eq!(stages.len(), 2, "the unfilled group is switched off");
        let (blue_stage, red_stage) = (&stages[0], &stages[1]);
        assert_eq!(blue_stage.paths.len(), 1);
        assert_eq!((blue_stage.tool.force, blue_stage.tool.speed, blue_stage.tool.passes, blue_stage.tool.blade_depth), (7, 2, 2, Some(8)));
        assert!(!blue_stage.pause_after);
        assert_eq!(red_stage.paths.len(), 1, "two overlapping red pieces weld into one outline");
        assert!(red_stage.pause_after);
        assert_eq!((red_stage.tool.force, red_stage.tool.speed), (20, 4), "other groups keep the material settings");
        let merged = ss_geom::Shape::bounding_box(&red_stage.paths[0]);
        assert!((merged.x0 - 10.0).abs() < 0.05 && (merged.x1 - 40.0).abs() < 0.05, "{merged:?}");

        // Welding is a cut-time operation: the document is untouched, and the job still encodes.
        assert_eq!(editor.doc.objects.len(), 4);
        let job = panel.build_job(&editor).unwrap();
        let sim = ss_gpgl::simulate(&job.bytes);
        assert!(sim.errors.is_empty());
        assert_eq!(sim.strokes.len(), 3, "blue cuts twice (2 passes) and the welded red once");

        // Auto-weld never merges separate pieces that do not touch, and only applies by fill color.
        panel.groups.insert((Mode::Fill, blue.to_hex()), GroupSettings { auto_weld: true, ..GroupSettings::default() });
        assert_eq!(panel.build_stages(&editor)[0].paths.len(), 1);
        panel.mode = Mode::Line;
        assert_eq!(panel.build_stages(&editor).iter().map(|s| s.paths.len()).sum::<usize>(), 4, "line mode ignores fill groups");
    }

    #[test]
    fn cut_mode_labels_cover_simple_line_fill_and_layer() {
        let labels: Vec<_> = [Mode::Simple, Mode::Line, Mode::Fill, Mode::Layer].map(Mode::label).into();
        assert_eq!(labels, ["Simple", "By Line Color", "By Fill Color", "By Layer"]);
    }

    #[test]
    fn usb_era3_protocol_and_manual_blade_depth_gating_without_hardware() {
        let mut panel = MockSendPanel::default();
        assert!(panel.devices.is_empty());
        assert_eq!(panel.protocol(), Protocol::Classic);

        let cameo4 = ss_device::find_model(0x0b4d, 0x1137).expect("Cameo 4 in model table");
        panel.devices.push(UsbDeviceInfo {
            bus: 1,
            address: 2,
            vendor_id: 0x0b4d,
            product_id: 0x1137,
            model: Some(cameo4),
        });
        panel.target = OutputTarget::Usb;
        assert_eq!(panel.protocol(), Protocol::Era3);

        panel.usb_probe = Some(UsbProbe {
            firmware: Some("CAMEO 4 V1.20".into()),
            status: "Ready".into(),
            tool1: Some(DetectedTool::ManualBlade),
            tool2: Some(DetectedTool::Empty),
        });
        assert_eq!(panel.tool_settings(CutAction::Cut, 1).blade_depth, None);

        panel.usb_probe.as_mut().unwrap().tool1 = Some(DetectedTool::AutoBlade);
        assert_eq!(panel.tool_settings(CutAction::Cut, 1).blade_depth, Some(3));
    }
}
