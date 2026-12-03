//! Auto-Trace & Magic Wand panel: turns a selected raster image (or Magic Wand color selection)
//! into smooth vector cut contours, with Trace, Trace Outer Edge, and Trace & Detach.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::Cursor;

use egui::Ui;
use ss_doc::{Editor, ImageData, LayerId, ObjectId, ObjectKind, Rgba};
use ss_geom::flatten::flatten;
use ss_geom::trace::{
    TraceOptions, WandMode, WandOptions, apply_consumed_mask_to_rgba, combine_mask, crop_rgba_normalized, fill_interior_holes,
    invert_mask, magic_wand_select, mask_from_rgba, mask_to_masked_rgba, sample_average_rgb, trace_rgba, trace_soft_mask,
};
use ss_geom::{BezPath, Point, ops};

use crate::canvas::Canvas;

/// Larger images are scaled down before tracing; this is V5's "Scale" smoothing in effect.
const MAX_TRACE_SIDE: u32 = 768;

struct Raster {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    consumed: Vec<bool>,
}

fn image_state_sig(img: &ImageData) -> u64 {
    let mut h = DefaultHasher::new();
    img.encoded.len().hash(&mut h);
    img.width_px.hash(&mut h);
    img.height_px.hash(&mut h);
    img.crop_rect.map(|c| c.map(f64::to_bits)).hash(&mut h);
    if let Some(m) = &img.consumed_mask {
        m.len().hash(&mut h);
        m.iter().filter(|&&v| v >= 128).count().hash(&mut h);
    }
    h.finish()
}

fn decode_image_data(img: &ImageData) -> Option<Raster> {
    let decoded = image::load_from_memory(&img.encoded).ok()?;
    let mut full = decoded.to_rgba8();
    let (fw, fh) = (full.width() as usize, full.height() as usize);
    if let Some(mask) = &img.consumed_mask {
        apply_consumed_mask_to_rgba(full.as_mut(), fw, fh, mask, img.width_px as usize, img.height_px as usize);
    }
    let (mut rgba_raw, mut w, mut h) = if img.crop_rect.is_some() {
        crop_rgba_normalized(full.as_raw(), fw, fh, img.crop_uv())
    } else {
        (full.into_raw(), fw as u32, fh as u32)
    };
    if w.max(h) > MAX_TRACE_SIDE {
        let cropped_img = image::RgbaImage::from_raw(w, h, rgba_raw)?;
        let resized = image::DynamicImage::ImageRgba8(cropped_img).resize(
            MAX_TRACE_SIDE,
            MAX_TRACE_SIDE,
            image::imageops::FilterType::Triangle,
        );
        let out = resized.to_rgba8();
        w = out.width();
        h = out.height();
        rgba_raw = out.into_raw();
    }
    let mut consumed = vec![false; (w as usize) * (h as usize)];
    if let Some(mask) = &img.consumed_mask {
        let [u0, v0, u1, v1] = img.crop_uv();
        let (iw, ih) = (img.width_px as usize, img.height_px as usize);
        if iw > 0 && ih > 0 && mask.len() >= iw * ih {
            let ix0 = ((u0 * iw as f64).floor() as usize).min(iw - 1);
            let iy0 = ((v0 * ih as f64).floor() as usize).min(ih - 1);
            let ix1 = ((u1 * iw as f64).ceil() as usize).clamp(ix0 + 1, iw);
            let iy1 = ((v1 * ih as f64).ceil() as usize).clamp(iy0 + 1, ih);
            let cw = ix1 - ix0;
            let ch = iy1 - iy0;
            for y in 0..h as usize {
                let my = (iy0 + y * ch / h as usize).min(ih - 1);
                let mrow = my * iw;
                let crow = y * w as usize;
                for x in 0..w as usize {
                    let mx = (ix0 + x * cw / w as usize).min(iw - 1);
                    if mask[mrow + mx] >= 128 {
                        consumed[crow + x] = true;
                        rgba_raw[(crow + x) * 4 + 3] = 0;
                    }
                }
            }
        }
    }
    Some(Raster { width: w, height: h, rgba: rgba_raw, consumed })
}

fn color_name(rgb: [u8; 3]) -> &'static str {
    let [r, g, b] = rgb;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if max < 45 {
        return "Black";
    }
    if min > 215 {
        return "White";
    }
    if delta < 25 {
        return "Gray";
    }
    let (rf, gf, bf) = (f32::from(r), f32::from(g), f32::from(b));
    let df = f32::from(delta);
    let hue = if max == r {
        60.0 * (((gf - bf) / df).rem_euclid(6.0))
    } else if max == g {
        60.0 * (((bf - rf) / df) + 2.0)
    } else {
        60.0 * (((rf - gf) / df) + 4.0)
    };
    match hue as u32 {
        0..=14 | 345..=360 => "Red",
        15..=44 => "Orange",
        45..=70 => "Yellow",
        71..=160 => "Green",
        161..=200 => "Cyan",
        201..=255 => "Blue",
        256..=295 => "Purple",
        _ => "Pink",
    }
}

fn encode_png(rgba: Vec<u8>, width: u32, height: u32) -> Option<Vec<u8>> {
    let img = image::RgbaImage::from_raw(width, height, rgba)?;
    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img).write_to(&mut buf, image::ImageFormat::Png).ok()?;
    Some(buf.into_inner())
}

pub struct TracePanel {
    opts: TraceOptions,
    live_preview: bool,
    preview_outer: bool,
    source: Option<ObjectId>,
    raster_sig: u64,
    raster: Option<Raster>,
    dirty: bool,
    contours: usize,
    wand_opts: WandOptions,
    wand_mask: Option<Vec<bool>>,
    wand_invert: bool,
    dilate_extract: bool,
}

impl Default for TracePanel {
    fn default() -> Self {
        Self {
            opts: TraceOptions::default(),
            live_preview: true,
            preview_outer: false,
            source: None,
            raster_sig: 0,
            raster: None,
            dirty: true,
            contours: 0,
            wand_opts: WandOptions::default(),
            wand_mask: None,
            wand_invert: false,
            dilate_extract: true,
        }
    }
}

impl TracePanel {
    /// Forgets the current image and Magic Wand mask, e.g. when another document is opened.
    pub fn reset(&mut self) {
        self.source = None;
        self.raster_sig = 0;
        self.raster = None;
        self.dirty = true;
        self.contours = 0;
        self.wand_mask = None;
    }

    pub fn has_wand_selection(&self) -> bool {
        self.wand_mask.is_some()
    }

    fn ensure_raster(&mut self, editor: &Editor, id: ObjectId) -> bool {
        let sig = match editor.doc.find(id).map(|o| &o.kind) {
            Some(ObjectKind::Image(img)) => image_state_sig(img),
            _ => return false,
        };
        if self.source != Some(id) || self.raster_sig != sig {
            self.source = Some(id);
            self.raster_sig = sig;
            self.raster = match editor.doc.find(id).map(|o| &o.kind) {
                Some(ObjectKind::Image(img)) => decode_image_data(img),
                _ => None,
            };
            self.wand_mask = None;
            self.dirty = true;
        }
        self.raster.is_some()
    }

    fn active_wand_mask(&self) -> Option<Vec<bool>> {
        let m = self.wand_mask.as_ref()?;
        let mut out = if self.wand_invert { invert_mask(m) } else { m.clone() };
        if let Some(r) = &self.raster {
            for (slot, &c) in out.iter_mut().zip(&r.consumed) {
                if c {
                    *slot = false;
                }
            }
        }
        Some(out)
    }

    fn trace(&self, outer_only: bool) -> Vec<BezPath> {
        let Some(r) = &self.raster else { return Vec::new() };
        trace_rgba(&r.rgba, r.width as usize, r.height as usize, &TraceOptions { outer_only, ..self.opts })
    }

    fn trace_wand(&self, outer_only: bool) -> Vec<BezPath> {
        let (Some(r), Some(mask)) = (&self.raster, self.active_wand_mask()) else {
            return Vec::new();
        };
        trace_soft_mask(&mask, r.width as usize, r.height as usize, &TraceOptions { outer_only, ..self.opts })
    }

    /// Handles a Magic Wand canvas click at `pos_mm`.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_wand_click(
        &mut self,
        ctx: &egui::Context,
        pos_mm: Point,
        add: bool,
        subtract: bool,
        editor: &mut Editor,
        canvas: &mut Canvas,
        status: &mut String,
    ) {
        // Prefer the currently selected image if the click lands inside it; otherwise pick the
        // topmost visible unlocked image under `pos_mm`.
        let hit_image = |id: ObjectId, ed: &Editor| -> bool {
            let Some(obj) = ed.doc.find(id) else { return false };
            let ObjectKind::Image(img) = &obj.kind else { return false };
            let r = img.visible_placement();
            if obj.transform.determinant().abs() <= 1e-12 || r.width() <= 0.0 || r.height() <= 0.0 {
                return false;
            }
            r.contains(obj.transform.inverse() * pos_mm)
        };

        let target_id = Self::target(editor)
            .filter(|&id| hit_image(id, editor))
            .or_else(|| {
                let vis: Vec<_> = editor.doc.visible_objects().collect();
                vis.into_iter()
                    .rev()
                    .filter(|o| !o.locked && !editor.doc.layer(o.layer).is_some_and(|l| l.locked))
                    .find(|o| hit_image(o.id, editor))
                    .map(|o| o.id)
            });

        let Some(id) = target_id else {
            *status = "Magic Wand: click on a placed image".into();
            return;
        };
        if editor.selection.as_slice() != [id] {
            editor.select_only(id);
        }
        if !self.ensure_raster(editor, id) {
            *status = "Magic Wand: could not decode image".into();
            return;
        }
        let Some(r) = &self.raster else { return };
        let Some(m) = editor.trace_transform(id, (r.width, r.height)) else { return };
        if m.determinant().abs() <= 1e-12 {
            return;
        }
        let px_pt = m.inverse() * pos_mm;
        let sx = (px_pt.x.floor() as isize).clamp(0, r.width as isize - 1) as usize;
        let sy = (px_pt.y.floor() as isize).clamp(0, r.height as isize - 1) as usize;
        if r.consumed[sy * r.width as usize + sx] {
            *status = "Magic Wand: those pixels were already extracted".into();
            return;
        }

        let mut delta = magic_wand_select(&r.rgba, r.width as usize, r.height as usize, (sx, sy), &self.wand_opts);
        for (d, &c) in delta.iter_mut().zip(&r.consumed) {
            if c {
                *d = false;
            }
        }
        let mode = if add {
            WandMode::Add
        } else if subtract {
            WandMode::Subtract
        } else {
            WandMode::Replace
        };
        match (&mut self.wand_mask, mode) {
            (Some(base), WandMode::Add | WandMode::Subtract) if base.len() == delta.len() => combine_mask(base, &delta, mode),
            _ => self.wand_mask = Some(delta),
        }
        self.update_wand_preview(ctx, editor, canvas);
        let count = self.active_wand_mask().map_or(0, |m| m.iter().filter(|&&b| b).count());
        *status = format!("Magic Wand: {count} px selected ({} contour(s))", self.contours);
    }

    fn update_wand_preview(&mut self, ctx: &egui::Context, editor: &Editor, canvas: &mut Canvas) {
        canvas.trace_preview.clear();
        self.contours = 0;
        let (Some(id), Some(r), Some(mask)) = (self.source, &self.raster, self.active_wand_mask()) else {
            canvas.clear_wand_overlay();
            return;
        };
        let mut overlay = vec![0u8; (r.width as usize) * (r.height as usize) * 4];
        for (i, &on) in mask.iter().enumerate() {
            if on {
                let p = i * 4;
                overlay[p] = 0x20;
                overlay[p + 1] = 0xc8;
                overlay[p + 2] = 0xff;
                overlay[p + 3] = 0x60;
            }
        }
        canvas.set_wand_overlay(ctx, id, r.width, r.height, overlay);
        let Some(m) = editor.trace_transform(id, (r.width, r.height)) else { return };
        let paths = self.trace_wand(self.preview_outer);
        self.contours = paths.len();
        canvas.trace_preview = paths
            .iter()
            .flat_map(|p| flatten(&ops::transformed(p, m), 0.05))
            .map(|l| l.points)
            .collect();
    }

    fn commit_detach(&mut self, editor: &mut Editor, layer: LayerId, canvas: &mut Canvas, use_wand: bool, status: &mut String) {
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let (w, h) = (r.width as usize, r.height as usize);
        let base_mask = if use_wand {
            let Some(m) = self.active_wand_mask() else {
                *status = "Trace & Detach: click an image with Magic Wand first".into();
                return;
            };
            m
        } else {
            mask_from_rgba(&r.rgba, w, h, self.opts.threshold, self.opts.invert)
        };
        let keep = fill_interior_holes(&base_mask, w, h);
        let paths = if use_wand {
            self.trace_wand(true)
        } else {
            self.trace(true)
        };
        let Some((cropped_rgba, crop_px)) = mask_to_masked_rgba(&r.rgba, w, h, &keep) else {
            *status = "Trace & Detach: nothing to detach".into();
            return;
        };
        let Some(png) = encode_png(cropped_rgba, crop_px.2, crop_px.3) else {
            *status = "Trace & Detach: failed to encode PNG".into();
            return;
        };
        match editor.trace_and_detach(id, layer, &paths, (r.width, r.height), png, crop_px, "Trace & Detach") {
            Ok(_) => {
                *status = format!("Trace & Detach: detached subject with {} outer contour(s)", paths.len());
                canvas.trace_preview.clear();
                canvas.clear_wand_overlay();
                self.wand_mask = None;
                self.source = None;
                self.raster = None;
            }
            Err(e) => *status = format!("Trace & Detach: {e}"),
        }
    }

    fn commit_wand(&mut self, editor: &mut Editor, layer: LayerId, canvas: &mut Canvas, outer_only: bool, status: &mut String) {
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let paths = self.trace_wand(outer_only);
        let name = if outer_only { "Trace Outer Edge" } else { "Trace Selection" };
        match editor.add_trace(id, layer, &paths, (r.width, r.height), name) {
            Ok(_) => {
                *status = format!("{name}: placed {} contour(s) on the active layer", paths.len());
                canvas.trace_preview.clear();
                canvas.clear_wand_overlay();
                self.wand_mask = None;
                self.source = None;
            }
            Err(e) => *status = format!("{name}: {e}"),
        }
    }

    fn commit_extract(&mut self, editor: &mut Editor, canvas: &mut Canvas, use_wand: bool, outer_base: bool, status: &mut String) {
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let (w, h) = (r.width as usize, r.height as usize);
        let mask = if use_wand {
            let Some(m) = self.active_wand_mask() else {
                *status = "Extract to Layer: click an image with Magic Wand first".into();
                return;
            };
            m
        } else {
            let mut m = mask_from_rgba(&r.rgba, w, h, self.opts.threshold, self.opts.invert);
            for (slot, &c) in m.iter_mut().zip(&r.consumed) {
                if c {
                    *slot = false;
                }
            }
            m
        };
        let paths = if use_wand {
            self.trace_wand(outer_base)
        } else {
            self.trace(outer_base)
        };
        let (layer_name, color) = if outer_base {
            ("Layer — Shadow Base".to_owned(), Rgba::rgb(0x38, 0x38, 0x42))
        } else {
            let rgb = sample_average_rgb(&r.rgba, w, h, &mask).unwrap_or([0xD0, 0x30, 0x30]);
            let name = format!("Layer — {} #{:02X}{:02X}{:02X}", color_name(rgb), rgb[0], rgb[1], rgb[2]);
            (name, Rgba::rgb(rgb[0], rgb[1], rgb[2]))
        };
        let dilate = if self.dilate_extract { 1 } else { 0 };
        match editor.extract_to_layer(id, &paths, (r.width, r.height), &mask, dilate, &layer_name, color) {
            Ok(_) => {
                *status = format!("Extracted {} contour(s) to {layer_name}", paths.len());
                canvas.trace_preview.clear();
                canvas.clear_wand_overlay();
                self.wand_mask = None;
                self.raster_sig = 0; // force reload with updated consumed_mask
                self.dirty = true;
            }
            Err(e) => *status = format!("Extract to Layer: {e}"),
        }
    }

    fn image_utility_ui(&mut self, ui: &mut Ui, editor: &mut Editor, id: ObjectId, canvas: &mut Canvas, status: &mut String) {
        let (has_crop, has_consumed) = match editor.doc.find(id).map(|o| &o.kind) {
            Some(ObjectKind::Image(img)) => (img.crop_rect.is_some(), img.consumed_mask.is_some()),
            _ => (false, false),
        };
        let cropping = canvas.crop_image == Some(id);
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(cropping, if cropping { "Done Cropping" } else { "Crop Image" }).clicked() {
                canvas.crop_image = if cropping { None } else { Some(id) };
                if canvas.crop_image.is_some() {
                    *status = "Drag the amber handles to crop image borders (Enter/Esc to finish)".into();
                }
            }
            if has_crop && ui.button("Reset Crop").clicked() {
                if let Err(e) = editor.set_image_crop(id, None) {
                    *status = format!("Reset Crop: {e}");
                } else {
                    *status = "Image crop reset".into();
                }
            }
            if has_consumed && ui.button("Reset Extracted Mask").clicked() {
                if let Err(e) = editor.reset_image_consumed_mask(id) {
                    *status = format!("Reset Extracted Mask: {e}");
                } else {
                    self.raster_sig = 0;
                    self.dirty = true;
                    *status = "Restored all extracted pixels on source image".into();
                }
            }
        });
    }

    /// Tool Options UI shown when Magic Wand (`W`) is active.
    pub fn wand_ui(&mut self, ui: &mut Ui, editor: &mut Editor, layer: LayerId, canvas: &mut Canvas, status: &mut String) {
        if let Some(id) = Self::target(editor) {
            self.ensure_raster(editor, id);
            self.image_utility_ui(ui, editor, id, canvas, status);
            ui.separator();
        }
        let mut changed = false;
        changed |= ui.add(egui::Slider::new(&mut self.wand_opts.tolerance, 0.0..=100.0).text("Tolerance")).changed();
        changed |= ui.checkbox(&mut self.wand_opts.contiguous, "Contiguous (flood fill)").changed();
        changed |= ui.checkbox(&mut self.wand_invert, "Invert Selection").changed();
        ui.checkbox(&mut self.dilate_extract, "Dilate mask (1 px) on Extract");
        changed |= ui
            .add(egui::Slider::new(&mut self.opts.blur_sigma, 0.0..=4.0).text("Image smoothing (Scale)"))
            .changed();
        changed |= ui.add(egui::Slider::new(&mut self.opts.smoothing, 0.0..=1.0).text("Corner smoothing")).changed();
        ui.horizontal(|ui| {
            changed |= ui.selectable_value(&mut self.preview_outer, false, "All lines").changed();
            changed |= ui.selectable_value(&mut self.preview_outer, true, "Outer edge").changed();
            if ui.button("Clear Selection").clicked() {
                self.wand_mask = None;
                canvas.clear_wand_overlay();
                canvas.trace_preview.clear();
                self.contours = 0;
            }
        });
        if changed && self.wand_mask.is_some() {
            self.update_wand_preview(ui.ctx(), editor, canvas);
        }
        let has_sel = self.wand_mask.is_some();
        if has_sel {
            ui.weak(format!("{} contour(s) in Magic Wand selection", self.contours));
        } else {
            ui.weak("Click on a placed image to sample a color.");
        }
        ui.add_enabled_ui(has_sel, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Extract to Layer").on_hover_text("Create a colored layer from the selection and punch it out of the image").clicked() {
                    self.commit_extract(editor, canvas, true, false, status);
                }
                if ui.button("Extract Outer Base Layer").on_hover_text("Create a solid shadowbox backing layer from the outer silhouette").clicked() {
                    self.commit_extract(editor, canvas, true, true, status);
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Trace Selection").clicked() {
                    self.commit_wand(editor, layer, canvas, false, status);
                }
                if ui.button("Trace Outer Edge").clicked() {
                    self.commit_wand(editor, layer, canvas, true, status);
                }
                if ui.button("Trace & Detach").clicked() {
                    self.commit_detach(editor, layer, canvas, true, status);
                }
            });
        });
    }

    /// The selected image, if exactly one placed image is selected.
    fn target(editor: &Editor) -> Option<ObjectId> {
        let [id] = editor.selection.as_slice() else { return None };
        matches!(editor.doc.find(*id)?.kind, ObjectKind::Image(_)).then_some(*id)
    }

    fn update_preview(&mut self, editor: &Editor, canvas: &mut Canvas) {
        canvas.trace_preview.clear();
        self.contours = 0;
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let Some(m) = editor.trace_transform(id, (r.width, r.height)) else { return };
        let paths = self.trace(self.preview_outer);
        self.contours = paths.len();
        canvas.trace_preview = paths
            .iter()
            .flat_map(|p| flatten(&ops::transformed(p, m), 0.05))
            .map(|l| l.points)
            .collect();
    }

    fn commit(&mut self, editor: &mut Editor, layer: LayerId, canvas: &mut Canvas, outer_only: bool, status: &mut String) {
        let (Some(id), Some(r)) = (self.source, &self.raster) else { return };
        let paths = self.trace(outer_only);
        let name = if outer_only { "Trace Outer Edge" } else { "Trace" };
        match editor.add_trace(id, layer, &paths, (r.width, r.height), name) {
            Ok(_) => {
                *status = format!("{name}: placed {} contour(s) on the active layer", paths.len());
                canvas.trace_preview.clear();
                // The new cut path is selected now; the preview returns when the image is selected again.
                self.source = None;
            }
            Err(e) => *status = format!("{name}: {e}"),
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, editor: &mut Editor, layer: LayerId, canvas: &mut Canvas, status: &mut String) {
        let Some(id) = Self::target(editor) else {
            ui.weak("Select one placed image to trace it into cut lines.");
            if self.source.take().is_some() || !canvas.trace_preview.is_empty() {
                canvas.trace_preview.clear();
                self.raster = None;
                self.contours = 0;
            }
            return;
        };
        if !self.ensure_raster(editor, id) {
            ui.weak("This image could not be read for tracing.");
            return;
        }
        self.image_utility_ui(ui, editor, id, canvas, status);
        ui.separator();

        ui.label("Opaque images trace their dark areas; images with transparency trace their opaque shape.");
        let mut changed = false;
        changed |= ui.add(egui::Slider::new(&mut self.opts.threshold, 1..=254).text("Threshold")).changed();
        changed |= ui
            .add(egui::Slider::new(&mut self.opts.blur_sigma, 0.0..=4.0).text("Image smoothing (Scale)"))
            .on_hover_text("Gaussian pre-smoothing (px) before contour extraction to clean low-res/JPEG noise")
            .changed();
        changed |= ui.add(egui::Slider::new(&mut self.opts.smoothing, 0.0..=1.0).text("Corner smoothing")).changed();
        changed |= ui
            .add(egui::DragValue::new(&mut self.opts.min_area_px).range(0.0..=10_000.0).speed(0.5).prefix("Ignore specks under ").suffix(" px²"))
            .changed();
        changed |= ui.checkbox(&mut self.opts.invert, "Invert (trace the light areas)").changed();
        ui.horizontal(|ui| {
            changed |= ui.checkbox(&mut self.live_preview, "Preview").changed();
            changed |= ui.selectable_value(&mut self.preview_outer, false, "All lines").changed();
            changed |= ui.selectable_value(&mut self.preview_outer, true, "Outer edge").changed();
        });
        if changed || self.dirty {
            self.dirty = false;
            if self.live_preview && !self.has_wand_selection() {
                self.update_preview(editor, canvas);
            } else if !self.live_preview && !self.has_wand_selection() {
                canvas.trace_preview.clear();
                self.contours = 0;
            }
        }
        if self.live_preview {
            ui.weak(format!("{} contour(s) in the preview", self.contours));
        }
        ui.checkbox(&mut self.dilate_extract, "Dilate mask (1 px) on Extract");
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Extract to Layer")
                .on_hover_text("Create a colored layer from the traced shapes and punch them out of the image")
                .clicked()
            {
                self.commit_extract(editor, canvas, false, false, status);
            }
            if ui
                .button("Extract Outer Base Layer")
                .on_hover_text("Create a shadowbox backing layer from the outer silhouette")
                .clicked()
            {
                self.commit_extract(editor, canvas, false, true, status);
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Trace").on_hover_text("Create every cut line shown in the preview").clicked() {
                self.commit(editor, layer, canvas, false, status);
            }
            if ui.button("Trace Outer Edge").on_hover_text("Create only the outermost cut lines").clicked() {
                self.commit(editor, layer, canvas, true, status);
            }
            if ui
                .button("Trace & Detach")
                .on_hover_text("Create the outer cut line and remove the exterior background from the image")
                .clicked()
            {
                self.commit_detach(editor, layer, canvas, false, status);
            }
        });
    }
}
