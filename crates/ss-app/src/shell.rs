//! Workspace chrome that is not part of the document: the Design/Send workflow mode and which
//! right-dock drawer is open. Changing any of it never touches the undo history.

use crate::canvas::Tool;

/// Project-level workflow stage, like the Design and Send tabs of Silhouette Studio.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum WorkMode {
    /// Drawing, tracing and arranging on the cutting mat.
    #[default]
    Design,
    /// Choosing the cut settings and sending the job to the cutter.
    Send,
}

impl WorkMode {
    pub const ALL: [Self; 2] = [Self::Design, Self::Send];

    pub fn label(self) -> &'static str {
        match self {
            Self::Design => "Design",
            Self::Send => "Send",
        }
    }
}

/// A drawer of the right icon dock. Only one is open at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockPanel {
    PageSetup,
    Properties,
    ImageEffects,
    TraceWand,
    Replicate,
    Layers,
    /// Options of the active tool (points, brush, corner radius, sides, picked style); only
    /// offered while a tool that has some is active.
    ToolOptions,
}

impl DockPanel {
    /// Editing panels, listed under the divider below Page Setup.
    pub const EDITING: [Self; 5] = [Self::Properties, Self::ImageEffects, Self::TraceWand, Self::Replicate, Self::Layers];

    pub fn label(self) -> &'static str {
        match self {
            Self::PageSetup => "Page Setup",
            Self::Properties => "Properties",
            Self::ImageEffects => "Image Effects",
            Self::TraceWand => "Trace & Magic Wand",
            Self::Replicate => "Replicate",
            Self::Layers => "Layers",
            Self::ToolOptions => "Tool Options",
        }
    }

    pub fn tooltip(self) -> &'static str {
        match self {
            Self::PageSetup => "Page Setup: mat, media, grid and registration marks",
            Self::Properties => "Properties: fill and line colors, size, rotation and modify",
            Self::ImageEffects => "Image Effects: crop, saturation, contrast and brightness",
            Self::TraceWand => "Trace & Magic Wand: select colors, extract paper layers, trace",
            Self::Replicate => "Replicate: copies, mirror, rows, columns and grids",
            Self::Layers => "Layers: visibility, locks and the active layer",
            Self::ToolOptions => "Tool Options for the active tool",
        }
    }
}

/// Whether `tool` has options of its own that live in the Tool Options drawer. The Magic Wand's
/// options sit in the Trace & Magic Wand drawer instead.
pub fn tool_options_available(tool: Tool) -> bool {
    matches!(tool, Tool::EditPoints | Tool::Eraser | Tool::RoundedRect | Tool::Polygon | Tool::StyleEyedropper)
}

/// Session-only chrome state. The app starts in Design mode with every drawer closed so the
/// cutting mat has the whole window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShellState {
    pub mode: WorkMode,
    pub active_panel: Option<DockPanel>,
}

impl ShellState {
    /// Opens `panel`, or closes it when it is already the open one.
    pub fn toggle_panel(&mut self, panel: DockPanel) {
        self.active_panel = if self.active_panel == Some(panel) { None } else { Some(panel) };
    }

    pub fn close_panel(&mut self) {
        self.active_panel = None;
    }

    /// Opens `panel` only when no drawer is open, so it never replaces one the user chose.
    pub fn open_if_closed(&mut self, panel: DockPanel) {
        self.active_panel.get_or_insert(panel);
    }

    /// Switches workflow mode; returns whether it changed.
    pub fn set_mode(&mut self, mode: WorkMode) -> bool {
        std::mem::replace(&mut self.mode, mode) != mode
    }

    /// Drops a Tool Options drawer whose tool no longer has options.
    pub fn sync_tool(&mut self, tool: Tool) {
        if self.active_panel == Some(DockPanel::ToolOptions) && !tool_options_available(tool) {
            self.active_panel = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_in_design_mode_with_every_drawer_closed() {
        let s = ShellState::default();
        assert_eq!(s.mode, WorkMode::Design);
        assert_eq!(s.active_panel, None);
    }

    #[test]
    fn dock_icons_open_one_drawer_and_toggle_it_closed() {
        let mut s = ShellState::default();
        s.toggle_panel(DockPanel::Layers);
        assert_eq!(s.active_panel, Some(DockPanel::Layers));
        s.toggle_panel(DockPanel::PageSetup);
        assert_eq!(s.active_panel, Some(DockPanel::PageSetup), "a second icon replaces the first drawer");
        s.toggle_panel(DockPanel::PageSetup);
        assert_eq!(s.active_panel, None, "the same icon again collapses it");
        s.toggle_panel(DockPanel::Replicate);
        s.close_panel();
        assert_eq!(s.active_panel, None);
    }

    #[test]
    fn the_wand_opens_its_drawer_only_when_none_is_open() {
        let mut s = ShellState::default();
        s.open_if_closed(DockPanel::TraceWand);
        assert_eq!(s.active_panel, Some(DockPanel::TraceWand));
        s.toggle_panel(DockPanel::Layers);
        s.open_if_closed(DockPanel::TraceWand);
        assert_eq!(s.active_panel, Some(DockPanel::Layers), "an open drawer is never replaced");
    }

    #[test]
    fn switching_mode_reports_changes_and_keeps_the_drawer_choice() {
        let mut s = ShellState::default();
        s.toggle_panel(DockPanel::Properties);
        assert!(s.set_mode(WorkMode::Send));
        assert!(!s.set_mode(WorkMode::Send));
        assert!(s.set_mode(WorkMode::Design));
        assert_eq!(s.active_panel, Some(DockPanel::Properties));
    }

    #[test]
    fn toggling_drawers_and_modes_never_touches_undo_history() {
        let mut ed = ss_doc::Editor::new(ss_doc::Document::default());
        let before = (ed.history.undo_label().map(str::to_owned), ed.history.redo_label().map(str::to_owned), ed.dirty);
        let mut s = ShellState::default();
        for panel in DockPanel::EDITING {
            s.toggle_panel(panel);
            s.set_mode(WorkMode::Send);
            s.set_mode(WorkMode::Design);
            s.close_panel();
        }
        s.sync_tool(Tool::Select);
        assert_eq!((ed.history.undo_label().map(str::to_owned), ed.history.redo_label().map(str::to_owned), ed.dirty), before);
        assert_eq!(ed.undo(), None, "there is still nothing to undo");
    }

    #[test]
    fn tool_options_drawer_closes_with_its_tool() {
        let mut s = ShellState::default();
        s.toggle_panel(DockPanel::ToolOptions);
        s.sync_tool(Tool::Eraser);
        assert_eq!(s.active_panel, Some(DockPanel::ToolOptions));
        s.sync_tool(Tool::Select);
        assert_eq!(s.active_panel, None);
        s.toggle_panel(DockPanel::Layers);
        s.sync_tool(Tool::Select);
        assert_eq!(s.active_panel, Some(DockPanel::Layers), "other drawers are not affected");
    }
}
