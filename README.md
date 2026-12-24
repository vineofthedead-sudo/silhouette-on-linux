# Shadowbox Studio

![Rust](https://img.shields.io/badge/rust-1.88%2B-orange?logo=rust)
![License](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)
![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20Windows-lightgrey?logo=linux)[![Ko-fi](https://img.shields.io/badge/Support%20on-Ko--fi-FF5E5B?logo=ko-fi&logoColor=white)](https://ko-fi.com/vineofthecosmos)


**Shadowbox Studio** is an independent, native layered vector and cutter
studio, written in Rust. It is built for paper piecing, shadow boxes, vinyl and
other craft cutting, and works with Graphtec-based cutters (Silhouette Cameo,
Portrait, and similar models).

It opens `.studio3`/`.studio`, Sure Cuts A Lot / eCAL (`.scut`…`.scut6`, `.ecal`), `.svg` and
`.craft` designs, lets you edit them on a
fast native canvas, and drives the cutter directly over USB using the GPGL
protocol — no Windows, no Wine, no virtual machine.

> **Disclaimer:** This is an independent, clean-room interoperability project.
> It is **not affiliated with, endorsed by, or supported by Silhouette
> America, Inc. or Graphtec Corporation.** It ships no proprietary code or
> content, and cutting support has **not yet been tested on real hardware**.
> Read the full [DISCLAIMER.md](DISCLAIMER.md) before using it with a cutter.

## Feature status matrix

| Feature area | Status | Notes |
|---|---|---|
| Design canvas (pan, zoom, grid, snap, cut border) | ✅ Implemented | |
| Rulers, guides & smart snapping | ✅ Implemented | Toggles in the View menu; drag guides out of the rulers (drag back or double-click to remove); dragging a selection snaps its edges and center to guides, the page and other objects (`Alt` suspends); guides are saved in project files but never exported or cut |
| Drawing tools (select, edit points, line, rectangle, rounded rectangle, ellipse, polygon/star, polyline, pen, freehand) | ✅ Implemented | Freehand input is fitted to smooth Béziers; the Pen clicks corners and drags Bézier curves; shape options (corner radius, sides, star ratio) live in Tool Options; Edit Points supports live node/handle dragging, insertion, deletion, Break Path, Corner/Smooth, Make Flat/Curve, and Simplify |
| Selection, Transform & Replicate | ✅ Implemented | Handles + numeric X/Y/W/H, aspect lock, rotate, flip, align, distribute; Replicate panel (directional duplicates, mirror copies, rows/columns, grid array, Fill Page) |
| Group / ungroup, compound paths, group by color | ✅ Implemented | |
| Boolean weld / subtract / subtract all / intersect / crop / divide | ✅ Implemented | Object → Modify; each is one undo step |
| Offset (round / miter / bevel, internal & external) | ✅ Implemented | |
| Simplify Path | ✅ Implemented | Object → Simplify Path… previews the before/after point count live as the tolerance changes |
| Layers (visibility, lock, reorder, per-layer objects) | ✅ Implemented | |
| Undo / redo | ✅ Implemented | Snapshot-based history |
| Text tool | ✅ Implemented | Any installed font, bold/italic (synthetic slant when no italic face), size, letter and line spacing, re-editable, convert to paths. Simple left-aligned layout: no ligatures or right-to-left shaping |
| Text on a path | ✅ Implemented | *Fit Text to Path* lays letters along a selected path; Start / Vertical offset, Flip and Release in the Properties drawer; letters that run past the end are reported |
| Raster images & Auto-Trace | ✅ Implemented | PNG/JPEG placement and rendering, images embedded in `.studio3` and `.craft` files, page background image, and Auto-Trace (`Trace` & `Trace Outer Edge` with threshold, smoothing, and live preview) |
| Knife & Eraser tools | ✅ Implemented | Straight (`Shift`-snap) / freehand (`Ctrl`-drag) Knife slicing; Round / Square brush Eraser subtraction preserving `EvenOdd` holes |
| Style Eyedropper (`I`) | ✅ Implemented | Copies fill, line color/width and dashes onto the selection (recursively into groups), or onto the next drawn shapes when nothing is selected |
| Auto-Trace, Magic Wand (`W`) & Extract to Layer | ✅ Implemented | Gaussian pre-smoothed (`Scale`) sub-pixel Marching Squares + Bézier fitting, perceptual (OKLab) Magic Wand (`Tolerance` re-evaluates live, `Eyedropper`, `Point Sample`/`3x3 Average`, `Shift` add, `Alt` subtract, `Contiguous`, `Invert`), non-destructive `Extract to Layer` / `Extract Outer Base Layer` (`consumed_mask` punch-out + `Reset Extracted Mask`), `Fill interior holes` with a `Max hole (px)` limit, and `Trace & Detach` |
| Image Effects panel | ✅ Implemented | Drag-select `Crop Image` (draw a rectangle, adjust 4 corners/4 edges, shaded exterior, `Apply Crop`/`Enter`, `Cancel`/`Esc`, `Reset Crop`) and non-destructive `Saturation`/`Contrast`/`Brightness` sliders (−100…100) with `Reset Adjustments`; the canvas and the live Magic Wand selection refresh while you drag, and extracted pixels and vector layers are never disturbed |
| Paper-piecing workflow | ✅ Implemented | `Extract to Layer` fills each piece with its sampled color plus a thin darker cut outline, so stacked layers read like colored cardstock; target `New Layer`, `Append to Active Layer` (or `Shift`+Extract), or `Append to Matching-Color Layer`; the source image is pinned to the back; `Knockout White Background` (optional auto) hides the outer white; Magic Wand and Auto-Trace share one panel |
| Non-destructive Outer Base & solid pieces | ✅ Implemented | `Extract Outer Base Layer` leaves the source image whole; `Fill interior holes` (default off) makes each extracted piece solid; the new shape is selected and the Select tool activates |
| Compound paths | ✅ Implemented | `Ctrl+E` Make / `Ctrl+Shift+E` Release Compound Path from the Object menu, right-click menu and Properties; deleting a point of a triangular hole removes the hole |
| Cross-tab copy & paste, per-layer SVG | ✅ Implemented | Paste into another tab recreates the source layer by name with geometry, colors and cut action intact; SVG export writes one `<g id="layer">` per layer with explicit fill/stroke |
| Send Cut Mode | ✅ Implemented | Simple / By Line Color / By Fill Color / By Layer selector above the Send wizard; per-group Cut on/off, Auto-Weld (fill colors), Force / Speed / Passes / Blade Depth and Pause after |
| Multi-tab documents | ✅ Implemented | One tab per design with its own undo history, layers, mat and pan/zoom; `•` marks unsaved changes, `×` / `Ctrl+W` closes, `+` / `Ctrl+T` adds a 12 × 12 in mat; closing a dirty tab or the window asks *Save changes to '<name>' before closing?* |
| Nesting | ✅ Implemented | *Nest Selected on Mat…* packs the selection inside the cut border (3 mm padding, optional 90° rotation, clear of registration marks) and parks what does not fit beside the mat |
| Warp tools | ❌ Not yet implemented | |
| UI Scale | ✅ Implemented | View → UI Scale presets 80–200 %, `Ctrl+Alt+=` / `-` / `0`; saved across launches; the tab strip and tool rail scroll instead of overflowing |
| `.studio3` / `.studio` read | ✅ Implemented | Validated against 178 real-world and 39 stock files, including solid/gradient/pattern fills, strokes, placed images, and embedded preview fidelity |
| `.studio3` / `.studio` write | ❌ Not yet implemented | Use the native `.ssrs` project format, `.craft`, or SVG/DXF export |
| Sure Cuts A Lot / Craft Edge eCAL read (`.scut`, `.scut2`–`.scut6`, `.ecal`) | ✅ Implemented (plain XML, gzip and ZIP wrapped) | Layers and folders, groups, row-vector transforms, SCAL 2.3+ / SCAL 3 / eCAL `<outlines emx>` + `<path i s>` coordinate-offset decoding, cubic/quadratic outlines, compound paths, `COLORREF` fills and strokes, cut/draw type; verified on real `.scut`, `.scut2`, and `.scut3` files and eCAL fixtures (files whose decoded points still contradict valid declared bounds are refused with `ScutError::Scrambled`) |
| `.craft` (Studio_to_SVG project) read & write | ✅ Implemented | Shapes, text, groups, images, paper and registration marks |
| SVG / SVGZ import & export | ✅ Implemented | Including gzip and UTF-8/UTF-16 variants, gradients, patterns, dashed strokes, embedded images, background and registration marks |
| DXF import & export | ✅ Implemented | |
| Native project format (`.ssrs`) | ✅ Implemented | Lossless JSON format, versioned |
| GPGL job generation | ✅ Implemented | Force, speed, passes, blade depth (`TC` / Era 3 `TJ`/`TF`), blade offset, overcut, perforation dashes, media clipping, multi-stage tool/pause sequences, cut-order optimisation; images are never cut |
| USB cutter communication | ✅ Verified on Cameo 1, 2 & 4 (Linux only) | Optional `usb` feature (default on Linux, off or absent elsewhere); full libusb transport (`usblp` auto-detach) + job runner; Cameo 1 (`0b4d:1121`), Cameo 2 (`0b4d:112b`), and Cameo 4 (`0b4d:1137`, Era 3 wakeup, `ss-cli probe` optical tool detection, and `ManualBlade` cut) verified live on Linux and wired into the GUI Send panel |
| Dual-carriage (tool holder 2) | 🚧 Partial / experimental | GPGL sequences and Era 3 tool queries implemented; unverified on live cut |
| Print & Cut (registration marks) | 🚧 Partial / experimental | Type 1 marks on the canvas and in SVG export; GPGL mark search (automatic or manual) checked against inkscape-silhouette's values. **Not yet tested on a cutter** |
| Printing | ❌ Not yet implemented | Export SVG (marks included) and print it from another program |
| Bluetooth | ❌ Not yet implemented | |
| PixScan | ❌ Not yet implemented | |
| Rhinestones | ❌ Not yet implemented | |
| Design store / cloud library | ❌ Not planned | Local files only, by design |
| Virtual cutter & tool-path preview | ✅ Implemented | Test jobs without hardware; simulated strokes shown on the canvas |
| Image export (JPEG / PNG) | ✅ Implemented | File → *Export Image…*; DPI, JPEG quality, transparent PNG, optional page background; area is *Mat / Page* or *All objects (fit content)*; hairline cut lines are always drawn at least 1.5 px wide |
| Dimension Sheet | ✅ Implemented | File → *Export Dimension Sheet…*; each piece gets a label such as `5"X5.75"` above it (or `5"X5" ALL 4 PIECES` when identical pieces are grouped); choose layers and objects; sizes round to ¼ inch (0.1" or 0.05" optional); *Min piece size (in)* (default 0.5") skips specks and pattern dots; *Exclude placed images* (on by default); *Export selected objects only* when something is selected; white pieces get a dark outline so they show on the white sheet |
| Kit Package export | ✅ Implemented | File → *Export Kit Package…*; writes `<Name>_Kit.svg`, `<Name>_Kit.jpg` and `<Name>_Dimensions.jpg` (or `<Name>_Paper.svg` and `.jpg`); a kit fits *All objects* by default so colors parked off the mat are not clipped, Paper keeps the 12 × 12 mat |
| Tool cursors | ✅ Implemented | Crosshair for drawing tools, I-beam for Text, hand for Select/Edit Points, panning and Send, resize cursors on handles |
| `ss-cli` batch tools | ✅ Implemented | `devices`, `probe`, `inspect`, `convert`, `batch`, `fonts`, `text`, `send`, `render`, `dimensions`, `kit-export` |

See [STATUS.md](STATUS.md) for what has been verified and how, and
[ROADMAP.md](ROADMAP.md) for known limitations and the next milestones.

## Architecture

A Cargo workspace of small, individually testable crates:

| Crate | Role |
|---|---|
| `ss-geom` | Geometry kernel: flattening, curve fitting, boolean ops, offsets (on [kurbo](https://docs.rs/kurbo)) |
| `ss-doc` | Document model (objects, layers, page, registration marks, background) and the undoable editor |
| `ss-text` | Font discovery ([fontdb](https://docs.rs/fontdb)) and text-to-outline layout ([ab_glyph](https://docs.rs/ab_glyph)) |
| `ss-formats` | `.studio3`/`.studio` and Sure Cuts A Lot / eCAL (`.scut*`, `.ecal`) readers, `.craft`, SVG/SVGZ and DXF I/O, native `.ssrs` format |
| `ss-gpgl` | GPGL encoder (including registration), cut-order planner, and a full GPGL interpreter used as the virtual cutter |
| `ss-device` | `Transport` abstraction, USB via `rusb`, virtual cutter, file transport, cancellable job runner |
| `ss-config` | XDG settings, recent files |
| `ss-app` | The desktop application ([eframe](https://docs.rs/eframe)/egui, Wayland + X11) |
| `tools/ss-cli` | Command-line interface |

Reverse-engineering notes and the design proposal live in
[`docs/`](docs/PHASE1_INVESTIGATION.md).

## Windows and portable downloads

Every push of a `v*` tag, and every manual **Run workflow** click on the
[Release workflow](.github/workflows/release.yml) in the GitHub Actions tab, builds portable
archives on GitHub's own runners:

| Archive | Contains | Direct USB cutting |
|---|---|---|
| `shadowbox-studio-<version>-windows-x86_64.zip` | `shadowbox-studio.exe`, `ss-cli.exe`, `README.md`, `DISCLAIMER.md`, `LICENSE` | No (Linux-only for now) |
| `shadowbox-studio-<version>-linux-x86_64.tar.gz` | `shadowbox-studio`, `ss-cli`, the same documents and the udev rule | Yes |

For a manual run, open the finished run and download the archive from **Artifacts**. For a tag,
the archives are attached to the GitHub Release. The Windows archive is a portable folder: unzip
it anywhere and run `shadowbox-studio.exe`. It needs no installer, no `libusb` and no console
window. Opening, editing, `.scut`/`.ecal`/`.studio3`/SVG import, **Save as GPGL**, the virtual
cutter and SVG / Kit / image export all work; the Send panel shows *"Direct USB cutting is
currently Linux-only; use Save as GPGL or export SVG/Kit files"* in place of a device list.
Settings live under `%APPDATA%\shadowbox-studio`.

Building yourself: Linux builds USB support by default (the `usb` feature, `libusb-1.0` needed).
`cargo build --release --no-default-features` leaves it out, and Windows and macOS builds never
pull in `libusb` even with default features. A CI workflow (`ci.yml`) runs `cargo check --workspace`
on Ubuntu and Windows for every push and pull request to `main`.
## Installation

Shadowbox Studio is built from source. It needs **Rust 1.88 or newer**
and a few system libraries. Pick your distribution below, install the build
dependencies, then run the installer.

### 1. Install Rust

Use [rustup](https://rustup.rs) (distribution Rust packages are often too old,
especially on Debian and Ubuntu LTS):

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Open a new terminal afterwards so `cargo` is on your `PATH`.

### 2. Install build dependencies

| Distribution | Command |
| --- | --- |
| Debian, Ubuntu, Linux Mint, Pop!_OS, elementary, Zorin, Raspberry Pi OS | `sudo apt install build-essential pkg-config git libusb-1.0-0-dev libxkbcommon-dev libwayland-dev libxcb1-dev libgl1-mesa-dev xdg-desktop-portal` |
| Fedora, Nobara, RHEL / Rocky / Alma (with EPEL) | `sudo dnf install gcc pkgconf-pkg-config git libusb1-devel libxkbcommon-devel wayland-devel libxcb-devel mesa-libGL-devel xdg-desktop-portal` |
| openSUSE Tumbleweed / Leap | `sudo zypper install gcc pkgconf git libusb-1_0-devel libxkbcommon-devel wayland-devel libxcb-devel Mesa-libGL-devel xdg-desktop-portal` |
| Arch, Manjaro, EndeavourOS, CachyOS | `sudo pacman -S --needed base-devel git libusb libxkbcommon wayland libxcb mesa xdg-desktop-portal` |
| Void Linux | `sudo xbps-install base-devel pkg-config git libusb-devel libxkbcommon-devel wayland-devel libxcb-devel MesaLib-devel xdg-desktop-portal` |
| Alpine Linux | `sudo apk add build-base pkgconf git libusb-dev libxkbcommon-dev wayland-dev libxcb-dev mesa-dev xdg-desktop-portal` |
| Gentoo | `sudo emerge --ask dev-libs/libusb x11-libs/libxkbcommon dev-libs/wayland x11-libs/libxcb media-libs/mesa sys-apps/xdg-desktop-portal` |
| NixOS / Nix | `nix-shell -p cargo rustc pkg-config libusb1 libxkbcommon wayland libxcb libGL` (run the build from inside this shell) |

`xdg-desktop-portal` provides the Open/Save dialogs. Most desktops (GNOME, KDE,
Xfce, Cinnamon) already have it installed.

### 3. Build and install

```sh
git clone https://github.com/vineofthedead-sudo/silhouette-on-linux.git
cd silhouette-on-linux
sh packaging/install.sh
```

This builds the app, installs `shadowbox-studio` and `ss-cli` to `/usr/local/bin`,
adds the menu entry, icon and file associations, and installs the USB rule that
lets you use a cutter without root. It asks for your password with `sudo`.
Unplug and replug the cutter once afterwards.

Other options:

```sh
sh packaging/install.sh --user        # install only for you, into ~/.local (no sudo)
sh packaging/install.sh --prefix DIR  # install somewhere else
sh packaging/install.sh --uninstall   # remove (add --user if you installed with --user)
```

To update later, run `git pull` and then `sh packaging/install.sh` again.

### Arch Linux package (optional)

On Arch-based systems you can build a real pacman package instead:

```sh
cd packaging
BUILDDIR=/tmp/makepkg-ss makepkg -sif
```

`-f` forces a rebuild. Without it, `makepkg` reinstalls the previously built
package and you keep running the old version. `BUILDDIR` is only needed when
the checkout path contains spaces.

### Run without installing

```sh
cargo build --release
./target/release/shadowbox-studio          # the GUI
./target/release/ss-cli --help              # the CLI
```

### Cutter permissions

`install.sh` handles this unless you used `--user`. To add the USB rule by hand:

```sh
sudo install -Dm644 packaging/70-silhouette-cutters.rules /etc/udev/rules.d/70-silhouette-cutters.rules
sudo udevadm control --reload-rules
# unplug and replug the cutter
```

Check that the cutter is detected with `ss-cli devices`.
## Usage

### GUI

Open a `.studio3`, `.studio`, `.scut*`, `.ecal`, `.craft`, `.svg(z)`, `.dxf`, or `.ssrs` file (or
pass it on the command line), edit, then use the **Send** tab. Send targets: a
connected USB cutter, the built-in **virtual cutter** (shows the simulated tool
path on the canvas), or a `.gpgl` file for later use.

- **Text:** pick the Text tool (`T`), click where the text should start, and
  choose the font and style. Select a text object and use *Edit text…* to change
  it, or *Convert to path* to weld and edit the letters.
- **Tabs:** every opened file gets its own tab (a blank unmodified *Untitled* tab
  is reused). `Ctrl+T` or `+` opens a new 12 × 12 in mat, `Ctrl+W` or `×`
  closes a tab. Imported files keep their name for *Save* and *Export*.
- **Rulers & guides:** *View → Show rulers / Show guides*; drag a guide out of a
  ruler, and drag it back (or double-click it) to remove it. *Smart snapping*
  aligns a dragged selection to guides, the page and other objects; hold `Alt`
  to suspend it.
- **Text on a path:** select a text object and a path, then *Object → Fit Text
  to Path*; adjust Start / Vertical offset or Flip in the Properties drawer, or
  release the text again there.
- **Nesting:** *Object → Nest Selected on Mat…* packs the selection onto the mat
  with 3 mm padding (90° rotation optional); pieces that do not fit wait beside
  the mat.
- **UI Scale:** *View → UI Scale* (80–200 %, `Ctrl+Alt+=` / `-` / `0`) resizes
  the whole interface and is remembered across launches; `Ctrl+=` / `-` / `0`
  still zoom the canvas.
- **Paper piecing:** place a picture, optionally *Knockout White Background*,
  click a color with the Magic Wand (`W`), then *Extract to Layer* (`Shift`
  appends to the active layer). Each extraction becomes a filled, outlined
  paper layer above the picture. Repeat per color; *Extract Outer Base Layer*
  adds the backing shape underneath.
- **Images:** *File → Place image…* adds a PNG or JPEG. The *Page* tab sets a
  background image. Images are shown and exported but never cut.
- **Print & Cut (experimental):** turn on *Registration marks* in the *Page*
  tab, export to SVG and print it, then load the printout and send with
  *Align to the registration marks* checked in the *Send* tab.

### CLI

```sh
ss-cli devices                                   # list connected cutters
ss-cli inspect design.studio3                    # page/object summary
ss-cli inspect --json design.studio3             # machine-readable
ss-cli convert design.studio3 design.svg         # convert between formats
ss-cli convert design.studio3 design.craft       # Studio_to_SVG project
ss-cli batch ~/designs --to svg -r -o ~/svg      # convert a whole folder
ss-cli fonts                                     # font families for text
ss-cli text "Hello\nWorld" --font "Liberation Sans" --size 25 --bold -o hello.svg
ss-cli render design.studio3 -o design.jpg --dpi 200 --quality 90   # JPEG/PNG by extension
ss-cli render design.studio3 -o design.png --transparent            # transparent PNG
ss-cli dimensions design.studio3 -o sheet.jpg --group-repeats --exclude-layer Background
ss-cli dimensions design.studio3 -o sheet.jpg --step 0.1 --min-size 1 --include-images
ss-cli render design.studio3 -o all.jpg --bounds all              # include off-mat pieces
ss-cli kit-export design.studio3 --out-dir out --name Fox --kind kit --bounds all    # or --kind paper (mat)
ss-cli send design.studio3 --to usb              # cut on the first cutter
ss-cli send design.studio3 --to virtual          # simulate a job
ss-cli send design.studio3 --dry-run             # just encode and print stats
ss-cli send design.studio3 --off-media clip --lines perforate --perforation 2,1
ss-cli send printed.ssrs --regmarks --auto-search  # Print & Cut (experimental)
```

## Companion project: Studio_to_SVG

[Studio_to_SVG](https://github.com/vineofthedead-sudo/Studio_to_SVG) is a
sister project focused on converting Silhouette Studio files to SVG and on the
`.craft` project format. This application reads and writes `.craft` files, so
designs move freely between the two.

## Testing

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

The suite covers geometry, the editor, text layout, format round trips
(including 176 real-world `.studio3` files validated against reference SVGs
when present), `.craft` interchange, GPGL golden tests including registration,
the device job runner, and an end-to-end CLI smoke test.

## Acknowledgments

- [Studio_to_SVG](https://github.com/vineofthedead-sudo/Studio_to_SVG), the
  companion project, for the `.craft` format and conversion work.
- [studio3svg](https://github.com/zaydmulani09/studio3svg) by Zayd Mulani, for
  public research into the `.studio3` format.
- [inkscape-silhouette](https://github.com/fablabnbg/inkscape-silhouette), for
  documenting the GPGL protocol and the registration-mark sequence.

## Support

Shadowbox Studio is free and open-source. If it saved you time or helped rescue your files, you can leave a tip on [Ko-fi](https://ko-fi.com/vineofthecosmos).


## License

[GPL-3.0-or-later](LICENSE). See also [DISCLAIMER.md](DISCLAIMER.md).
