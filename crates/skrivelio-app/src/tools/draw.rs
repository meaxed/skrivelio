//! Freehand and shape drawing controller.
//!
//! A gesture paints a live draft object and never mutates the document. On release the final
//! geometry is simplified (pen) or validated (tiny clicks ignored) and exactly one `add_object`
//! command is committed.

use super::Modifiers;
use crate::editor_state::{EditorState, ToolKind};
use skrivelio_core::commands;
use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::ids::new_id;
use skrivelio_core::model::{Object, ShapeObject, StrokeObject};
use skrivelio_core::strokes::{capture_stroke, SIMPLIFY_TOLERANCE_PT};

/// Minimum drawn line/shape size in points.
pub const MIN_DRAW_SIZE_PT: f64 = 2.0;
/// Minimum distance between captured pen samples in points.
pub const PEN_SAMPLE_DISTANCE_PT: f64 = 0.3;
/// Snap step for Shift-constrained lines and endpoints.
pub const DRAW_SNAP_DEGREES: f64 = 15.0;

/// Pure-Rust pen/shape drawing state machine.
pub struct DrawController {
    tool: ToolKind,
    draft: Option<Object>,
    start: Option<Point>,
    points: Vec<Point>,
    page_id: Option<String>,
}

impl Default for DrawController {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawController {
    /// Create a draw controller (initially inactive).
    #[must_use]
    pub fn new() -> Self {
        Self {
            tool: ToolKind::Select,
            draft: None,
            start: None,
            points: Vec::new(),
            page_id: None,
        }
    }

    /// Switch tools, cancelling any active draft.
    pub fn set_tool(&mut self, tool: ToolKind) {
        if tool != self.tool {
            self.cancel();
        }
        self.tool = tool;
    }

    /// True while a draft exists.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.draft.is_some()
    }

    /// Current live draft.
    #[must_use]
    pub fn draft_object(&self) -> Option<&Object> {
        self.draft.as_ref()
    }

    /// Live measurement label for the HUD.
    #[must_use]
    pub fn measurement_label(&self) -> Option<String> {
        let draft = self.draft.as_ref()?;
        match draft {
            Object::Line(line) | Object::Arrow(line) => {
                let dx = line.p2.x - line.p1.x;
                let dy = line.p2.y - line.p1.y;
                let length_cm = skrivelio_core::units::pt_to_mm(dx.hypot(dy)) / 10.0;
                let angle = (-dy).atan2(dx).to_degrees().rem_euclid(360.0);
                Some(format!("{length_cm:.2} cm · {angle:.1}°"))
            }
            Object::Rect(shape) | Object::Ellipse(shape) => Some(format!(
                "{:.2} × {:.2} cm",
                skrivelio_core::units::pt_to_mm(shape.geometry.rect.w) / 10.0,
                skrivelio_core::units::pt_to_mm(shape.geometry.rect.h) / 10.0
            )),
            _ => None,
        }
    }

    /// Start a draw gesture.
    pub fn press(
        &mut self,
        state: &mut EditorState,
        page_point: Point,
        modifiers: Modifiers,
    ) -> bool {
        if !self.tool.is_draw() {
            return false;
        }
        let Some(page_id) = state.active_page_id() else {
            return false;
        };
        state.clear_selection();
        self.page_id = Some(page_id);
        self.start = Some(page_point);
        self.points = vec![page_point];
        let identifier = new_id();
        let style = state.draw_style.clone();
        self.draft = Some(match self.tool {
            ToolKind::Pen => Object::Stroke(StrokeObject {
                id: identifier,
                opacity: 1.0,
                points: vec![page_point, page_point],
                color: style.stroke,
                width_pt: style.width_pt,
            }),
            ToolKind::Line | ToolKind::Arrow => {
                let mut line = if self.tool == ToolKind::Arrow {
                    skrivelio_core::model::LineObject::new_arrow(identifier, page_point, page_point)
                } else {
                    skrivelio_core::model::LineObject::new_line(identifier, page_point, page_point)
                };
                line.color = style.stroke;
                line.width_pt = style.width_pt;
                line.dash = style.dash;
                line.head_start = "none".to_string();
                line.head_end = if self.tool == ToolKind::Arrow {
                    "arrow".to_string()
                } else {
                    "none".to_string()
                };
                Object::Line(line)
            }
            ToolKind::Rect | ToolKind::Ellipse => {
                let rect = Rect::new(page_point.x, page_point.y, 1.0, 1.0);
                let mut shape = ShapeObject::new(identifier, rect);
                shape.stroke_color = style.stroke;
                shape.stroke_width_pt = style.width_pt;
                shape.fill = style.fill.unwrap_or_else(|| "none".to_string());
                shape.dash = style.dash;
                if self.tool == ToolKind::Ellipse {
                    Object::Ellipse(shape)
                } else {
                    Object::Rect(shape)
                }
            }
            ToolKind::Select
            | ToolKind::BoxSelect
            | ToolKind::Text
            | ToolKind::Math
            | ToolKind::Equation => return false,
        });
        let _ = modifiers;
        true
    }

    /// Update the live draft from pointer motion.
    pub fn move_to(&mut self, page_point: Point, modifiers: Modifiers) -> bool {
        let Some(start) = self.start else {
            return false;
        };
        let Some(draft) = self.draft.as_mut() else {
            return false;
        };
        match self.tool {
            ToolKind::Pen => {
                let should_sample = self.points.last().is_none_or(|last| {
                    (page_point.x - last.x).hypot(page_point.y - last.y) >= PEN_SAMPLE_DISTANCE_PT
                });
                if should_sample {
                    self.points.push(page_point);
                    if let Object::Stroke(stroke) = draft {
                        stroke.points = self.points.clone();
                    }
                }
            }
            ToolKind::Line | ToolKind::Arrow => {
                let end = constrain_line(start, page_point, modifiers.shift);
                if let Object::Line(line) | Object::Arrow(line) = draft {
                    line.p2 = end;
                }
            }
            ToolKind::Rect | ToolKind::Ellipse => {
                let rect = constrain_rect(start, page_point, modifiers.shift);
                if let Object::Rect(shape) | Object::Ellipse(shape) = draft {
                    shape.geometry.rect = rect;
                }
            }
            ToolKind::Select
            | ToolKind::BoxSelect
            | ToolKind::Text
            | ToolKind::Math
            | ToolKind::Equation => return false,
        }
        true
    }

    /// Finish the gesture, committing one command when the draft is valid.
    pub fn release(
        &mut self,
        state: &mut EditorState,
        page_point: Point,
        modifiers: Modifiers,
    ) -> Result<bool, String> {
        if self.draft.is_none() {
            return Ok(false);
        }
        self.move_to(page_point, modifiers);
        let Some(draft) = self.draft.take() else {
            return Ok(false);
        };
        let Some(page_id) = self.page_id.clone() else {
            self.cancel();
            return Ok(false);
        };
        self.start = None;
        self.page_id = None;
        let final_object = match self.tool {
            ToolKind::Pen => {
                let captured = capture_stroke(&self.points, SIMPLIFY_TOLERANCE_PT, true);
                if captured.len() < 2 {
                    self.points.clear();
                    return Ok(false);
                }
                match draft {
                    Object::Stroke(mut stroke) => {
                        stroke.points = captured;
                        Object::Stroke(stroke)
                    }
                    other => other,
                }
            }
            ToolKind::Line | ToolKind::Arrow => {
                let valid = match &draft {
                    Object::Line(line) | Object::Arrow(line) => {
                        (line.p2.x - line.p1.x).hypot(line.p2.y - line.p1.y) >= MIN_DRAW_SIZE_PT
                    }
                    _ => false,
                };
                if !valid {
                    self.points.clear();
                    return Ok(false);
                }
                draft
            }
            ToolKind::Rect | ToolKind::Ellipse => {
                let valid = match &draft {
                    Object::Rect(shape) | Object::Ellipse(shape) => {
                        shape.geometry.rect.w >= MIN_DRAW_SIZE_PT
                            && shape.geometry.rect.h >= MIN_DRAW_SIZE_PT
                    }
                    _ => false,
                };
                if !valid {
                    self.points.clear();
                    return Ok(false);
                }
                draft
            }
            ToolKind::Select
            | ToolKind::BoxSelect
            | ToolKind::Text
            | ToolKind::Math
            | ToolKind::Equation => return Ok(false),
        };
        self.points.clear();
        let command = commands::add_object(&state.project.document, &page_id, final_object, None)
            .map_err(|error| error.to_string())?;
        // Leave the new object unselected: a selection box around the ink would otherwise sit on
        // top of the page and interfere with continued writing/drawing.
        state
            .execute_command(command, None)
            .map_err(|error| error.to_string())
    }

    /// Cancel the active draft with no command.
    pub fn cancel(&mut self) -> bool {
        let active = self.draft.is_some();
        self.draft = None;
        self.start = None;
        self.points.clear();
        self.page_id = None;
        active
    }
}

fn constrain_line(start: Point, point: Point, snap: bool) -> Point {
    if !snap {
        return point;
    }
    let dx = point.x - start.x;
    let dy = point.y - start.y;
    let length = dx.hypot(dy);
    if length <= 1e-9 {
        return point;
    }
    let step = DRAW_SNAP_DEGREES.to_radians();
    let angle = (dy.atan2(dx) / step).round() * step;
    Point::new(
        start.x + angle.cos() * length,
        start.y + angle.sin() * length,
    )
}

fn constrain_rect(start: Point, point: Point, square: bool) -> Rect {
    let mut dx = point.x - start.x;
    let mut dy = point.y - start.y;
    if square {
        let size = dx.abs().max(dy.abs());
        dx = if dx < 0.0 { -size } else { size };
        dy = if dy < 0.0 { -size } else { size };
    }
    Rect::from_points(start, Point::new(start.x + dx, start.y + dy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_state::EditorState;
    use skrivelio_core::Project;

    fn blank_state() -> EditorState {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        project
            .document
            .pages
            .get_mut(&page_id)
            .unwrap()
            .objects
            .clear();
        EditorState::new(project)
    }

    fn page_id(state: &EditorState) -> String {
        state.active_page_id().unwrap()
    }

    fn draw(tool: ToolKind, end: Point, modifiers: Modifiers) -> (EditorState, DrawController) {
        let mut state = blank_state();
        let mut controller = DrawController::new();
        controller.set_tool(tool);
        assert!(controller.press(&mut state, Point::new(10.0, 10.0), modifiers));
        controller.move_to(end, modifiers);
        controller.release(&mut state, end, modifiers).unwrap();
        (state, controller)
    }

    #[test]
    fn every_draw_tool_commits_one_command() {
        for tool in [
            ToolKind::Pen,
            ToolKind::Line,
            ToolKind::Arrow,
            ToolKind::Rect,
            ToolKind::Ellipse,
        ] {
            let end = if tool == ToolKind::Pen {
                Point::new(90.0, 70.0)
            } else {
                Point::new(100.0, 80.0)
            };
            let (state, _controller) = draw(tool, end, Modifiers::default());
            let page = state.project.document.pages.get(&page_id(&state)).unwrap();
            assert_eq!(page.objects.len(), 1, "{tool:?}");
            assert_eq!(state.undo.len(), 1, "{tool:?}");
            let expected = match tool {
                ToolKind::Pen => "stroke",
                ToolKind::Line | ToolKind::Arrow => "line",
                ToolKind::Rect => "rect",
                ToolKind::Ellipse => "ellipse",
                ToolKind::Select
                | ToolKind::BoxSelect
                | ToolKind::Text
                | ToolKind::Math
                | ToolKind::Equation => {
                    unreachable!()
                }
            };
            assert_eq!(page.objects[0].object_type(), expected);
        }
    }

    #[test]
    fn drawing_does_not_leave_the_new_object_selected() {
        for tool in [
            ToolKind::Pen,
            ToolKind::Line,
            ToolKind::Arrow,
            ToolKind::Rect,
            ToolKind::Ellipse,
        ] {
            let end = if tool == ToolKind::Pen {
                Point::new(90.0, 70.0)
            } else {
                Point::new(100.0, 80.0)
            };
            let (state, _controller) = draw(tool, end, Modifiers::default());
            assert!(
                state.selection.is_empty(),
                "{tool:?} left a selection box on the finished drawing"
            );
        }
    }

    #[test]
    fn draw_style_width_applies_to_every_draw_tool() {
        for tool in [
            ToolKind::Pen,
            ToolKind::Line,
            ToolKind::Arrow,
            ToolKind::Rect,
            ToolKind::Ellipse,
        ] {
            let mut state = blank_state();
            state.draw_style.width_pt = 4.5;
            let mut controller = DrawController::new();
            controller.set_tool(tool);
            let start = Point::new(10.0, 10.0);
            let end = Point::new(100.0, 80.0);
            assert!(controller.press(&mut state, start, Modifiers::default()));
            controller.move_to(end, Modifiers::default());
            assert!(controller
                .release(&mut state, end, Modifiers::default())
                .unwrap());
            let page = state.project.document.pages.get(&page_id(&state)).unwrap();
            let width = match &page.objects[0] {
                Object::Stroke(stroke) => stroke.width_pt,
                Object::Line(line) | Object::Arrow(line) => line.width_pt,
                Object::Rect(shape) | Object::Ellipse(shape) => shape.stroke_width_pt,
                other => panic!("unexpected object {other:?}"),
            };
            assert!(
                (width - 4.5).abs() <= 1e-9,
                "{tool:?} ignored the draw style width: {width}"
            );
        }
    }

    #[test]
    fn pen_uses_capture_simplification() {
        let mut state = blank_state();
        let mut controller = DrawController::new();
        controller.set_tool(ToolKind::Pen);
        controller.press(&mut state, Point::new(0.0, 0.0), Modifiers::default());
        for index in 1..30 {
            controller.move_to(Point::new(f64::from(index), 0.2), Modifiers::default());
        }
        controller
            .release(&mut state, Point::new(30.0, 0.0), Modifiers::default())
            .unwrap();
        let Object::Stroke(stroke) = &state
            .project
            .document
            .pages
            .get(&page_id(&state))
            .unwrap()
            .objects[0]
        else {
            panic!("expected stroke");
        };
        assert!(stroke.points.len() >= 2);
        assert!(stroke.points.len() < 30);
    }

    #[test]
    fn tiny_clicks_are_ignored() {
        for tool in [
            ToolKind::Line,
            ToolKind::Arrow,
            ToolKind::Rect,
            ToolKind::Ellipse,
        ] {
            let (state, _) = draw(tool, Point::new(10.5, 10.5), Modifiers::default());
            assert_eq!(state.undo.len(), 0, "{tool:?}");
            assert_eq!(
                state
                    .project
                    .document
                    .pages
                    .get(&page_id(&state))
                    .unwrap()
                    .objects
                    .len(),
                0
            );
        }
    }

    #[test]
    fn escape_cancels_draft_with_zero_commands() {
        let mut state = blank_state();
        let mut controller = DrawController::new();
        controller.set_tool(ToolKind::Rect);
        controller.press(&mut state, Point::new(10.0, 10.0), Modifiers::default());
        controller.move_to(Point::new(90.0, 80.0), Modifiers::default());
        assert!(controller.is_active());
        assert!(controller.cancel());
        assert_eq!(state.undo.len(), 0);
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page_id(&state))
                .unwrap()
                .objects
                .len(),
            0
        );
    }

    #[test]
    fn shift_constrains_square_and_angle() {
        let (square_state, _) = draw(
            ToolKind::Rect,
            Point::new(110.0, 40.0),
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        let Object::Rect(shape) = &square_state
            .project
            .document
            .pages
            .get(&page_id(&square_state))
            .unwrap()
            .objects[0]
        else {
            panic!("expected rect");
        };
        assert!((shape.geometry.rect.w - shape.geometry.rect.h).abs() <= 1e-9);

        let (line_state, _) = draw(
            ToolKind::Line,
            Point::new(110.0, 40.0),
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        let Object::Line(line) = &line_state
            .project
            .document
            .pages
            .get(&page_id(&line_state))
            .unwrap()
            .objects[0]
        else {
            panic!("expected line");
        };
        let angle = (line.p2.y - line.p1.y)
            .atan2(line.p2.x - line.p1.x)
            .to_degrees();
        assert!((angle % 15.0).abs() <= 1e-3, "angle {angle}");
    }

    #[test]
    fn switching_tools_cancels_draft() {
        let mut state = blank_state();
        let mut controller = DrawController::new();
        controller.set_tool(ToolKind::Pen);
        controller.press(&mut state, Point::new(1.0, 1.0), Modifiers::default());
        assert!(controller.is_active());
        controller.set_tool(ToolKind::Select);
        assert!(!controller.is_active());
        assert_eq!(state.undo.len(), 0);
    }
}
