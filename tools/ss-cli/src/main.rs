//! ss-cli: inspect, convert and send Silhouette design files from the command line.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use ss_device::{FileTransport, JobEvent, RunOptions, UsbTransport, VirtualCutter, spawn_cut_job};
use ss_doc::{CutAction, Document, ObjectKind, TextData};
use ss_gpgl::{EndAction, JobSettings, OffMedia, Perforation, Registration, Tool, ToolSettings};

#[derive(Parser)]
#[command(name = "ss-cli", version, about = "Shadowbox Studio command-line tools")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List connected USB cutters.
    Devices,
    /// Query firmware, status, and optical tool sensors on a connected USB cutter.
    Probe {
        /// Device index from `ss-cli devices`.
        #[arg(default_value_t = 0)]
        index: usize,
    },
    /// Show page, layer and object information about design files.
    Inspect {
        /// Design files (.studio3, .studio, .scut/.scut2-.scut6, .ecal, .svg, .svgz, .dxf, .craft, .ssrs).
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Print one JSON object per file instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Convert a design file to another format, chosen by the output extension
    /// (.ssrs, .svg, .svgz, .dxf, .craft).
    Convert {
        input: PathBuf,
        output: PathBuf,
    },
    /// Convert every design file in a folder.
    Batch {
        /// Folder to convert.
        dir: PathBuf,
        /// Output format.
        #[arg(long, value_enum)]
        to: BatchFormat,
        /// Output folder (default: next to each input file).
        #[arg(long, short)]
        out: Option<PathBuf>,
        /// Also convert files in subfolders.
        #[arg(long, short)]
        recursive: bool,
        /// Replace output files that already exist.
        #[arg(long)]
        overwrite: bool,
    },
    /// List the font families available for text.
    Fonts,
    /// Lay out text with an installed font and save it as a design.
    Text {
        /// The text; use \n for a line break.
        text: String,
        /// Font family (falls back to a similar installed font).
        #[arg(long, default_value = "Sans")]
        font: String,
        /// Em size in mm.
        #[arg(long, default_value = "20")]
        size: f64,
        #[arg(long)]
        bold: bool,
        #[arg(long)]
        italic: bool,
        /// Extra space between letters, mm.
        #[arg(long, default_value = "0")]
        letter_spacing: f64,
        /// Line spacing as a multiple of the font's line height.
        #[arg(long, default_value = "1")]
        line_spacing: f64,
        /// Store outlines as plain paths instead of editable text.
        #[arg(long)]
        outline: bool,
        /// Output file (.svg, .dxf, .craft, .ssrs).
        #[arg(long, short)]
        output: PathBuf,
    },
    /// Render a design to a JPEG or PNG preview (format chosen by the output extension).
    Render {
        input: PathBuf,
        /// Output image (.jpg, .jpeg or .png).
        #[arg(long, short)]
        output: PathBuf,
        /// Resolution, dots per inch.
        #[arg(long, default_value_t = ss_formats::raster::DEFAULT_DPI)]
        dpi: f64,
        /// JPEG quality, 1-100.
        #[arg(long, default_value_t = ss_formats::raster::DEFAULT_JPEG_QUALITY)]
        quality: u8,
        /// Leave the page transparent instead of white (PNG only).
        #[arg(long)]
        transparent: bool,
        /// Do not draw the document's background image.
        #[arg(long)]
        no_background: bool,
        /// `mat`: the page only (default). `all`: grow the picture to include every object, such
        /// as pieces parked off the mat.
        #[arg(long, value_enum, default_value = "mat")]
        bounds: BoundsArg,
    },
    /// Make a dimension sheet: every element once, with its size in inches above it.
    Dimensions {
        input: PathBuf,
        /// Output image (.jpg, .jpeg or .png).
        #[arg(long, short)]
        output: PathBuf,
        #[arg(long, default_value_t = ss_formats::raster::DEFAULT_DPI)]
        dpi: f64,
        #[arg(long, default_value_t = ss_formats::raster::DEFAULT_JPEG_QUALITY)]
        quality: u8,
        /// Show identical pieces together under one label, such as `5"X5" ALL 4 PIECES`.
        #[arg(long)]
        group_repeats: bool,
        #[command(flatten)]
        sheet: SheetArgs,
    },
    /// Write a kit folder: SVG, preview JPEG and (for `--kind kit`) the dimension sheet.
    KitExport {
        input: PathBuf,
        /// Folder to write into (created if needed).
        #[arg(long)]
        out_dir: PathBuf,
        /// Base name of the files, e.g. `Hearts` gives `Hearts_Kit.svg`.
        #[arg(long)]
        name: String,
        /// `kit`: SVG, JPEG and dimension sheet. `paper`: SVG and JPEG only.
        #[arg(long, value_enum, default_value = "kit")]
        kind: KitKindArg,
        #[arg(long, default_value_t = ss_formats::raster::DEFAULT_DPI)]
        dpi: f64,
        #[arg(long, default_value_t = ss_formats::raster::DEFAULT_JPEG_QUALITY)]
        quality: u8,
        /// Label every piece on the dimension sheet instead of grouping identical ones.
        #[arg(long)]
        no_group_repeats: bool,
        /// Area of the SVG and preview JPEG: `mat` (the page) or `all` (every object, so pieces
        /// parked off the mat are kept). Defaults to `all` for `--kind kit` and `mat` for `paper`.
        #[arg(long, value_enum)]
        bounds: Option<BoundsArg>,
        #[command(flatten)]
        sheet: SheetArgs,
    },
    /// Encode a design as a cut job and send it to a cutter, a file, or the virtual cutter.
    Send {
        /// Design file to cut.
        file: PathBuf,
        /// Where the job goes: `usb` (first cutter found), `usb:N` (N-th listed), `virtual`, or `file`.
        #[arg(long, default_value = "usb")]
        to: String,
        /// Output file for `--to file`.
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// Which lines to process.
        #[arg(long, value_enum, default_value = "cut")]
        lines: LinesArg,
        /// Blade force, 1-33.
        #[arg(long, default_value = "10")]
        force: u32,
        /// Speed, 1-10.
        #[arg(long, default_value = "5")]
        speed: u32,
        /// Cut each path this many times.
        #[arg(long, default_value = "1")]
        passes: u32,
        /// Blade offset in cutter units (1/20 mm); 18 for the standard blade.
        #[arg(long, default_value = "18")]
        blade_offset: u32,
        /// Extra cut past the start of closed paths, mm.
        #[arg(long, default_value = "0")]
        overcut: f64,
        /// Geometry outside the page: refuse, skip, or clip it.
        #[arg(long, value_enum, default_value = "error")]
        off_media: OffMediaArg,
        /// Disable cut-order optimisation.
        #[arg(long)]
        no_optimize: bool,
        /// Perforation as CUT,GAP in mm (only with --lines perforate).
        #[arg(long, value_parser = parse_perforation)]
        perforation: Option<Perforation>,
        /// What the carriage does at the end.
        #[arg(long, value_enum, default_value = "home")]
        end: EndArg,
        /// Grip the media harder while feeding.
        #[arg(long)]
        track_enhancing: bool,
        /// Print & Cut (experimental): register on the printed marks first. Uses the
        /// document's marks, or the default layout when it has none.
        #[arg(long)]
        regmarks: bool,
        /// Let the cutter search for the marks automatically instead of positioning the tool
        /// over the first mark by hand.
        #[arg(long, requires = "regmarks")]
        auto_search: bool,
        /// Only encode the job and print statistics; do not send anything.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum LinesArg {
    Cut,
    Sketch,
    Perforate,
}

impl LinesArg {
    fn actions(self) -> &'static [CutAction] {
        match self {
            Self::Cut => &[CutAction::Cut, CutAction::CutEdge],
            Self::Sketch => &[CutAction::Sketch],
            Self::Perforate => &[CutAction::Perforate],
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum OffMediaArg {
    Error,
    Skip,
    Clip,
}

impl From<OffMediaArg> for OffMedia {
    fn from(v: OffMediaArg) -> Self {
        match v {
            OffMediaArg::Error => Self::Error,
            OffMediaArg::Skip => Self::SkipOutside,
            OffMediaArg::Clip => Self::Clip,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum BatchFormat {
    Svg,
    Svgz,
    Dxf,
    Craft,
    Ssrs,
}

impl BatchFormat {
    fn extension(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Svgz => "svgz",
            Self::Dxf => "dxf",
            Self::Craft => "craft",
            Self::Ssrs => ss_doc::NATIVE_EXTENSION,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum EndArg {
    Home,
    Feed,
    Stay,
}

fn parse_perforation(s: &str) -> Result<Perforation, String> {
    let (cut, gap) = s.split_once(',').ok_or("expected CUT,GAP in millimeters")?;
    let cut_mm: f64 = cut.parse().map_err(|_| "invalid cut length")?;
    let gap_mm: f64 = gap.parse().map_err(|_| "invalid gap length")?;
    if cut_mm <= 0.0 || gap_mm <= 0.0 {
        return Err("lengths must be positive".into());
    }
    Ok(Perforation { cut_mm, gap_mm })
}

fn devices() -> Result<()> {
    let devs = ss_device::enumerate()?;
    if devs.is_empty() {
        println!("No cutters found. Check the USB cable, power, and the udev rule.");
        return Ok(());
    }
    for (i, d) in devs.iter().enumerate() {
        println!("{i}: {} ({:04x}:{:04x}, bus {} address {})", d.name(), d.vendor_id, d.product_id, d.bus, d.address);
    }
    Ok(())
}

fn probe(index: usize) -> Result<()> {
    let devs = ss_device::enumerate()?;
    let Some(info) = devs.get(index) else {
        if devs.is_empty() {
            bail!("No cutters found. Check the USB cable, power, and the udev rule.");
        }
        bail!("no cutter #{index}; `ss-cli devices` lists {}", devs.len());
    };
    let transport = UsbTransport::open(info).with_context(|| format!("cannot open {}", info.name()))?;
    let mut cutter = ss_device::Cutter::new(transport);
    let era = info.model.map_or(ss_device::ProtocolEra::Classic, |m| m.era);
    let firmware = if era == ss_device::ProtocolEra::Era3 {
        cutter.wakeup().or_else(|_| cutter.firmware())?
    } else {
        cutter.firmware()?
    };
    let status = cutter.status()?;
    println!("device:   {} ({:04x}:{:04x})", info.name(), info.vendor_id, info.product_id);
    println!("era:      {era:?}");
    println!("firmware: {}", firmware.as_deref().unwrap_or("<none>"));
    println!("status:   {status:?}");
    if era == ss_device::ProtocolEra::Era3 || info.model.is_some_and(|m| m.two_tools) {
        match cutter.query_tool(1) {
            Ok(t) => println!("tool 1:   {t:?}"),
            Err(e) => println!("tool 1:   error ({e})"),
        }
        if info.model.is_some_and(|m| m.two_tools) {
            match cutter.query_tool(2) {
                Ok(t) => println!("tool 2:   {t:?}"),
                Err(e) => println!("tool 2:   error ({e})"),
            }
        }
    }
    Ok(())
}

fn summarize(doc: &Document) -> serde_json::Value {
    let kind = |o: &ss_doc::Object| match &o.kind {
        ObjectKind::Path { .. } => "path",
        ObjectKind::Text { .. } => "text",
        ObjectKind::Group { .. } => "group",
        ObjectKind::Image(_) => "image",
    };
    let mut by_kind = serde_json::Map::new();
    let mut by_cut = serde_json::Map::new();
    let mut elements = 0usize;
    let bump = |m: &mut serde_json::Map<String, serde_json::Value>, k: &str| {
        let v = m.entry(k.to_string()).or_insert(0.into());
        *v = v.as_i64().unwrap_or(0).saturating_add(1).into();
    };
    for o in &doc.objects {
        bump(&mut by_kind, kind(o));
        bump(&mut by_cut, &format!("{:?}", o.cut));
        if let ObjectKind::Path { path, .. } = &o.kind {
            elements += path.elements().len();
        }
    }
    serde_json::json!({
        "page_mm": [doc.page.width_mm, doc.page.height_mm],
        "media": doc.page.media,
        "layers": doc.layers.iter().map(|l| serde_json::json!({
            "name": l.name,
            "visible": l.visible,
            "locked": l.locked,
            "objects": doc.objects.iter().filter(|o| o.layer == l.id).count(),
        })).collect::<Vec<_>>(),
        "objects": doc.objects.len(),
        "by_kind": by_kind,
        "by_cut_action": by_cut,
        "path_elements": elements,
        "bounds_mm": doc.bounds().map(|r| [r.x0, r.y0, r.x1, r.y1]),
        "registration_marks": doc.page.registration.is_some(),
        "background": doc.background.is_some(),
    })
}

fn inspect(files: &[PathBuf], json: bool) -> Result<()> {
    let mut failed = false;
    for f in files {
        match ss_formats::open(f) {
            Ok(doc) => {
                let s = summarize(&doc);
                if json {
                    let mut s = s;
                    s["file"] = f.display().to_string().into();
                    println!("{}", serde_json::to_string(&s)?);
                } else {
                    println!("{}:", f.display());
                    println!("  page: {:.1} x {:.1} mm ({})", s["page_mm"][0].as_f64().unwrap_or(0.0), s["page_mm"][1].as_f64().unwrap_or(0.0), s["media"].as_str().unwrap_or("?"));
                    println!("  layers: {}", doc.layers.len());
                    println!("  objects: {} ({})", s["objects"], serde_json::to_string(&s["by_cut_action"])?);
                    println!("  kinds: {}", serde_json::to_string(&s["by_kind"])?);
                    if let Some(b) = &s["bounds_mm"].as_array() {
                        println!("  bounds: ({:.1}, {:.1}) - ({:.1}, {:.1}) mm", b[0], b[1], b[2], b[3]);
                    }
                    if let Some(r) = &doc.page.registration {
                        println!("  registration marks: inset {:.1} mm, length {:.1} mm", r.inset_mm, r.length_mm);
                    }
                    if doc.background.is_some() {
                        println!("  background image: yes");
                    }
                }
            }
            Err(e) => {
                eprintln!("{}: {e}", f.display());
                failed = true;
            }
        }
    }
    if failed { bail!("some files could not be opened"); }
    Ok(())
}

fn convert(input: &Path, output: &Path) -> Result<()> {
    let doc = ss_formats::open(input).with_context(|| format!("cannot open {}", input.display()))?;
    let n = doc.objects.len();
    ss_formats::save(&doc, output).with_context(|| format!("cannot write {}", output.display()))?;
    println!("{} -> {} ({n} objects)", input.display(), output.display());
    Ok(())
}

const DESIGN_EXTENSIONS: &[&str] =
    &["studio3", "studio", "svg", "svgz", "dxf", "craft", ss_doc::NATIVE_EXTENSION, "scut", "scut2", "scut3", "scut4", "scut5", "scut6", "ecal"];

fn design_files(dir: &Path, recursive: bool) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).with_context(|| format!("cannot read {}", d.display()))? {
            let p = e?.path();
            if p.is_dir() {
                if recursive {
                    stack.push(p);
                }
            } else if p.extension().is_some_and(|x| DESIGN_EXTENSIONS.iter().any(|d| x.eq_ignore_ascii_case(d))) {
                out.push(p);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn batch(dir: &Path, to: BatchFormat, out: Option<&Path>, recursive: bool, overwrite: bool) -> Result<()> {
    if let Some(o) = out {
        std::fs::create_dir_all(o).with_context(|| format!("cannot create {}", o.display()))?;
    }
    let ext = to.extension();
    let (mut done, mut skipped, mut failed) = (0, 0, Vec::new());
    for input in design_files(dir, recursive)? {
        if input.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)) {
            continue;
        }
        let target = match out {
            // Keep the folder structure so equal names in different subfolders do not collide.
            Some(o) => o.join(input.strip_prefix(dir).unwrap_or(&input)).with_extension(ext),
            None => input.with_extension(ext),
        };
        if target.exists() && !overwrite {
            println!("skip {} (exists; use --overwrite)", target.display());
            skipped += 1;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let result = ss_formats::open(&input).map_err(anyhow::Error::from).and_then(|doc| {
            ss_formats::save(&doc, &target)?;
            Ok(doc.objects.len())
        });
        match result {
            Ok(n) => {
                println!("{} -> {} ({n} objects)", input.display(), target.display());
                done += 1;
            }
            Err(e) => {
                eprintln!("{}: {e}", input.display());
                failed.push(input);
            }
        }
    }
    println!("converted {done}, skipped {skipped}, failed {}", failed.len());
    if !failed.is_empty() {
        bail!("{} file(s) could not be converted", failed.len());
    }
    Ok(())
}

fn fonts() -> Result<()> {
    let lib = ss_text::FontLibrary::system();
    if lib.is_empty() {
        bail!("no fonts found; install a font package such as ttf-dejavu");
    }
    for f in lib.families() {
        println!("{f}");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn text_cmd(text: &str, font: &str, size_mm: f64, bold: bool, italic: bool, letter_spacing_mm: f64, line_spacing: f64, outline: bool, output: &Path) -> Result<()> {
    let data = TextData { text: text.replace("\\n", "\n"), font_family: font.into(), size_mm, bold, italic, letter_spacing_mm, line_spacing, path: None };
    let lib = ss_text::FontLibrary::system();
    let laid = lib.layout(&data)?;
    if laid.missing_glyphs > 0 {
        eprintln!("warning: {} has no glyph for {} character(s)", laid.face.family, laid.missing_glyphs);
    }
    let mut doc = Document::default();
    let layer = doc.default_layer();
    let mut obj = ss_doc::Object::text(layer, data, laid.outlines);
    let m = doc.page.margin_mm;
    obj.transform = ss_geom::Affine::translate((m, m));
    doc.objects.push(obj);
    if outline {
        let id = doc.objects[0].id;
        let mut ed = ss_doc::Editor::new(doc);
        ed.selection = vec![id];
        ed.convert_text_to_paths()?;
        doc = ed.doc;
    }
    ss_formats::save(&doc, output).with_context(|| format!("cannot write {}", output.display()))?;
    println!("{} via {}: {:.1} x {:.1} mm -> {}", text.replace('\n', " "), laid.face.family, laid.width_mm, laid.height_mm, output.display());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn send(
    file: &Path,
    to: &str,
    output: Option<PathBuf>,
    lines: LinesArg,
    force: u32,
    speed: u32,
    passes: u32,
    blade_offset: u32,
    overcut: f64,
    off_media: OffMediaArg,
    no_optimize: bool,
    perforation: Option<Perforation>,
    end: EndArg,
    track_enhancing: bool,
    regmarks: bool,
    auto_search: bool,
    dry_run: bool,
) -> Result<()> {
    let doc = ss_formats::open(file).with_context(|| format!("cannot open {}", file.display()))?;
    let registration = if regmarks {
        let marks = doc.page.registration.unwrap_or_default();
        marks.validate(&doc.page).map_err(|e| anyhow::anyhow!(e))?;
        println!("print & cut (experimental): marks {:.1} mm from the edges; {} search", marks.inset_mm, if auto_search { "automatic" } else { "manual" });
        Some(Registration::from_marks(&marks, &doc.page, auto_search))
    } else {
        if doc.page.registration.is_some() {
            println!("note: the design has registration marks; add --regmarks to align the cut to a printed sheet");
        }
        None
    };
    let paths = ss_gpgl::document_paths(&doc, lines.actions());
    if paths.is_empty() {
        bail!("no matching lines in {}; check the objects' cut actions", file.display());
    }
    let pen = matches!(lines, LinesArg::Sketch);
    let (kind, index) = to.split_once(':').map_or((to, None), |(k, v)| (k, v.parse().ok()));
    let usb_info = if kind == "usb" && !dry_run {
        let devs = ss_device::enumerate()?;
        let i = index.unwrap_or(0);
        let Some(info) = devs.get(i).cloned() else {
            if devs.is_empty() {
                bail!("no cutter found; use `--to virtual` or `--to file` to test without hardware");
            }
            bail!("no cutter #{i}; `ss-cli devices` lists {}", devs.len());
        };
        if let Some(m) = info.model
            && doc.page.width_mm > m.width_mm + 0.5
        {
            bail!("the page is wider than the {} can cut ({:.0} mm)", m.name, m.width_mm);
        }
        Some(info)
    } else {
        None
    };

    let protocol = usb_info
        .as_ref()
        .and_then(|info| info.model)
        .map_or(ss_gpgl::Protocol::Classic, |m| m.gpgl_protocol());

    let settings = JobSettings {
        media_mm: (doc.page.width_mm, doc.page.height_mm),
        tool: ToolSettings {
            tool: if pen { Tool::Pen } else { Tool::Blade },
            force,
            speed,
            passes,
            blade_offset: if pen { 0 } else { blade_offset },
            overcut_mm: if pen { 0.0 } else { overcut },
            tool_holder: None,
            blade_depth: None,
        },
        track_enhancing,
        end: match end {
            EndArg::Home => EndAction::Home,
            EndArg::Feed => EndAction::FeedOut { mm: doc.page.height_mm },
            EndArg::Stay => EndAction::Stay,
        },
        off_media: off_media.into(),
        optimize_order: !no_optimize,
        perforation: if matches!(lines, LinesArg::Perforate) { perforation.or(Some(Perforation { cut_mm: 2.0, gap_mm: 1.0 })) } else { None },
        registration,
        protocol,
        ..JobSettings::default()
    };
    let job = ss_gpgl::encode(&paths, &settings).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    println!(
        "job: {} strokes, {:.0} mm cut, {:.0} mm travel, {} commands ({} bytes)",
        job.stats.strokes, job.stats.cut_mm, job.stats.travel_mm, job.stats.commands, job.bytes.len()
    );
    if dry_run {
        return Ok(());
    }

    match kind {
        "virtual" => {
            let (vc, handle) = VirtualCutter::new();
            run(spawn_cut_job(vc, job.clone(), RunOptions { poll_interval: Duration::from_millis(20), ..RunOptions::default() }))?;
            let sim = handle.simulation();
            println!("virtual cutter: {} strokes, {:.0} mm cut, {:.0} mm travel", sim.strokes.len(), job.stats.cut_mm, sim.travel_mm);
            if !sim.errors.is_empty() || !sim.unknown.is_empty() {
                println!("  warnings: {} malformed, {} unknown commands", sim.errors.len(), sim.unknown.len());
            }
        }
        "file" => {
            let path = output.unwrap_or_else(|| PathBuf::from("job.gpgl"));
            let t = FileTransport::create(&path).with_context(|| format!("cannot create {}", path.display()))?;
            run(spawn_cut_job(t, job, RunOptions { poll_interval: Duration::from_millis(1), ..RunOptions::default() }))?;
            println!("wrote {}", path.display());
        }
        "usb" => {
            let info = usb_info.expect("resolved above");
            println!("sending to {} (Ctrl-C to stop between chunks)", info.name());
            let t = UsbTransport::open(&info).with_context(|| format!("cannot open {}", info.name()))?;
            run(spawn_cut_job(t, job, RunOptions::default()))?;
        }
        other => bail!("unknown target {other:?}; expected usb, usb:N, virtual or file"),
    }
    Ok(())
}

/// Streams job events and returns an error if the job fails.
fn run(handle: ss_device::JobHandle) -> Result<()> {
    let mut failed = None;
    for ev in handle.events {
        match &ev {
            JobEvent::Connected { device, firmware } => {
                println!("connected: {device}{}", firmware.as_ref().map_or(String::new(), |f| format!(" (firmware {f})")));
            }
            JobEvent::WaitingForMedia => println!("load the mat or media into the cutter"),
            JobEvent::Sending { sent, total } => {
                print!("\rsending {sent}/{total} bytes   ");
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
            JobEvent::Registering => println!("\nlooking for the registration marks"),
            JobEvent::Registered => println!("marks found"),
            JobEvent::Finishing => println!("\ncutting; waiting for the cutter to finish"),
            JobEvent::Finished => println!("\nfinished"),
            JobEvent::Cancelled => println!("\ncancelled"),
            JobEvent::Failed(e) => failed = Some(e.clone()),
        }
        if ev.is_terminal() {
            break;
        }
    }
    if let Some(e) = failed { bail!(e); }
    Ok(())
}

fn system_fonts() -> Result<ss_text::FontLibrary> {
    let lib = ss_text::FontLibrary::system();
    if lib.is_empty() {
        bail!("no fonts found; install a font package such as ttf-dejavu");
    }
    Ok(lib)
}
/// Options shared by every command that builds a dimension sheet.
#[derive(clap::Args, Clone, Debug)]
struct SheetArgs {
    /// Plural noun for grouped labels, for example `hearts`.
    #[arg(long)]
    group_label: Option<String>,
    /// Leave out every object on this layer (repeatable).
    #[arg(long = "exclude-layer")]
    exclude_layer: Vec<String>,
    /// Round sizes to a multiple of this many inches (0.25, 0.1 or 0.05).
    #[arg(long, default_value_t = ss_formats::dimension_sheet::DEFAULT_ROUNDING_STEP_IN)]
    step: f64,
    /// Skip pieces whose longest side is under this many inches (pattern dots and specks).
    #[arg(long = "min-size", default_value_t = ss_formats::dimension_sheet::DEFAULT_MIN_PIECE_IN)]
    min_size: f64,
    /// Also measure placed pictures, which are skipped by default.
    #[arg(long)]
    include_images: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum BoundsArg {
    /// The mat / page rectangle.
    Mat,
    /// Every visible object plus a margin, never smaller than the page.
    All,
}

impl From<BoundsArg> for ss_formats::bounds::ExportBounds {
    fn from(b: BoundsArg) -> Self {
        match b {
            BoundsArg::Mat => Self::MatPage,
            BoundsArg::All => Self::all_objects(),
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum KitKindArg {
    Kit,
    Paper,
}

impl From<KitKindArg> for ss_formats::kit::KitKind {
    fn from(k: KitKindArg) -> Self {
        match k {
            KitKindArg::Kit => Self::Kit,
            KitKindArg::Paper => Self::Paper,
        }
    }
}

fn open_design(input: &Path) -> Result<Document> {
    ss_formats::open(input).with_context(|| format!("cannot open {}", input.display()))
}

fn render_cmd(input: &Path, output: &Path, dpi: f64, quality: u8, transparent: bool, no_background: bool, bounds: BoundsArg) -> Result<()> {
    use ss_formats::raster::{Backdrop, ImageFormat, RasterOptions};
    let format = ImageFormat::from_path(output).with_context(|| format!("{}: the output must end in .jpg, .jpeg or .png", output.display()))?;
    if transparent && format == ImageFormat::Jpeg {
        bail!("--transparent needs a .png output; JPEG has no transparency");
    }
    let doc = open_design(input)?;
    let opts = RasterOptions { dpi, backdrop: if transparent { Backdrop::Transparent } else { Backdrop::White }, include_background: !no_background, bounds: bounds.into(), ..RasterOptions::default() };
    let img = ss_formats::raster::render_document(&doc, &opts)?;
    img.save(output, quality).with_context(|| format!("cannot write {}", output.display()))?;
    println!("{} -> {} ({} x {} px at {dpi} dpi)", input.display(), output.display(), img.width, img.height);
    Ok(())
}

fn sheet_options(doc: &Document, group_repeats: bool, args: &SheetArgs) -> Result<ss_formats::dimension_sheet::SheetOptions> {
    if !args.step.is_finite() || args.step <= 0.0 {
        bail!("--step must be a positive number of inches such as 0.25");
    }
    if !args.min_size.is_finite() || args.min_size < 0.0 {
        bail!("--min-size must be zero or more inches");
    }
    let mut opts = ss_formats::dimension_sheet::SheetOptions {
        group_repeats,
        group_label: args.group_label.clone(),
        rounding_step_in: args.step,
        min_piece_in: args.min_size,
        include_images: args.include_images,
        ..Default::default()
    };
    for name in &args.exclude_layer {
        let ids = ss_formats::dimension_sheet::layers_named(doc, name);
        if ids.is_empty() {
            let known: Vec<&str> = doc.layers.iter().map(|l| l.name.as_str()).collect();
            bail!("no layer named {name:?}; layers are: {}", known.join(", "));
        }
        opts.exclude_layers.extend(ids);
    }
    Ok(opts)
}

fn dimensions_cmd(input: &Path, output: &Path, dpi: f64, quality: u8, group_repeats: bool, args: &SheetArgs, fonts: &ss_text::FontLibrary) -> Result<()> {
    let doc = open_design(input)?;
    let opts = sheet_options(&doc, group_repeats, args)?;
    let sheet = ss_formats::dimension_sheet::build_sheet(&doc, &opts, fonts)?;
    ss_formats::dimension_sheet::export_sheet(&doc, output, &opts, fonts, dpi, quality)?;
    for item in &sheet.items {
        println!("  {}", item.label);
    }
    println!("{} -> {} ({} items)", input.display(), output.display(), sheet.items.len());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn kit_export_cmd(
    input: &Path,
    out_dir: &Path,
    name: &str,
    kind: KitKindArg,
    dpi: f64,
    quality: u8,
    no_group_repeats: bool,
    bounds: Option<BoundsArg>,
    args: &SheetArgs,
    fonts: Option<&ss_text::FontLibrary>,
) -> Result<()> {
    let doc = open_design(input)?;
    let mut opts = ss_formats::kit::KitOptions::new(name, kind.into());
    opts.dpi = dpi;
    opts.jpeg_quality = quality;
    if let Some(b) = bounds {
        opts.bounds = b.into();
    }
    opts.sheet = sheet_options(&doc, !no_group_repeats, args)?;
    for p in ss_formats::kit::export_kit(&doc, out_dir, &opts, fonts)? {
        println!("wrote {}", p.display());
    }
    Ok(())
}
fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Devices => devices(),
        Cmd::Probe { index } => probe(index),
        Cmd::Inspect { files, json } => inspect(&files, json),
        Cmd::Convert { input, output } => convert(&input, &output),
        Cmd::Batch { dir, to, out, recursive, overwrite } => batch(&dir, to, out.as_deref(), recursive, overwrite),
        Cmd::Fonts => fonts(),
        Cmd::Text { text, font, size, bold, italic, letter_spacing, line_spacing, outline, output } => {
            text_cmd(&text, &font, size, bold, italic, letter_spacing, line_spacing, outline, &output)
        }
        Cmd::Render { input, output, dpi, quality, transparent, no_background, bounds } => render_cmd(&input, &output, dpi, quality, transparent, no_background, bounds),
        Cmd::Dimensions { input, output, dpi, quality, group_repeats, sheet } => dimensions_cmd(&input, &output, dpi, quality, group_repeats, &sheet, &system_fonts()?),
        Cmd::KitExport { input, out_dir, name, kind, dpi, quality, no_group_repeats, bounds, sheet } => {
            // Only the full kit draws labels, so only it needs to scan the installed fonts.
            let fonts = matches!(kind, KitKindArg::Kit).then(system_fonts).transpose()?;
            kit_export_cmd(&input, &out_dir, &name, kind, dpi, quality, no_group_repeats, bounds, &sheet, fonts.as_ref())
        }
        Cmd::Send {
            file,
            to,
            output,
            lines,
            force,
            speed,
            passes,
            blade_offset,
            overcut,
            off_media,
            no_optimize,
            perforation,
            end,
            track_enhancing,
            regmarks,
            auto_search,
            dry_run,
        } => send(
            &file,
            &to,
            output,
            lines,
            force,
            speed,
            passes,
            blade_offset,
            overcut,
            off_media,
            no_optimize,
            perforation,
            end,
            track_enhancing,
            regmarks,
            auto_search,
            dry_run,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_doc::{Layer, Object, Rgba, Style};
    use ss_geom::{Rect, Shape as _};

    fn fonts() -> ss_text::FontLibrary {
        ss_text::FontLibrary::from_data([epaint_default_fonts::UBUNTU_LIGHT.to_vec()])
    }

    fn design(dir: &Path) -> PathBuf {
        let mut doc = Document::default();
        let l = doc.default_layer();
        let overlay = Layer::new("Overlay");
        let overlay_id = overlay.id;
        doc.layers.push(overlay);
        for (i, layer) in [l, l, overlay_id].into_iter().enumerate() {
            let x = 20.0 + i as f64 * 70.0;
            let mut o = Object::path(format!("Piece {i}"), layer, Rect::new(x, 20.0, x + 60.0, 80.0).to_path(0.0));
            o.style = Style::paper(Rgba::rgb(200, 40 * i as u8, 60));
            doc.objects.push(o);
        }
        let path = dir.join("design.ssrs");
        ss_formats::save(&doc, &path).unwrap();
        path
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sscli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn render_writes_jpeg_and_png_and_rejects_transparent_jpeg() {
        let dir = temp("render");
        let input = design(&dir);
        render_cmd(&input, &dir.join("a.jpg"), 40.0, 92, false, false, BoundsArg::Mat).unwrap();
        render_cmd(&input, &dir.join("b.png"), 40.0, 92, true, true, BoundsArg::Mat).unwrap();
        assert_eq!(&std::fs::read(dir.join("a.jpg")).unwrap()[..2], b"\xFF\xD8");
        let png = image::load_from_memory(&std::fs::read(dir.join("b.png")).unwrap()).unwrap().to_rgba8();
        assert_eq!(png.get_pixel(1, 1)[3], 0, "transparent page");
        assert!(render_cmd(&input, &dir.join("c.jpg"), 40.0, 92, true, false, BoundsArg::Mat).is_err());
        assert!(render_cmd(&input, &dir.join("c.bmp"), 40.0, 92, false, false, BoundsArg::Mat).is_err());
        assert!(render_cmd(&input, &dir.join("c.png"), 5000.0, 92, false, false, BoundsArg::Mat).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Like `design`, plus a piece parked right of the 12 x 12 in mat.
    fn design_with_off_mat_piece(dir: &Path) -> PathBuf {
        let mut doc = ss_formats::open(&design(dir)).unwrap();
        let l = doc.default_layer();
        let x = doc.page.width_mm + 40.0;
        let mut o = Object::path("Parked", l, Rect::new(x, 20.0, x + 60.0, 80.0).to_path(0.0));
        o.style = Style::paper(Rgba::rgb(0, 0, 255));
        doc.objects.push(o);
        let path = dir.join("off-mat.ssrs");
        ss_formats::save(&doc, &path).unwrap();
        path
    }

    #[test]
    fn render_bounds_mat_clips_off_mat_pieces_and_all_keeps_them() {
        let dir = temp("render-bounds");
        let input = design_with_off_mat_piece(&dir);
        render_cmd(&input, &dir.join("mat.png"), 20.0, 92, false, false, BoundsArg::Mat).unwrap();
        render_cmd(&input, &dir.join("all.png"), 20.0, 92, false, false, BoundsArg::All).unwrap();
        let mat = image::open(dir.join("mat.png")).unwrap().to_rgba8();
        let all = image::open(dir.join("all.png")).unwrap().to_rgba8();
        assert_eq!(mat.width(), (304.8_f64 * 20.0 / 25.4).round() as u32);
        assert!(all.width() > mat.width(), "{} vs {}", all.width(), mat.width());
        let blue = |img: &image::RgbaImage| img.pixels().filter(|p| p[2] > 200 && p[0] < 60).count();
        assert_eq!(blue(&mat), 0);
        assert!(blue(&all) > 50);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn args() -> SheetArgs {
        SheetArgs { group_label: None, exclude_layer: Vec::new(), step: 0.25, min_size: 0.5, include_images: false }
    }

    #[test]
    fn sheet_options_default_to_quarter_inches_and_filters() {
        use clap::Parser as _;
        let cli = Cli::try_parse_from(["ss-cli", "dimensions", "in.studio3", "-o", "out.jpg"]).unwrap();
        let Cmd::Dimensions { sheet, .. } = cli.cmd else { panic!("dimensions") };
        assert_eq!((sheet.step, sheet.min_size, sheet.include_images), (0.25, 0.5, false));
        let cli = Cli::try_parse_from(["ss-cli", "dimensions", "in.studio3", "-o", "out.jpg", "--step", "0.1", "--min-size", "1.5", "--include-images"]).unwrap();
        let Cmd::Dimensions { sheet, .. } = cli.cmd else { panic!("dimensions") };
        assert_eq!((sheet.step, sheet.min_size, sheet.include_images), (0.1, 1.5, true));

        let dir = temp("sheet-opts");
        let doc = ss_formats::open(&design(&dir)).unwrap();
        let opts = sheet_options(&doc, false, &args()).unwrap();
        assert_eq!((opts.rounding_step_in, opts.min_piece_in, opts.include_images), (0.25, 0.5, false));
        let sheet = ss_formats::dimension_sheet::build_sheet(&doc, &opts, &fonts()).unwrap();
        assert!(sheet.items.iter().all(|i| i.label == "2.25\"X2.25\""), "{:?}", sheet.items.iter().map(|i| &i.label).collect::<Vec<_>>());

        // A big minimum size filters every piece out; bad numbers are rejected.
        let none = SheetArgs { min_size: 5.0, ..args() };
        let opts = sheet_options(&doc, false, &none).unwrap();
        assert!(ss_formats::dimension_sheet::build_sheet(&doc, &opts, &fonts()).is_err());
        assert!(sheet_options(&doc, false, &SheetArgs { step: 0.0, ..args() }).is_err());
        assert!(sheet_options(&doc, false, &SheetArgs { min_size: -1.0, ..args() }).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dimensions_honors_layer_exclusion_and_unknown_layers_fail() {
        let dir = temp("dims");
        let input = design(&dir);
        let exclude = SheetArgs { group_label: Some("pieces".into()), exclude_layer: vec!["overlay".into()], ..args() };
        dimensions_cmd(&input, &dir.join("d.jpg"), 30.0, 90, true, &exclude, &fonts()).unwrap();
        assert!(std::fs::metadata(dir.join("d.jpg")).unwrap().len() > 500);
        let unknown = SheetArgs { exclude_layer: vec!["nope".into()], ..args() };
        let err = dimensions_cmd(&input, &dir.join("e.jpg"), 30.0, 90, false, &unknown, &fonts()).unwrap_err();
        assert!(err.to_string().contains("no layer named"), "{err}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn kit_export_creates_every_expected_file() {
        let dir = temp("kit");
        let input = design(&dir);
        let out = dir.join("kits");
        kit_export_cmd(&input, &out, "Hearts", KitKindArg::Kit, 30.0, 90, false, None, &args(), Some(&fonts())).unwrap();
        for name in ["Hearts_Kit.svg", "Hearts_Kit.jpg", "Hearts_Dimensions.jpg"] {
            assert!(std::fs::metadata(out.join(name)).unwrap().len() > 100, "{name}");
        }
        let paper = dir.join("paper");
        kit_export_cmd(&input, &paper, "Hearts", KitKindArg::Paper, 30.0, 90, false, None, &args(), None).unwrap();
        for name in ["Hearts_Paper.svg", "Hearts_Paper.jpg"] {
            assert!(std::fs::metadata(paper.join(name)).unwrap().len() > 100, "{name}");
        }
        assert_eq!(std::fs::read_dir(&paper).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn kit_export_bounds_default_by_kind_and_can_be_overridden() {
        let dir = temp("kit-bounds");
        let input = design_with_off_mat_piece(&dir);
        let view_w = |svg: &Path| {
            let s = std::fs::read_to_string(svg).unwrap();
            let vb = s.split("viewBox=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
            vb.split(' ').nth(2).unwrap().parse::<f64>().unwrap()
        };
        kit_export_cmd(&input, &dir.join("k"), "Fox", KitKindArg::Kit, 20.0, 90, false, None, &args(), Some(&fonts())).unwrap();
        kit_export_cmd(&input, &dir.join("p"), "Fox", KitKindArg::Paper, 20.0, 90, false, None, &args(), None).unwrap();
        kit_export_cmd(&input, &dir.join("m"), "Fox", KitKindArg::Kit, 20.0, 90, false, Some(BoundsArg::Mat), &args(), Some(&fonts())).unwrap();
        assert!(view_w(&dir.join("k/Fox_Kit.svg")) > 304.9, "kit defaults to all objects");
        assert!((view_w(&dir.join("p/Fox_Paper.svg")) - 304.8).abs() < 0.01, "paper defaults to the mat");
        assert!((view_w(&dir.join("m/Fox_Kit.svg")) - 304.8).abs() < 0.01, "--bounds mat overrides the kit default");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
