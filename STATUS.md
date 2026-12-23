# Project Status

A snapshot of what has been verified and how. Last updated with the **Windows portability and
Sure Cuts A Lot / eCAL import round**: direct USB cutting moved behind an optional `usb` Cargo
feature (default on Linux, a no-op on other targets, so Windows and macOS builds need no
`libusb`; without it the Send panel shows "Direct USB cutting is currently Linux-only; use Save
as GPGL or export SVG/Kit files"), `.github/workflows/release.yml` (manual or `v*` tag builds of
portable Linux and Windows archives) and `ci.yml` (`cargo check --workspace` on Ubuntu and
Windows), and `ss-formats::scut`, a reader for `.scut`, `.scut2`–`.scut6` and `.ecal`. Before
that, the V5 editing round: **UI
Scale** (View → UI Scale presets from 80 % to 200 %, `Ctrl+Alt+=` / `Ctrl+Alt+-` /
`Ctrl+Alt+0` to step or reset, clamped to 75–200 % and saved with the settings; the document
tabs scroll sideways so they never cover **Design | Send**, and the tool rail scrolls when it
outgrows the window), four new tools (**Rounded Rectangle** `U`, **Polygon / Star** `G`,
**Pen** `P`, with Polyline moving to `O`, and **Style Eyedropper** `I`), the full **Modify**
set (Object → Modify: **Subtract All**, **Crop** and **Divide** join Weld, Subtract and
Intersect; **Simplify Path…** previews live point counts), **rulers, guides and smart
snapping**, **Fit Text to Path** (Start / Vertical offset, Flip, Release, overflow warning)
and **Nest Selected on Mat…** (3 mm padding, 90° rotation, reports how many pieces fit and
parks the rest beside the mat). Before that, real-file fixes found on
`101 DOGS.studio3`: the right drawer no longer clips its left edge (resizable, 310 px default,
stacked slider labels), exports always draw hairline cut lines and outline white pieces on
the Dimension Sheet, the Dimension Sheet rounds to quarter inches and skips specks, degenerate
paths and placed pictures (with a selection-only mode), and `ExportBounds` (`Mat / Page` or
`All objects`) keeps off-mat pieces in the Kit SVG and JPEG. Before that, the production
export set: a raster renderer (`ss-formats::raster`, JPEG/PNG at a chosen DPI), the
**Dimension Sheet** (`ss-formats::dimension_sheet`), the **Kit Package** export
(`ss-formats::kit`), the `ss-cli render`, `dimensions` and `kit-export` commands, the
matching File-menu dialogs in `ss-app`, and tool-specific mouse cursors. Before that, the UI overhaul in
`ss-app`: **Design | Send** mode tabs at the right of the tab bar, a Quick-Access bar,
a left tool icon rail, a right icon dock with a single drawer (all drawers closed on
launch), American English throughout, and `Fill interior holes` now off by default.
Before that: the size-limited `Fill interior holes` (`Max hole (px)`), the
stray-contour fix, non-destructive image color adjustments, the interactive
drag-select `Crop Image`, and the **Image Effects** panel. Before that: the perceptual (OKLab) Magic
Wand and the rename to **Shadowbox Studio** (binary `shadowbox-studio`; config
moved from `silhouette-studio` to `shadowbox-studio` XDG directories on first launch).

## Summary

| Area | State | Evidence |
|---|---|---|
| Editing, canvas, layers | Stable | Editor unit tests; GUI exercised under Xvfb |
| V5 tool rail and dock | Working | `Edit Points`, `Knife`, `Eraser`, and `Auto-Trace` unit-tested in `ss-geom` and `ss-doc`; wired in `ss-app` |
| Text tool | Working | `ss-text` unit tests; created, edited and restyled in the GUI |
| Images, background, Auto-Trace | Working | Real-file tests (612 placed images in 137 files); Gaussian pre-smoothed (`Scale`) sub-pixel Marching Squares, `Trace & Detach`, Magic Wand (`W`), drag-select `Crop Image`, non-destructive `ImageAdjustments` (saturation/contrast/brightness), and non-destructive `Extract to Layer` (`consumed_mask`) tested in `ss-geom`, `ss-doc` and `ss-app` |
| Paper-piecing Extract to Layer | Working | `Style::paper` fills (opaque sampled color + 0.55× darker outline), `ExtractTarget::{NewLayer, Append}`, source pinned to back, base layer under earlier layers, `Editor::knockout_background` + `ss_geom::trace::exterior_background_mask`; unit-tested in `ss-geom`, `ss-doc`, `ss-app` (`trace_panel` tests) |
| Compound paths & hole editing | Working | `Make Compound Path` (`Ctrl+E`) / `Release Compound Path` (`Ctrl+Shift+E`) from the Object menu, right-click menu and Properties; deleting a point of a 3-point hole removes the hole; unit-tested in `ss-geom` and `ss-doc` |
| Cross-tab clipboard, per-layer SVG | Working | `Workspace` clipboard keeps geometry, paints, cut action and layer name across tabs; SVG export writes one `<g id="layer">` per layer with explicit `fill`/`stroke`; unit-tested in `ss-app` and `ss-formats` |
| Multi-tab documents | Working | `ss-app::workspace` (`Workspace`, `DocumentTab`): per-tab editor, paths, viewport and mat; open-into-tab / replace blank Untitled; dirty close and quit prompts; unit-tested without a display |
| Image, Dimension Sheet & Kit export | Working (CLI exercised; dialogs not seen live) | `ss-formats::raster` (hairline and unfilled paths drawn at least 1.5 px wide, `ExportBounds`) renders solid/gradient/pattern fills, even-odd/non-zero rules, dashed strokes, groups, text, cropped/adjusted images and the page background to JPEG/PNG (11 tests); `dimension_sheet` builds one labeled piece per slot (`5"X5.75"`, or `5"X5" ALL 4 PIECES` when grouped; quarter-inch rounding by default with 0.1" and 0.05" optional; `Min piece size` 0.5" and `0"X0"` filters; placed pictures excluded by default, including the uncut picture-filled frames `.studio3` uses; selection-only mode; white pieces outlined `#333333` at 1.75 px; layer/object exclusion; 19 tests); `kit` writes `<Name>_Kit.svg/.jpg/_Dimensions.jpg` or `<Name>_Paper.svg/.jpg` atomically; Kit defaults to `ExportBounds::AllObjects` (5 mm margin, `viewBox` widened so off-mat colors are kept), Paper to `MatPage` (5 tests); `bounds` (3 tests) and `svg::export_with` (1 test); `ss-cli` unit tests cover all three commands |
| Tool cursors | Working (unit-tested mapping) | `ss-app::cursors` maps tool and drag state to cursors (crosshair for drawing/Knife/Eraser/Magic Wand, I-beam for Text, Grab/Grabbing for Select/Edit Points/panning/Send, resize cursors on selection and crop handles; 6 tests) |
| `.studio3` / `.studio` reading | Stable | 178 real-world and 39 stock files parsed; gradients, patterns, strokes, and thumbnail fidelity verified against embedded previews |
| `.craft` read/write | Working | Round-trip tests; checked against the companion project's own code |
| `.scut` / `.scut2`–`.scut6` / `.ecal` read | Working (verified on real SCAL 2/3 files) | `ss-formats::scut` (16 unit tests + `tests/scut_real.rs`): tolerant reader for the `<xml version="1.0">` wrapper (no copy of the `<preview data>` base64), gzip/ZIP wrappers, `scal2_data` over the duplicate `scal_data`, nested `layer`/`layer_folder`, groups by `<obj id>`, row-vector transforms, `<outlines emx>` + `<path i s>` coordinate-offset decoding (SCAL 2.3+ / SCAL 3 / eCAL), cubic / quadratic / line outlines, compound even-odd paths, 0xBBGGRR colors, cut/draw type, page size from `material_wu` / `mat_wu` / `mat_size`. SCAL 2/3 files without `mat_wu` are read at **96 units per inch** even though `shape_svg` objects carry `base_unit="72"` (`base_unit` is honored only when an explicit `mat_wu` fixes the scale). Verified on real files (`1 Dad Beer.scut2` matching sibling `1 Dad Beer.svg` at 200.6 × 249.1 mm, `Bowling Party.scut2`, `COW.scut3` at 289.1 × 289.7 mm on a 24 × 12 in mat, and `cow.scut` at 291.8 × 143.3 mm on a 12 × 12 in mat). Files whose decoded points still contradict valid declared bounds return `ScutError::Scrambled`. Registered in format detection, Open/Import dialogs and every `ss-cli` command |
| Windows portable build | Configured, **not yet run on GitHub** | `release.yml` builds `x86_64-pc-windows-msvc` with `--no-default-features` and `ubuntu-latest` with USB; `ci.yml` checks both. `cargo check --workspace --no-default-features` and `cargo tree --no-default-features -i rusb` (no match) were run on Linux; the Windows target itself could not be compiled locally |
| SVG / DXF | Stable | Round-trip tests |
| GPGL encoding | Stable in tests | Golden tests replayed through the interpreter; Era 3 Cameo 4 AutoBlade protocol calibrated from USB capture |
| Print & Cut | **Experimental** | Golden tests against inkscape-silhouette values; virtual cutter only |
| USB cutting | **Cameo 1, 2 & 4 verified live (Linux only); wired in GUI** | Cameo 1 (`0b4d:1121`), Cameo 2 (`0b4d:112b`), and Cameo 4 (`0b4d:1137`, Era 3) verified live via `ss-cli`; GUI Send panel wired for USB scanning, Era 3 tool probing, `Passes (1–5)`, `Blade Depth`, pre-send summary, progress bar, and cancel |

## V5 UI and tool states

The active tool state is owned by the application session via `ss_doc::ToolState`,
tracking `ToolGesture`s with full press, drag and release coordinates in document
millimeters. Switching active tools cleanly cancels any unfinished interaction without
affecting the document history. Double-clicking an ungrouped path enters Edit Points
mode, and double-clicking again returns to Select.

| Tool | Key | State |
|---|---|---|
| Select | V | Working: pick, marquee, move, scale, rotate |
| Edit Points | A | Working: double-click path to enter/exit; drag anchor nodes and cubic Bézier handles live; click segment to insert point; `Delete`/`Backspace` or double-click point to remove; `Break Path`, `Corner`/`Smooth` toggle, `Make Flat`/`Make Curve`, and `Simplify` (with tolerance) in Tool Options and context menu |
| Line, Rectangle, Ellipse | L, R, E | Working: Shift constrains angle/square/circle |
| Rounded Rectangle | U | Working: drag like a rectangle, Shift for a square; corner radius in Tool Options |
| Polygon / Star | G | Working: drag out from the center, Shift keeps a corner up; sides, star toggle and inner ratio in Tool Options |
| Polyline | O | Working: successive clicks, click the first point to close, double-click or Enter to commit |
| Pen | P | Working: click for corners, drag for smooth Bézier curves, click the first point to close; Enter, Esc or double-click finishes |
| Freehand | F | Working: continuous drag with curve fitting and auto-close |
| Text | T | Working: creates text dialog at click position |
| Knife | K | Working: straight-line slice (`Shift` snaps 45°) or `Ctrl`-drag freehand slice; splits closed and open unlocked paths into independent objects as one undo step (`ss_geom::tools::knife_split`) |
| Eraser | X | Working: Round or Square brush (`Tool Options` radius/shape); subtracts swept brush via `i_overlay` preserving `EvenOdd` holes and trimming open paths as one undo step (`ss_geom::tools::erase`) |
| Magic Wand | W | Working: click placed image to select perceptually matching colors (OKLab distance with chroma weighting and alpha; `Tolerance` 0–100, default 10, where 100 is the black-to-white distance; `Point Sample` / `3x3 Average` sampling for paper grain; `Eyedropper` with a live target-color swatch; every click is remembered, so moving `Tolerance`, `Contiguous` or the sample mode re-evaluates the selection live; `Contiguous` toggle, `Shift+Click` add, `Alt+Click` subtract, `Invert Selection`), live highlight + marching-ants contour preview, `Reset Extracted Mask`, `Extract to Layer` / `Extract Outer Base Layer`, `Trace Selection`, `Trace Outer Edge`, and `Trace & Detach` |
| Style Eyedropper | I | Working: click a shape to copy its fill, line color, width and dashes onto the selection (recursively into groups), or to make it the style of the next drawn shapes when nothing is selected |

**Shell layout** (`ss-app::shell`, `icons`, `quick_bar`): the tab bar carries the document tabs on the left and **Design | Send** on the right. In Design mode a Quick-Access bar sits under it (with a selection: W/H with aspect lock, fill and line color chips, Group / Ungroup / Weld / Duplicate / Delete icon buttons; with nothing selected: zoom −/+/Fit/100% and the page/mat summary), a ~44 px tool icon rail (painter-drawn icons, tooltips with name and shortcut) runs down the left, and a ~46 px icon dock on the right opens one ~300 px drawer at a time (title and `×`; clicking the active icon closes it). Every drawer is closed on launch. Send mode hides the rail, dock and Quick-Access bar, makes the canvas view-only (pan/zoom still work) and shows the Send to Cutter panel; switching modes cancels any unfinished drawing gesture and never touches undo history. Drawers: Page Setup (first, then a divider), Properties (with Transform X/Y/W/H, aspect lock, Rotate, Flip H/V), Image Effects, Trace & Magic Wand (opens when `W` is picked and no other drawer is open; adds the Magic Wand's `Tolerance` / `Eyedropper` / sample mode / `Contiguous` / `Invert` / `Clear Selection`), Replicate (directional duplicate, mirror copy, row/col, grid array, Fill Page), Layers, and Tool Options (only while Edit Points or Eraser is active). Older notes below that mention collapsible right-dock panels now refer to these drawers. Previously the dock held Tool Options, Page Setup, Send, Auto-Trace & Magic Wand, Properties (with Transform X/Y/W/H, aspect lock, Rotate, Flip H/V), Replicate (directional duplicate, mirror copy, row/col, grid array, Fill Page), and Layers.

- **UI Scale**: View → UI Scale lists presets from 80 % to 200 % plus Increase, Decrease and Reset (`Ctrl+Alt+=`, `Ctrl+Alt+-`, `Ctrl+Alt+0`; `Ctrl+=`/`-`/`0` still zoom the canvas). The scale is clamped to 75–200 %, saved with the settings and applied on startup. The document tabs sit in a sideways scroll area that yields to **Design | Send** (a headless test drives the real tab bar at 80/100/150 % with twelve tabs), and the tool rail scrolls when a large scale makes it taller than the window.
- **New drawing tools**: Rounded Rectangle (`U`; corner radius in Tool Options), Polygon / Star (`G`; sides, star toggle and inner ratio in Tool Options), Pen (`P`; click for corners, drag for Bézier curves, click the first point to close, Enter/Esc/double-click finishes) and Style Eyedropper (`I`; copies fill, line color, width and dashes from the clicked shape onto the selection, recursively into groups, or makes it the style for the next drawn shapes when nothing is selected). Tool Options opens for the shape tools.
- **Modify operations**: Object → Modify holds Weld, Subtract, Subtract All (every selected shape cuts the rearmost one), Intersect, Crop (the front shape keeps only what it covers of the rest) and Divide (splits along every overlap), each a single undo step. Object → Simplify Path… previews the "before → after" point count live as the tolerance slider moves and applies to every selected path.
- **Rulers, guides and smart snapping**: View → Show rulers / Show guides / Smart snapping, all saved with the settings. Drag out of a ruler to drop a guide; drag it back into the ruler or double-click it to remove it; View → Clear guides removes all. Guides are saved in native project files but never exported or cut. While a selection is dragged, smart snapping aligns its edges and center to guides, the page and other objects and shows amber snap lines; Alt suspends it.
- **Fit Text to Path**: select one text and one path, then Object → Fit Text to Path (or the button in the Properties drawer) lays the letters along the path. The Properties drawer then offers Start and Vertical offsets, Flip to the other side of the path, and Release Text from Path; the status bar warns when letters ran past the end of the path.
- **Nest Selected on Mat…**: Object menu; packs the selected objects' boxes inside the cut border (MaxRects best-short-side-fit, clear of registration marks) with 3 mm padding and optional 90° rotation, as one undo step. The status line reports "Nested N of M objects"; pieces that did not fit wait to the right of the mat. The same controls live in the Replicate drawer.

- **Auto-Trace & Iterative Layer Extraction**: traces any selected placed raster image into `kurbo::BezPath` cut contours (`ss_geom::trace::trace_rgba`), with `Threshold`, `Image smoothing (Scale)` Gaussian pre-filter (`0.0–4.0 px`), `Corner smoothing`, speck-area filter, invert toggle, live canvas preview (`All lines` / `Outer edge`), `Extract to Layer` / `Extract Outer Base Layer` (creates a sampled-color layer and punches extracted pixels into the image's non-destructive `consumed_mask` with optional 1 px dilation in one undo step), `Reset Extracted Mask`, and `Trace` / `Trace Outer Edge` / `Trace & Detach`.

- **Paper-piecing layers**: `Extract to Layer` / `Extract Outer Base Layer` now create opaque, color-filled shapes with a thin darker cut outline (the layer's color is the sampled color). The `Paper layers` dropdown chooses `New Layer`, `Append to Active Layer` or `Append to Matching-Color Layer` (existing layer whose color is within 24 per channel); `Shift`+Extract always appends to the active layer. The source image is moved to the back of the z-order (kept selectable so the Magic Wand keeps working) and the outer base layer slots just above it. `Knockout White Background` flood-fills near-white or transparent pixels connected to the image border into `consumed_mask` at full resolution (`White tolerance` 0–80; enclosed whites stay; one undo step); the `Auto` toggle (off by default) does this once per image when it is picked.
- **Non-destructive Outer Base and solid pieces**: `Extract Outer Base Layer` builds the "Layer — Shadow Base" backing from the outer silhouette and no longer punches the source image (`ExtractOptions::punch = false`); only `Extract to Layer` consumes pixels. `Fill interior holes` (off by default) fills small pinholes inside each extracted piece using `ss_geom::trace::fill_interior_holes(mask, w, h, max_hole_pixels)`; only enclosed holes of at most `Max hole (px)` traced-image pixels (default 250, `DEFAULT_MAX_HOLE_PIXELS`) are filled, so eyes, mouths and outline rings stay as cut-outs, and nothing connected to the image border is ever filled. Holes where another piece was already extracted stay open too; turn the checkbox off to keep every hole. `Trace & Detach` still fills every hole of the subject. After either extract the new shape is selected and the Select tool becomes active so it can be moved immediately. The Auto-Trace preview raster now refreshes when the placed image is moved, scaled, rotated or cropped.
- **Stray contour fix**: extracting a shape that touches the image edge or has several contours no longer adds a long straight line. Marching Squares now closes shapes exactly on the image border (the pad ring mirrors the nearest pixel as background), and the Bézier fitter caps handle lengths to the chord and rejects any curve whose bounds leave its points' box (`ss_geom::fit`), which was what produced the spike from a tiny run.
- **Image Effects panel** (collapsible, right dock, enabled for a selected placed image): **Crop** — `Crop Image` starts a crop session; click-drag on the image draws a new rectangle from the press point, the four corner and four edge amber handles adjust it, the area outside is shaded and a rule-of-thirds grid shows the keep area with its pixel size. `Apply Crop` (or `Enter`) records one undo step (`Crop Image`); `Cancel` (or `Esc`) discards the rectangle without touching the document; `Reset Crop` shows the whole image again. **Color** — `Saturation`, `Contrast` and `Brightness` sliders (−100…100, default 0) update the canvas live and become one undo step when released; `Reset Adjustments` restores the original colors.
- **Non-destructive image adjustments**: `ImageData.adjustments` (`ImageAdjustments`, saved in native files only when not the identity) is applied by `ss_geom::adjust` (saturation scales OKLab chroma so hue and lightness hold; contrast and brightness are linear on sRGB; alpha is untouched) on top of the untouched encoded bytes. `ImageData::adjusted_rgba` keeps one cached adjusted full-resolution RGBA per image (cache keyed on the adjustments and the encoded buffer, cloned with undo snapshots) shared by the canvas texture, the Magic Wand, the tracer and `Knockout White Background`. `consumed_mask` and `crop_rect` are independent of it and stay aligned. When only the colors change, the wand keeps its recorded clicks and re-evaluates them against the new pixels, so the selection, overlay and contours follow the sliders, undo and redo. `SVG`/`.craft` export still embeds the original pixels.
- **Compound paths**: `Make Compound Path` (`Ctrl+E`) merges 2+ selected paths into one even-odd path (first object's style and layer); `Release Compound Path` (`Ctrl+Shift+E`) splits a multi-piece path into one object per subpath on the same layer with the same style, as one undo step. Both are in the Object menu, the canvas right-click menu and the Properties panel. With Edit Points, deleting any point of a three-point hole (or a two-point line) in a compound path now removes that whole subpath instead of failing. Picking inside a hole no longer selects the compound path.
- **Clipboard and SVG layers**: Cut / Copy / Paste use a workspace-wide clipboard, so a design copied in one tab pastes into another with its geometry, fill, stroke, stroke width, cut action and layer; the layer is matched in the target by id, then by name, and created when missing (one undo step). SVG export now walks the stacking order and writes each run of same-layer objects as `<g id="Layer name">` with explicit `fill` / `stroke` / `stroke-width` on every path (group children keep their own paints); objects whose layer no longer exists go into `Unassigned Layer`, and objects off the mat are still written.
- **Document tabs**: the tab bar sits above the canvas with the file name, `•` when unsaved, `×` to close and `+` / `Ctrl+T` for a 12 × 12 in mat (`Ctrl+N` uses the default media; `Ctrl+W` closes). Each tab keeps its own `Editor`, source/project path, active layer, mat and pan/zoom. Opened files go into a new tab, or replace a blank unmodified `Untitled` tab, and re-opening an open file just switches to it. Imported formats keep their filename stem as the default `Save` / `Export` name. Closing a dirty tab, or the window with unsaved tabs, asks "Save changes to '<name>' before closing?" with `Save`, `Don't Save` and `Cancel` (one prompt per dirty tab when quitting).
- **Page Setup**: cutting mat selection (`None`, `Cameo 12 × 12`, `Cameo 12 × 24`,
  `Portrait 8 × 12`; selecting a cutting mat immediately resizes the active page,
  cut border and grid while keeping existing objects' world coordinates intact,
  and opening `.scut*`/`.ecal`/`.studio3`/`.svg`/`.dxf` files syncs the tab's mat
  preset with imported page dimensions so the Quick-Access bar and canvas agree),
  media size presets, custom width/height/border fields, Portrait / Landscape
  orientation toggles, cut border display, grid visibility and snap controls,
  Print & Cut registration marks (inset, length, thickness, square) and
  background image controls.
- **Send (Virtual Cutter, Tool Path Preview & `.gpgl` Export)**: 3-step wizard workflow (Material (1) → Action (2) → Send (3)) wired to `ss_gpgl::JobSettings` and `ss_gpgl::encode_stages`:
  - **Material (1)**: Material type dropdown (Cardstock default), user-defined
    material creation ("Add new material type"), and forward navigation.
  - **Cut Mode** (top of the Send panel, visible on every step): Simple, By Line
    Color, By Fill Color, By Layer.
  - **Action (2)**: Simple controls cut styles (No Cut, Cut, Cut Edge, Sketch). The
    grouped modes list ordered groups with row reordering (`▲`/`▼`), a **Cut** on/off
    checkbox, color swatch, piece count, action dropdown (Cut, Cut Edge, Perforate,
    Sketch, No Cut), Tool 1 / Tool 2 holder, a **Pause after** checkbox for swapping
    cardstock between stages, and per-group **Force / Speed / Passes / Blade Depth**
    overrides (falling back to the material). By Fill Color also has a **No Fill /
    Unfilled** group and a per-color **Auto-Weld** that unions overlapping pieces of
    that color before GPGL encoding (the document is not changed). Includes
    Cameo condition limits from `condition.csv` (force 2–33, speed 1–10, passes
    1–2, blade depth 0.1–0.9 emitted as `TC`), Line Segment Overcut toggle, and
    restore defaults.
  - **Send (3)**: Setup instructions, Print & Cut registration marks toggle and
    alignment (`Auto Search` / `Manual`), and Send action.
  - **Send to (Output controls)**: Supports **Virtual Cutter** simulation, live **Tool Path Preview** overlay on the canvas (aligned to registration marks when enabled), **Export `.gpgl` File…**, and **USB Cutter** (`Refresh USB`, `Probe`, Era 3 Carriage 1/2 tool readout, automatic `Classic`/`Era3` protocol selection, pre-send safety summary, progress bar, and cancel).

### Remaining items

- **Hardware edge cases:** Live AutoBlade depth-tapping on Cameo 4, Carriage 2 dual-tool cuts, and Print & Cut optical registration mark search (`TB`) remain untested on physical hardware.

## Tests

- Windows / SCAL round: `ss-formats` 79 unit tests (16 in `scut`) plus `tests/scut_real.rs` (reads `SS_SCUT_DIR` or default local SCUT folders, skips when empty; verifies `1 Dad Beer.scut2`, `Bowling Party.scut2`, `COW.scut3`, and `cow.scut` decode cleanly with intact layers, groups, colors, and physical mat bounds); `ss-device` stub test (`usb_is_reported_unavailable`) and the virtual-cutter job tests pass with `--no-default-features`. Checked: `cargo check --workspace` and `--no-default-features`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --exclude ss-device`. Fixtures verify exact mm bounds (SCAL 2/3 without `mat_wu`: 96 × 192 units is 25.4 × 50.8 mm whatever `base_unit` says, while `base_unit` still applies when `mat_wu` is present; eCAL: `mat_wu="24000"` / `material_wu="12000"` gives a 12 × 12 in page and 1000 units per inch), `<outlines emx>` + `<path i s>` coordinate-offset decoding (including multi-path `i=1..=12` and uninitialized sentinel bounds), the `c/co/co/c` cubic and one-control quadratic decoding, nested `layer_folder` hierarchy with visibility/lock flags, compound paths and colors. Colors are `0xBBGGRR` because real `fill_color="6864890"` matches `#FABF68` in the sibling SVG; `221` is red, not blue.

- V5 editing round tests: `ss-config` clamps, steps and persists `ui_scale` (75–200 %, presets 0.8–2.0). `ss-geom` (78 tests) covers rounded rectangles, polygons and stars, subtract-all / crop / divide booleans, MaxRects nesting and text-on-path placement. `ss-doc` (42 tests) covers the new Modify ops, style matching into groups, guides, text-path fit / options / release, the nest area and simplify previews. `ss-app` (66 tests) adds headless checks that `Ctrl+Alt+=` / `-` / `0` drive UI Scale without zooming the canvas (and that plain `Ctrl` still zooms), that twelve tabs never overlap **Design | Send** at 80/100/150 %, and that the tool rail stays a 46 pt column inside a short window at 150 %, plus canvas tests for ruler ticks, smart snapping, guide dragging, the pen gestures and the new shape tools.
- `cargo test --workspace --exclude ss-device`:
  all workspace tests including `user_fixtures_parse` (178 files, 79,452 shapes)
  pass; `SharedBytes` (`Arc<[u8]>`) sharing reduced `user_fixtures_parse` peak RSS
  from ~6.6 GB to ~655 MB. `ss-device` was excluded during UI work so no live USB
  enumeration runs.
- Magic Wand tests (`ss-geom`): dark blue vs black and dark outlines vs warm yellow/orange stay separate at the default tolerance of 10, chalk shading joins at a looser tolerance, alpha counts as a difference, `3x3 Average` selects a grainy page that `Point Sample` fragments, and an explicit target color drives the selection. `ss-app`: tolerance changes re-evaluate every recorded click (Add/Replace) without losing the selection, the eyedropper fixes the color for one click, and clicks are forgotten with the selection. `ss-config`: legacy `silhouette-studio` directories move once and never overwrite existing data.
- Image Effects, fill-holes and contour tests: `ss-geom` (70 tests) covers small pinholes filling while large outline rings stay hollow, the inclusive hole limit with the exterior never filled, multi-contour traces with no stray segment or border overshoot, shapes touching the border closing on it, and `adjust_rgba` (identity, grayscale, contrast/brightness, alpha untouched, clamping). `ss-doc` (32 tests): adjustments + crop + `consumed_mask` survive `extract_to_layer` and undo/redo with the mask staying one byte per pixel, live slider edits commit as one undo step, the adjusted-RGBA cache hits/misses/shares with snapshots, and adjustments round-trip through the native file (identity is not written). `ss-app` (39 tests, including shell state defaults, drawer/mode toggles leaving undo history alone, `Fill interior holes` defaulting off, and a scan that keeps British spellings out of the UI sources): the crop rectangle maths (handles, new drags, minimum span), crop Apply/Cancel/Reset history, adjustments changing the wand selection, tracer raster and canvas texture while the clicks are kept, and crop + adjustments + extraction staying aligned through undo/redo.
- Export tests: `ss-formats` (45 unit tests; raster 11, dimension_sheet 9, kit 4), `ss-app` (49 tests; cursors 6, export_dialogs 4) and `ss-cli` (3 unit tests for `render`, `dimensions`, `kit-export`). A CLI run on a sample design produced the expected labels and the `_Kit`/`_Dimensions`/`_Paper` files.
- Real-file fixes: `ss-app` has a layout test that runs every drawer (Page Setup, Properties, Image Effects, Trace & Magic Wand, Replicate, Layers, Tool Options) inside the real drawer shell at 1024 px and 1920 px windows and fails if any row spills past the scroll area (checked to fail when the slider width is forced to 400 px). `ss-formats` tests cover hairline and unfilled paths drawing visible pixels, white pieces getting an outline, 1.35\" -> 1.25\" and 5.73\" -> 5.75\" rounding, `0"X0"` and sub-minimum pieces skipped, pictures excluded, selection-only, and `AllObjects` widening both the SVG `viewBox` and the raster. `ss-cli` tests cover `--step`, `--min-size`, `--include-images` and `--bounds mat|all`. Totals: `ss-formats` 63, `ss-app` 66, `ss-cli` 6 unit + 2 integration.
- `ss-cli dimensions`, `kit-export` and `render` were run on `101 DOGS.studio3` (194 paths, off-mat colors from -315 mm to 843 mm): labels came out as quarter inches (`5"X5.75"` style), no `0"X0"` entries, the pasted screenshot frame was left out (back with `--include-images`), and the Kit SVG `viewBox` grew to `-320 -335 1168 856` while `--bounds mat` stayed 12 x 12 in.
- `cargo clippy --workspace --all-targets -- -D warnings`: no warnings.
- Smoke launch of `target/debug/shadowbox-studio` under `xvfb-run` with a seeded legacy `silhouette-studio` config dir ran 12 s until the timeout (exit 124) and moved the settings to `shadowbox-studio/`. The eyedropper, swatch and live slider were not clicked in a live window.
- Headless smoke launch of the Design/Send shell overhaul under `xvfb-run` (isolated XDG dirs) ran 8–12 s without a panic or log output. Xvfb screenshots came back blank, so the rail icons, dock, drawer, Quick-Access bar and Send mode were not seen rendered; they were exercised by unit tests only (see the QA checklist).
- Headless smoke launch of the Image Effects build under `xvfb-run` (isolated XDG dirs) ran 12 s without a panic; the crop drag, shading, Apply/Cancel keys and the color sliders were exercised by unit tests only, not dragged in a live window.
- Headless GUI smoke launch under `xvfb-run` (isolated XDG dirs) ran 12 s until the timeout without a panic; the new Cut Mode row, compound menu items, Fill-holes checkbox, Select-tool switch and cross-tab paste were exercised by unit tests only, not clicked in a live window (see the QA checklist).
- Headless smoke launch of the V5 editing round build under `xvfb-run` (isolated XDG dirs) ran 12 s until the timeout (exit 124) without a panic; the rulers, guides, snap lines, pen preview, UI Scale submenu and the Simplify / Nest dialogs were exercised by unit tests only, not clicked in a live window (see the QA checklist).
- Real-file tests read the stock files from `SS_STOCK_DIR` and the extra
  fixtures from `SS_FIXTURES_DIR`; they skip themselves when the folders are
  absent.

## Hardware

Cameo 1 (`0x0b4d:0x1121`, firmware `CAMEO V1.10`), Cameo 2 (`0x0b4d:0x112b`,
firmware `CAMEO 2 V1.20`), and Cameo 4 (`0x0b4d:0x1137`, firmware `CAMEO 4 V1.20`,
Era 3) are all verified live on Linux over USB (`Class=7` `usblp` auto-detach,
Bulk OUT `0x01` / IN `0x82`):
- **Cameo 1 & 2:** Live detection and physical cuts verified.
- **Cameo 4 (Era 3):** `ss-cli probe` verified Carriage 1 optical sensor states
  (`Empty`, `UnknownCode(255)` partially seated, `ManualBlade` fully seated), and
  `ss-cli send` verified live Era 3 GPGL execution (skipping AutoBlade tapping
  for `ManualBlade`, cutting a closed 30 × 30 mm square, and returning home via
  `L0`/`H`).

Always test first on scrap material with low force; see
[DISCLAIMER.md](DISCLAIMER.md).

## GUI checks

Run by hand under Xvfb with a debug build:

- V5 rail: draw a rectangle; Edit Points shows its four corners; Knife and
  Eraser draw a preview while dragging, and the object count is unchanged
  after release; `K` switches to Knife;
- dock: collapse and expand Page Setup; Send Line and Fill tabs group the
  rectangle by color; choosing Chipboard sets 33 / 1 / 2 / 0.5; the
  12 × 24 mat is drawn under the page;
- open `.studio3` and `.craft` files with embedded images; images render in
  place;
- open an SVG with a background image; remove it and undo;
- turn on registration marks and change their inset; the marks move;
- create multi-line text, edit it, change font and style; placement is kept;
- group by color (images stay out of the groups);
- send to the virtual cutter with registration; the tool path lines up with
  the design and is clipped to the mark area.

Known limits of the new exports: `All objects` is never smaller than the page and includes off-mat placed pictures (they are drawn too); a selected piece smaller than `Min piece size` is still measured (an explicit selection overrides the filter); white pieces are only outlined on the Dimension Sheet, not in `render` or the Kit preview; registration marks and the cut border are not drawn in the JPEG/PNG renders; Dimension Sheet labels use Arial (or the fallback sans face) through `ss-text`, so `ss-cli dimensions` and `kit-export` need installed system fonts. The new export dialogs and tool cursors were not seen in a live window: only a headless smoke launch (exit 124 at the timeout, no panic) and the CLI runs were done.

Not checked: the actions that open a file picker (*Place image…*, *Choose
image…*, *Export Craft project…*), because the portal dialog cannot be driven
in the test display. Saving `.craft` uses the same code as `ss-cli convert`,
which was checked, and the PNG/JPEG loader they share has its own unit test.
