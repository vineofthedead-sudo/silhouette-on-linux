//! Mouse cursor shown over the canvas: which icon the active tool, the thing under the pointer
//! and the pan state call for. The decision is a pure function so it can be tested without a window.

use egui::CursorIcon;
use ss_doc::Tool;

/// Direction of a resize handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeAxis {
    NwSe,
    NeSw,
    Horizontal,
    Vertical,
}

impl ResizeAxis {
    fn icon(self) -> CursorIcon {
        match self {
            Self::NwSe => CursorIcon::ResizeNwSe,
            Self::NeSw => CursorIcon::ResizeNeSw,
            Self::Horizontal => CursorIcon::ResizeHorizontal,
            Self::Vertical => CursorIcon::ResizeVertical,
        }
    }
}

/// Axis of the scale handle at `index`, numbered clockwise from the top-left corner (the order of
/// the canvas's `HANDLES`): corners, then the edge midpoints between them.
pub fn handle_axis(index: usize) -> ResizeAxis {
    match index % 8 {
        0 | 4 => ResizeAxis::NwSe,
        2 | 6 => ResizeAxis::NeSw,
        1 | 5 => ResizeAxis::Vertical,
        _ => ResizeAxis::Horizontal,
    }
}

/// Axis of a scale drag from its fixed `anchor` and grabbed `start` point (page mm, y down):
/// one scaled direction is an edge, two are a corner whose diagonal follows the signs.
pub fn drag_axis(anchor: (f64, f64), start: (f64, f64), sx_on: bool, sy_on: bool) -> ResizeAxis {
    match (sx_on, sy_on) {
        (true, false) => ResizeAxis::Horizontal,
        (false, true) => ResizeAxis::Vertical,
        _ if (start.0 - anchor.0) * (start.1 - anchor.1) >= 0.0 => ResizeAxis::NwSe,
        _ => ResizeAxis::NeSw,
    }
}

/// What lies under the pointer, or is being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Nothing,
    /// An object, or the selection, that a drag would move.
    Movable,
    /// A scale handle of the selection or of the crop rectangle.
    Resize(ResizeAxis),
    Rotate,
    /// A path node or curve handle (Edit Points).
    Node,
    /// The image being cropped, away from its handles: a drag draws a new rectangle.
    CropArea,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorState {
    pub tool: Tool,
    /// Send mode: the design can only be panned and zoomed.
    pub view_only: bool,
    /// Space is held, so a drag pans.
    pub space_held: bool,
    /// The canvas is being panned right now (middle drag, Space+drag, or a Send-mode drag).
    pub panning: bool,
    /// The primary button is down on the canvas.
    pub dragging: bool,
    pub target: Target,
}

pub fn cursor_icon(s: CursorState) -> CursorIcon {
    if s.panning {
        return CursorIcon::Grabbing;
    }
    if s.view_only || s.space_held {
        return CursorIcon::Grab;
    }
    match s.target {
        Target::Resize(axis) => return axis.icon(),
        Target::CropArea => return CursorIcon::Crosshair,
        _ => {}
    }
    match s.tool {
        Tool::Line
        | Tool::Rectangle
        | Tool::RoundedRect
        | Tool::Ellipse
        | Tool::Polygon
        | Tool::Polyline
        | Tool::Pen
        | Tool::Freehand
        | Tool::Knife
        | Tool::Eraser
        | Tool::MagicWand => CursorIcon::Crosshair,
        Tool::Text => CursorIcon::Text,
        // The closest system cursor to "pick up and copy" a style.
        Tool::StyleEyedropper => CursorIcon::Copy,
        Tool::Select | Tool::EditPoints => match s.target {
            Target::Movable | Target::Rotate | Target::Node if s.dragging => CursorIcon::Grabbing,
            Target::Movable | Target::Rotate | Target::Node => CursorIcon::Grab,
            _ => CursorIcon::Default,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_TOOLS: [Tool; 15] = Tool::ALL;

    fn state(tool: Tool, target: Target) -> CursorState {
        CursorState { tool, view_only: false, space_held: false, panning: false, dragging: false, target }
    }

    #[test]
    fn drawing_and_cutting_tools_use_the_crosshair_and_text_uses_the_text_cursor() {
        let drawing = [
            Tool::Line,
            Tool::Rectangle,
            Tool::RoundedRect,
            Tool::Ellipse,
            Tool::Polygon,
            Tool::Polyline,
            Tool::Pen,
            Tool::Freehand,
            Tool::Knife,
            Tool::Eraser,
            Tool::MagicWand,
        ];
        for tool in drawing {
            for target in [Target::Nothing, Target::Movable, Target::Node] {
                assert_eq!(cursor_icon(state(tool, target)), CursorIcon::Crosshair, "{tool:?} over {target:?}");
            }
            let mut dragging = state(tool, Target::Nothing);
            dragging.dragging = true;
            assert_eq!(cursor_icon(dragging), CursorIcon::Crosshair, "{tool:?} while drawing");
        }
        assert_eq!(cursor_icon(state(Tool::Text, Target::Nothing)), CursorIcon::Text);
        assert_eq!(cursor_icon(state(Tool::Text, Target::Movable)), CursorIcon::Text);
        for target in [Target::Nothing, Target::Movable] {
            assert_eq!(cursor_icon(state(Tool::StyleEyedropper, target)), CursorIcon::Copy);
        }
    }

    #[test]
    fn select_and_edit_points_show_grab_over_movable_things_and_default_on_the_empty_mat() {
        for tool in [Tool::Select, Tool::EditPoints] {
            assert_eq!(cursor_icon(state(tool, Target::Nothing)), CursorIcon::Default);
            assert_eq!(cursor_icon(state(tool, Target::Movable)), CursorIcon::Grab);
            assert_eq!(cursor_icon(state(tool, Target::Node)), CursorIcon::Grab);
            assert_eq!(cursor_icon(state(tool, Target::Rotate)), CursorIcon::Grab);
            for target in [Target::Movable, Target::Node, Target::Rotate] {
                let mut s = state(tool, target);
                s.dragging = true;
                assert_eq!(cursor_icon(s), CursorIcon::Grabbing, "{tool:?} dragging {target:?}");
            }
        }
    }

    #[test]
    fn resize_handles_show_directional_cursors_in_every_tool_context() {
        assert_eq!(cursor_icon(state(Tool::Select, Target::Resize(ResizeAxis::NwSe))), CursorIcon::ResizeNwSe);
        assert_eq!(cursor_icon(state(Tool::Select, Target::Resize(ResizeAxis::NeSw))), CursorIcon::ResizeNeSw);
        assert_eq!(cursor_icon(state(Tool::Select, Target::Resize(ResizeAxis::Horizontal))), CursorIcon::ResizeHorizontal);
        assert_eq!(cursor_icon(state(Tool::Select, Target::Resize(ResizeAxis::Vertical))), CursorIcon::ResizeVertical);
        // The crop rectangle belongs to no tool: its handles resize and the image draws a new one.
        for tool in ALL_TOOLS {
            assert_eq!(cursor_icon(state(tool, Target::Resize(ResizeAxis::NwSe))), CursorIcon::ResizeNwSe, "{tool:?}");
            assert_eq!(cursor_icon(state(tool, Target::CropArea)), CursorIcon::Crosshair, "{tool:?}");
        }
    }

    #[test]
    fn handle_indices_map_clockwise_from_the_top_left_corner() {
        let axes: Vec<ResizeAxis> = (0..8).map(handle_axis).collect();
        assert_eq!(
            axes,
            [
                ResizeAxis::NwSe,
                ResizeAxis::Vertical,
                ResizeAxis::NeSw,
                ResizeAxis::Horizontal,
                ResizeAxis::NwSe,
                ResizeAxis::Vertical,
                ResizeAxis::NeSw,
                ResizeAxis::Horizontal
            ]
        );
    }

    #[test]
    fn a_scale_drag_keeps_the_axis_of_the_handle_it_grabbed() {
        // Box (0,0)-(10,10); the anchor is the corner opposite the grabbed handle.
        assert_eq!(drag_axis((10.0, 10.0), (0.0, 0.0), true, true), ResizeAxis::NwSe, "top-left");
        assert_eq!(drag_axis((0.0, 10.0), (10.0, 0.0), true, true), ResizeAxis::NeSw, "top-right");
        assert_eq!(drag_axis((0.0, 0.0), (10.0, 10.0), true, true), ResizeAxis::NwSe, "bottom-right");
        assert_eq!(drag_axis((10.0, 0.0), (0.0, 10.0), true, true), ResizeAxis::NeSw, "bottom-left");
        assert_eq!(drag_axis((0.0, 5.0), (10.0, 5.0), true, false), ResizeAxis::Horizontal);
        assert_eq!(drag_axis((5.0, 0.0), (5.0, 10.0), false, true), ResizeAxis::Vertical);
    }

    #[test]
    fn panning_shows_grabbing_and_send_mode_shows_the_open_hand() {
        for tool in ALL_TOOLS {
            let mut s = state(tool, Target::Movable);
            s.panning = true;
            assert_eq!(cursor_icon(s), CursorIcon::Grabbing, "{tool:?} while panning");
            let mut held = state(tool, Target::Nothing);
            held.space_held = true;
            assert_eq!(cursor_icon(held), CursorIcon::Grab, "{tool:?} with Space held");
            let mut send = state(tool, Target::Nothing);
            send.view_only = true;
            assert_eq!(cursor_icon(send), CursorIcon::Grab, "{tool:?} in Send mode");
            send.panning = true;
            assert_eq!(cursor_icon(send), CursorIcon::Grabbing);
        }
    }
}
