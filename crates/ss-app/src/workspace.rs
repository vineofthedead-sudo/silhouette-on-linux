//! Multi-tab document workspace: every tab owns its own editor (document, undo history, layers),
//! file paths, active layer, mat display and viewport. The type has no UI dependencies so the
//! tab and close-prompt rules can be unit tested.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ss_doc::{CuttingMat, Document, EditError, Editor, Layer, LayerId, Object, ObjectKind, Page};
use ss_geom::{Affine, Vec2};

use crate::canvas::{Canvas, Viewport};

pub const BLANK_NAME: &str = "Untitled";
/// Media preset of the mat the `+` button and `Ctrl+T` create.
pub const NEW_MAT_MEDIA: &str = "12x12";

pub type TabId = u64;

pub struct DocumentTab {
    pub id: TabId,
    pub editor: Editor,
    /// File the design was opened or imported from (any supported format).
    pub source: Option<PathBuf>,
    /// Native project file that `Save` writes back to.
    pub project: Option<PathBuf>,
    pub active_layer: LayerId,
    pub viewport: Option<Viewport>,
    pub mat: CuttingMat,
}

impl DocumentTab {
    fn new(id: TabId, doc: Document, tolerance: f64) -> Self {
        let mat = CuttingMat::for_page(&doc.page);
        let mut editor = Editor::new(doc);
        editor.tolerance = tolerance;
        Self { id, active_layer: editor.doc.default_layer(), editor, source: None, project: None, viewport: None, mat }
    }

    /// The file that names this tab: the project once saved, else the original source.
    pub fn path(&self) -> Option<&Path> {
        self.project.as_deref().or(self.source.as_deref())
    }

    /// File name shown on the tab and used in prompts.
    pub fn name(&self) -> String {
        self.path().and_then(Path::file_name).map_or_else(|| BLANK_NAME.to_string(), |n| n.to_string_lossy().into_owned())
    }

    /// File stem kept for `Save` and `Export` default names.
    pub fn stem(&self) -> String {
        self.path().and_then(Path::file_stem).map_or_else(|| BLANK_NAME.to_string(), |s| s.to_string_lossy().into_owned())
    }

    pub fn is_dirty(&self) -> bool {
        self.editor.dirty
    }

    /// A blank, never-edited `Untitled` mat that opening a file may replace.
    pub fn is_pristine(&self) -> bool {
        self.path().is_none() && !self.editor.dirty && self.editor.doc.objects.is_empty() && !self.editor.history.can_undo()
    }

    fn has_path(&self, p: &Path) -> bool {
        self.source.as_deref() == Some(p) || self.project.as_deref() == Some(p)
    }
}

/// A dirty tab waiting for the "Save changes?" answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingClose {
    pub tab: TabId,
    /// The whole app is closing: continue with the next dirty tab afterwards.
    pub quit: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseStep {
    /// Nothing to ask: the tab was closed, or (for quit) there is nothing left to save.
    Done,
    /// The prompt for `Workspace::pending` must be answered first.
    Prompt,
}

/// Objects copied from any tab, with the layers they sat on. It belongs to the workspace, not a
/// tab, so a design can be copied into another open document.
#[derive(Default)]
pub struct Clipboard {
    objects: Vec<Object>,
    layers: Vec<Layer>,
    pastes: u32,
}

impl Clipboard {
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }
}

fn collect_layers(o: &Object, out: &mut Vec<LayerId>) {
    if !out.contains(&o.layer) {
        out.push(o.layer);
    }
    if let ObjectKind::Group { children } = &o.kind {
        children.iter().for_each(|c| collect_layers(c, out));
    }
}

fn remap_layers(o: &mut Object, map: &HashMap<LayerId, LayerId>, fallback: LayerId) {
    o.layer = map.get(&o.layer).copied().unwrap_or(fallback);
    if let ObjectKind::Group { children } = &mut o.kind {
        children.iter_mut().for_each(|c| remap_layers(c, map, fallback));
    }
}

pub struct Workspace {
    pub clipboard: Clipboard,
    pub tabs: Vec<DocumentTab>,
    pub active: usize,
    pub pending: Option<PendingClose>,
    next_id: TabId,
    media: String,
    tolerance: f64,
}

impl Workspace {
    pub fn new(doc: Document, media: &str, tolerance: f64) -> Self {
        Self { clipboard: Clipboard::default(), tabs: vec![DocumentTab::new(1, doc, tolerance)], active: 0, pending: None, next_id: 2, media: media.to_string(), tolerance }
    }

    /// Copies the active tab's selection (geometry, fill, stroke, cut action and layer) to the
    /// workspace clipboard. Returns how many objects were copied.
    pub fn copy_selection(&mut self) -> usize {
        let editor = &self.tabs[self.active].editor;
        let objects: Vec<Object> = editor.selected().into_iter().cloned().collect();
        if objects.is_empty() {
            return 0;
        }
        let mut ids = Vec::new();
        objects.iter().for_each(|o| collect_layers(o, &mut ids));
        let layers = ids.iter().filter_map(|id| editor.doc.layer(*id).cloned()).collect();
        let n = objects.len();
        self.clipboard = Clipboard { objects, layers, pastes: 0 };
        n
    }

    /// Pastes the clipboard into the active tab as one undo step, each further paste `step_mm`
    /// away from the last. Every copied layer is matched in this document by id, then by name,
    /// and created when missing, so a design keeps its layers across tabs.
    pub fn paste(&mut self, step_mm: f64) -> Result<usize, EditError> {
        if self.clipboard.is_empty() {
            return Err(EditError::NotApplicable("The clipboard is empty"));
        }
        self.clipboard.pastes += 1;
        let shift = Affine::translate(Vec2::new(step_mm, step_mm) * f64::from(self.clipboard.pastes));
        let mut objs = self.clipboard.objects.clone();
        let src_layers = self.clipboard.layers.clone();
        let tab = &mut self.tabs[self.active];
        let active = tab.active_layer;
        tab.editor.apply("Paste", move |doc, sel| {
            let mut map = HashMap::new();
            for src in &src_layers {
                let id = if doc.layer(src.id).is_some() {
                    src.id
                } else if let Some(l) = doc.layers.iter().find(|l| l.name == src.name) {
                    l.id
                } else {
                    let layer = Layer { id: Layer::new("").id, ..src.clone() };
                    let id = layer.id;
                    doc.layers.push(layer);
                    id
                };
                map.insert(src.id, id);
            }
            let fallback = if doc.layer(active).is_some() { active } else { doc.default_layer() };
            let n = objs.len();
            *sel = Vec::with_capacity(n);
            for o in &mut objs {
                o.reassign_ids();
                remap_layers(o, &map, fallback);
                o.transform = shift * o.transform;
                sel.push(o.id);
            }
            doc.objects.append(&mut objs);
            Ok(n)
        })
    }

    pub fn tab(&self) -> &DocumentTab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut DocumentTab {
        &mut self.tabs[self.active]
    }

    pub fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn find_by_path(&self, p: &Path) -> Option<usize> {
        self.tabs.iter().position(|t| t.has_path(p))
    }

    pub fn dirty_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.is_dirty()).count()
    }

    fn blank_doc(&self, media: &str) -> Document {
        let page = Page::preset(media).or_else(|| Page::preset(&self.media)).unwrap_or_default();
        Document { page, ..Document::default() }
    }

    fn stash(&mut self, canvas: &Canvas) {
        let t = &mut self.tabs[self.active];
        t.viewport = Some(canvas.viewport());
        t.mat = canvas.mat;
    }

    fn enter(&mut self, canvas: &mut Canvas) {
        canvas.reset_for_document_switch();
        let t = &self.tabs[self.active];
        canvas.mat = t.mat;
        match t.viewport {
            Some(v) => canvas.set_viewport(v),
            None => {
                let r = canvas.fit_rect(t.editor.doc.page.rect());
                canvas.fit_to(r);
            }
        }
    }

    /// Makes tab `idx` the active one, remembering the pan/zoom of the tab being left.
    pub fn switch_to(&mut self, canvas: &mut Canvas, idx: usize) -> bool {
        if idx >= self.tabs.len() {
            return false;
        }
        if idx != self.active {
            self.stash(canvas);
            self.active = idx;
            self.enter(canvas);
        }
        true
    }

    fn push_tab(&mut self, canvas: &mut Canvas, doc: Document) -> usize {
        self.stash(canvas);
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(DocumentTab::new(id, doc, self.tolerance));
        self.active = self.tabs.len() - 1;
        self.enter(canvas);
        self.active
    }

    /// Opens a blank mat of `media` (falling back to the default) in a new tab.
    pub fn new_tab(&mut self, canvas: &mut Canvas, media: &str) -> usize {
        let doc = self.blank_doc(media);
        self.push_tab(canvas, doc)
    }

    /// Opens `doc` in a new tab, or in place of the active tab when that is a blank unmodified
    /// `Untitled` mat. `project` is set only for native files, which `Save` writes back in place.
    pub fn open_document(&mut self, canvas: &mut Canvas, doc: Document, source: PathBuf, project: Option<PathBuf>) -> usize {
        let idx = if self.tab().is_pristine() {
            let id = self.tab().id;
            let fresh = DocumentTab::new(id, doc, self.tolerance);
            self.tabs[self.active] = fresh;
            self.enter(canvas);
            self.active
        } else {
            self.push_tab(canvas, doc)
        };
        let t = &mut self.tabs[idx];
        t.source = Some(source);
        t.project = project;
        let page = canvas.fit_rect(t.editor.doc.page.rect());
        let r = t.editor.doc.bounds().map_or(page, |b| b.union(page));
        canvas.fit_to(r);
        idx
    }

    /// Removes a tab without asking. The workspace never goes empty: closing the last tab leaves
    /// a fresh blank mat.
    pub fn close_tab(&mut self, canvas: &mut Canvas, id: TabId) {
        let Some(idx) = self.index_of(id) else { return };
        self.pending = self.pending.filter(|p| p.tab != id);
        let was_active = idx == self.active;
        if !was_active {
            self.stash(canvas);
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            let doc = self.blank_doc(&self.media.clone());
            let nid = self.next_id;
            self.next_id += 1;
            self.tabs.push(DocumentTab::new(nid, doc, self.tolerance));
            self.active = 0;
            self.enter(canvas);
            return;
        }
        if idx < self.active {
            self.active -= 1;
        } else if was_active {
            self.active = idx.min(self.tabs.len() - 1);
        }
        if was_active {
            self.enter(canvas);
        }
    }

    /// Closes a tab; a dirty one is brought to the front and queued for the save prompt instead.
    pub fn request_close(&mut self, canvas: &mut Canvas, id: TabId) -> CloseStep {
        let Some(idx) = self.index_of(id) else { return CloseStep::Done };
        if !self.tabs[idx].is_dirty() {
            self.close_tab(canvas, id);
            return CloseStep::Done;
        }
        self.switch_to(canvas, idx);
        self.pending = Some(PendingClose { tab: id, quit: false });
        CloseStep::Prompt
    }

    /// Quitting prompts for each unsaved tab in turn; `Done` means every tab is clean.
    pub fn request_quit(&mut self, canvas: &mut Canvas) -> CloseStep {
        let Some(idx) = self.tabs.iter().position(DocumentTab::is_dirty) else {
            self.pending = None;
            return CloseStep::Done;
        };
        let id = self.tabs[idx].id;
        self.switch_to(canvas, idx);
        self.pending = Some(PendingClose { tab: id, quit: true });
        CloseStep::Prompt
    }

    /// Finishes a prompt after the tab was saved or its changes were discarded.
    pub fn finish_pending(&mut self, canvas: &mut Canvas) -> CloseStep {
        let Some(p) = self.pending.take() else { return CloseStep::Done };
        self.close_tab(canvas, p.tab);
        if p.quit { self.request_quit(canvas) } else { CloseStep::Done }
    }

    pub fn cancel_pending(&mut self) {
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ss_doc::Object;
    use ss_geom::{Rect, Shape};

    fn ws() -> (Workspace, Canvas) {
        (Workspace::new(Document::default(), "12x12", 0.05), Canvas::default())
    }

    fn draw(t: &mut DocumentTab) {
        let layer = t.active_layer;
        t.editor.add(Object::path("Box", layer, Rect::new(0.0, 0.0, 10.0, 10.0).to_path(0.0)));
    }

    #[test]
    fn new_tabs_are_independent_documents_with_their_own_history_and_viewport() {
        let (mut w, mut c) = ws();
        draw(w.tab_mut());
        assert!(w.tab().is_dirty());
        c.view.zoom = 3.5;

        let b = w.new_tab(&mut c, NEW_MAT_MEDIA);
        assert_eq!((b, w.active, w.tabs.len()), (1, 1, 2));
        assert!((w.tab().editor.doc.page.width_mm - 304.8).abs() < 1e-9);
        assert!(w.tab().editor.doc.objects.is_empty() && !w.tab().editor.history.can_undo());
        assert_ne!(w.tabs[0].id, w.tabs[1].id);
        c.view.zoom = 7.0;
        c.mat = CuttingMat::None;

        w.switch_to(&mut c, 0);
        assert_eq!(w.tab().editor.doc.objects.len(), 1);
        assert!(w.tab().editor.history.can_undo());
        assert_eq!(c.view.zoom, 3.5, "pan/zoom restored for the first tab");
        assert_eq!(c.mat, CuttingMat::default());

        w.switch_to(&mut c, 1);
        assert_eq!(c.view.zoom, 7.0);
        assert_eq!(c.mat, CuttingMat::None);
        assert!(!w.tab().is_dirty());
        assert!(!w.switch_to(&mut c, 9));
    }

    #[test]
    fn opening_replaces_a_pristine_untitled_tab_but_not_a_used_one() {
        let (mut w, mut c) = ws();
        assert!(w.tab().is_pristine());
        let p = PathBuf::from("/tmp/cards/birthday.studio3");
        w.open_document(&mut c, Document::default(), p.clone(), None);
        assert_eq!(w.tabs.len(), 1, "blank Untitled was replaced");
        assert_eq!(w.tab().name(), "birthday.studio3");
        assert_eq!(w.tab().stem(), "birthday");
        assert!(w.tab().project.is_none());
        assert_eq!(w.find_by_path(&p), Some(0));

        let native = PathBuf::from("/tmp/cards/box.ssrs");
        w.open_document(&mut c, Document::default(), native.clone(), Some(native.clone()));
        assert_eq!(w.tabs.len(), 2, "an opened file is not pristine");
        assert_eq!(w.tab().name(), "box.ssrs");

        // A blank tab that was edited, or edited and undone, is kept.
        w.new_tab(&mut c, "a4");
        draw(w.tab_mut());
        w.tab_mut().editor.undo();
        assert!(!w.tab().is_pristine());
        w.open_document(&mut c, Document::default(), "/tmp/x.svg".into(), None);
        assert_eq!(w.tabs.len(), 4);
    }

    #[test]
    fn copy_in_one_tab_pastes_into_another_with_geometry_style_and_layer_name() {
        use ss_doc::{CutAction, Rgba, Style};

        let (mut w, mut c) = ws();
        let t = w.tab_mut();
        let petals = ss_doc::Layer { color: Rgba::rgb(200, 40, 90), ..ss_doc::Layer::new("Layer — Petals") };
        let petals_id = petals.id;
        t.editor.doc.layers.push(petals);
        let mut ring = Rect::new(0.0, 0.0, 30.0, 30.0).to_path(0.0);
        ring.extend(Rect::new(10.0, 10.0, 20.0, 20.0).to_path(0.0));
        let mut piece = Object::path("Petal", petals_id, ring.clone());
        piece.style = Style::paper(Rgba::rgb(200, 40, 90));
        piece.style.stroke_width_mm = 0.3;
        piece.cut = CutAction::Perforate;
        let id = t.editor.add(piece);
        t.editor.select_only(id);
        assert_eq!(w.copy_selection(), 1);

        w.new_tab(&mut c, NEW_MAT_MEDIA);
        assert_eq!(w.tab().editor.doc.layers.len(), 1);
        assert_eq!(w.paste(5.0).unwrap(), 1);
        let doc = &w.tab().editor.doc;
        let layer = doc.layers.iter().find(|l| l.name == "Layer — Petals").expect("source layer is recreated by name");
        assert_eq!(layer.color, Rgba::rgb(200, 40, 90));
        let o = &doc.objects[0];
        assert_eq!(o.layer, layer.id, "pasted object lives on the recreated layer, not a foreign id");
        assert_ne!(o.id, id);
        assert_eq!(o.style.fill, Some(Rgba::rgb(200, 40, 90)));
        assert_eq!(o.style.stroke, Rgba::rgb(200, 40, 90).darker(0.55));
        assert_eq!(o.style.stroke_width_mm, 0.3);
        assert_eq!(o.cut, CutAction::Perforate);
        let ObjectKind::Path { path, .. } = &o.kind else { panic!("path expected") };
        assert_eq!(**path, ring, "bezier geometry including the hole is untouched");
        assert_eq!(o.transform.translation(), Vec2::new(5.0, 5.0));
        assert_eq!(w.tab().editor.selection, vec![o.id]);

        // A second paste reuses the layer and steps further away; one undo removes only that paste.
        w.paste(5.0).unwrap();
        assert_eq!(w.tab().editor.doc.layers.len(), 2);
        assert_eq!(w.tab().editor.doc.objects[1].transform.translation(), Vec2::new(10.0, 10.0));
        assert_eq!(w.tab_mut().editor.undo().as_deref(), Some("Paste"));
        assert_eq!(w.tab().editor.doc.objects.len(), 1);

        // Pasting back into the original tab keeps its own layer instead of duplicating it.
        w.switch_to(&mut c, 0);
        w.paste(5.0).unwrap();
        assert_eq!(w.tab().editor.doc.layers.len(), 2);
        assert_eq!(w.tab().editor.doc.objects.last().unwrap().layer, petals_id);
    }

    #[test]
    fn clean_tabs_close_immediately_and_the_workspace_never_empties() {
        let (mut w, mut c) = ws();
        w.new_tab(&mut c, "a4");
        w.new_tab(&mut c, "letter");
        let ids: Vec<_> = w.tabs.iter().map(|t| t.id).collect();
        assert_eq!(w.request_close(&mut c, ids[1]), CloseStep::Done);
        assert_eq!(w.tabs.len(), 2);
        assert_eq!(w.tab().id, ids[2], "active tab stays the same when another closes");
        assert_eq!(w.request_close(&mut c, ids[2]), CloseStep::Done);
        assert_eq!(w.tab().id, ids[0]);
        assert_eq!(w.request_close(&mut c, ids[0]), CloseStep::Done);
        assert_eq!(w.tabs.len(), 1);
        assert!(w.tab().is_pristine());
        assert_eq!(w.request_close(&mut c, 999), CloseStep::Done);
    }

    #[test]
    fn closing_a_dirty_tab_prompts_and_cancel_keeps_it() {
        let (mut w, mut c) = ws();
        w.new_tab(&mut c, NEW_MAT_MEDIA);
        let dirty = w.tabs[0].id;
        draw(&mut w.tabs[0]);
        assert_eq!(w.active, 1);

        assert_eq!(w.request_close(&mut c, dirty), CloseStep::Prompt);
        assert_eq!(w.pending, Some(PendingClose { tab: dirty, quit: false }));
        assert_eq!(w.tab().id, dirty, "the tab being asked about is shown");
        assert_eq!(w.tabs.len(), 2);

        w.cancel_pending();
        assert!(w.pending.is_none());
        assert_eq!(w.tabs.len(), 2);

        // Don't Save / Save both end in finish_pending once the tab is saved or discarded.
        assert_eq!(w.request_close(&mut c, dirty), CloseStep::Prompt);
        assert_eq!(w.finish_pending(&mut c), CloseStep::Done);
        assert_eq!(w.tabs.len(), 1);
        assert!(w.index_of(dirty).is_none());
    }

    #[test]
    fn quitting_asks_about_every_unsaved_tab_in_turn() {
        let (mut w, mut c) = ws();
        w.new_tab(&mut c, NEW_MAT_MEDIA);
        w.new_tab(&mut c, NEW_MAT_MEDIA);
        draw(&mut w.tabs[0]);
        draw(&mut w.tabs[2]);
        let (a, b) = (w.tabs[0].id, w.tabs[2].id);
        assert_eq!(w.dirty_count(), 2);

        assert_eq!(w.request_quit(&mut c), CloseStep::Prompt);
        assert_eq!(w.pending, Some(PendingClose { tab: a, quit: true }));
        // Discarding the first leads straight to the second.
        assert_eq!(w.finish_pending(&mut c), CloseStep::Prompt);
        assert_eq!(w.pending, Some(PendingClose { tab: b, quit: true }));
        // Saving the second (dirty cleared by the caller) leaves only the clean tab: ready to quit.
        w.tab_mut().editor.dirty = false;
        assert_eq!(w.finish_pending(&mut c), CloseStep::Done);
        assert_eq!(w.dirty_count(), 0);
        assert_eq!(w.request_quit(&mut c), CloseStep::Done);

        // Cancelling during quit aborts the whole thing.
        let (mut w, mut c) = ws();
        draw(w.tab_mut());
        assert_eq!(w.request_quit(&mut c), CloseStep::Prompt);
        w.cancel_pending();
        assert_eq!(w.tabs.len(), 1);
        assert!(w.tab().is_dirty());
    }

    #[test]
    fn opening_imported_documents_syncs_mat_to_page_dimensions() {
        let (mut w, mut c) = ws();
        assert_eq!(w.tab().mat, CuttingMat::Cameo12);
        assert_eq!(c.mat, CuttingMat::Cameo12);

        // Custom 12x6 in (.scut2 style): replaces pristine Untitled and clears Cameo 12x12 mat.
        let doc_12x6 = Document { page: Page::for_size(304.8, 152.4), ..Document::default() };
        w.open_document(&mut c, doc_12x6, PathBuf::from("/tmp/beer.scut2"), None);
        assert_eq!(w.tab().editor.doc.page.media, "custom");
        assert_eq!(w.tab().mat, CuttingMat::None);
        assert_eq!(c.mat, CuttingMat::None);

        // Standard 12x24 in: opens in a new tab with Cameo24 mat.
        let doc_12x24 = Document { page: Page::preset("12x24").unwrap(), ..Document::default() };
        w.open_document(&mut c, doc_12x24, PathBuf::from("/tmp/long.studio3"), None);
        assert_eq!(w.tab().mat, CuttingMat::Cameo24);
        assert_eq!(c.mat, CuttingMat::Cameo24);

        // Switching back to the 12x6 tab restores CuttingMat::None.
        w.switch_to(&mut c, 0);
        assert_eq!(c.mat, CuttingMat::None);
    }
}
