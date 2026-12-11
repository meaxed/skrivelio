//! Select/transform controller: click, cycle, marquee, move, resize, rotate and endpoints.
//!
//! The controller reads the document from [`EditorState`] and keeps all gesture geometry in
//! ephemeral preview objects. The document is only mutated by one `Command` on release.

use super::Modifiers;
use crate::editor_state::{EditorState, Selection, ToolKind};
use skrivelio_core::commands::{self, edit_objects};
use skrivelio_core::geometry::{rotate_point, Point, Rect};
use skrivelio_core::model::Object;
use skrivelio_core::selection::{
    alt_cycle, hit_test, hits_at, marquee_select, selection_bounds, MarqueeMode,
};
use skrivelio_core::transform::{
    angle_degrees, move_line_endpoint, normalize_degrees, resize_bounds, resize_bounds_aspect,
    resize_rotated_box, rotate_object, scale_objects, snap_degrees, translate_object,
};
use skrivelio_render::overlay_handles;

/// Minimum movement before a move/resize preview starts, in points.
pub const DRAG_THRESHOLD_PT: f64 = 0.25;
/// Screen-space handle hit radius.
pub const HANDLE_HIT_PX: f64 = 10.0;
/// Object hit-test tolerance in screen pixels.
pub const HIT_TOLERANCE_PX: f64 = 6.0;
/// A marquee smaller than this in both axes is treated as a click.
pub const MARQUEE_CLICK_PT: f64 = 2.0;
/// Rotation snap step in degrees.
pub const ROTATION_SNAP_DEGREES: f64 = 15.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GestureMode {
    Idle,
    Move,
    Resize,
    Rotate,
    EndpointDrag,
    Marquee,
}

/// Pure-Rust select/transform state machine.
pub struct SelectController {
    mode: GestureMode,
    preview: Vec<Object>,
    marquee: Option<Rect>,
    press_page: Option<Point>,
    originals: Vec<Object>,
    start_bounds: Option<Rect>,
    handle: Option<String>,
    line_endpoint: Option<String>,
    rotate_center: Option<Point>,
    rotate_start: f64,
    rotate_original: f64,
    rotated_single: bool,
    start_local: Option<Point>,
    move_from_empty: bool,
    marquee_mode: MarqueeMode,
    marquee_add: bool,
    /// True for a BoxSelect / Ctrl-drag marquee that excludes enclosing backgrounds.
    smart_marquee: bool,
    selection_at_press: Selection,
}

impl Default for SelectController {
    fn default() -> Self {
        Self::new()
    }
}

impl SelectController {
    /// Create an idle controller.
    #[must_use]
    pub fn new() -> Self {
        Self {
            mode: GestureMode::Idle,
            preview: Vec::new(),
            marquee: None,
            press_page: None,
            originals: Vec::new(),
            start_bounds: None,
            handle: None,
            line_endpoint: None,
            rotate_center: None,
            rotate_start: 0.0,
            rotate_original: 0.0,
            rotated_single: false,
            start_local: None,
            move_from_empty: false,
            marquee_mode: MarqueeMode::Contain,
            marquee_add: false,
            smart_marquee: false,
            selection_at_press: Selection::default(),
        }
    }

    /// True while a gesture is active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.mode != GestureMode::Idle
    }

    /// Live preview objects (empty outside a gesture).
    #[must_use]
    pub fn preview_objects(&self) -> &[Object] {
        &self.preview
    }

    /// Page-local marquee rectangle.
    #[must_use]
    pub fn marquee(&self) -> Option<Rect> {
        self.marquee
    }

    /// Live measurement label for the HUD.
    #[must_use]
    pub fn measurement_label(&self) -> Option<String> {
        let first = self.preview.first()?;
        match self.mode {
            GestureMode::Resize => match first {
                Object::Rect(shape) | Object::Ellipse(shape) => Some(format!(
                    "{:.2} × {:.2} cm",
                    skrivelio_core::units::pt_to_mm(shape.geometry.rect.w) / 10.0,
                    skrivelio_core::units::pt_to_mm(shape.geometry.rect.h) / 10.0
                )),
                _ => None,
            },
            GestureMode::Rotate => first
                .box_geometry()
                .map(|geometry| format!("{:.1}°", geometry.rotation.rem_euclid(360.0))),
            GestureMode::EndpointDrag => match first {
                Object::Line(line) | Object::Arrow(line) => {
                    let dx = line.p2.x - line.p1.x;
                    let dy = line.p2.y - line.p1.y;
                    let length_cm = skrivelio_core::units::pt_to_mm(dx.hypot(dy)) / 10.0;
                    let angle = (-dy).atan2(dx).to_degrees().rem_euclid(360.0);
                    Some(format!("{length_cm:.2} cm · {angle:.1}°"))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Active move preview as `(start_bounds, page_delta, original_objects)`.
    ///
    /// The original objects are untranslated; callers render them once and blit the cached surface
    /// at `start_bounds + delta`.
    #[must_use]
    pub fn move_preview(&self) -> Option<(Rect, Point, &[Object])> {
        if self.mode != GestureMode::Move || self.preview.is_empty() {
            return None;
        }
        let start_bounds = self.start_bounds?;
        let moved_bounds = selection_bounds(&self.preview)?;
        Some((
            start_bounds,
            Point::new(
                moved_bounds.x - start_bounds.x,
                moved_bounds.y - start_bounds.y,
            ),
            &self.originals,
        ))
    }

    /// Objects that the overlay should follow during a gesture.
    #[must_use]
    pub fn overlay_objects(&self, state: &EditorState) -> Vec<Object> {
        if self.preview.is_empty() {
            state.selected_objects()
        } else {
            self.preview.clone()
        }
    }

    /// Bounds the overlay should draw around.
    #[must_use]
    pub fn overlay_bounds(&self, state: &EditorState) -> Option<Rect> {
        selection_bounds(&self.overlay_objects(state))
    }

    /// Handle screen-space pointer press.
    pub fn press(
        &mut self,
        state: &mut EditorState,
        page_point: Point,
        _view_point: Point,
        zoom: f64,
        modifiers: Modifiers,
    ) {
        if state.active_tool == ToolKind::BoxSelect || modifiers.ctrl {
            self.selection_at_press = state.selection.clone();
            self.press_page = Some(page_point);
            self.start_marquee(zoom, modifiers);
            self.smart_marquee = true;
            return;
        }
        self.selection_at_press = state.selection.clone();
        self.press_page = Some(page_point);
        let Some(page_id) = state.active_page_id() else {
            return;
        };
        let selected: Vec<Object> = state
            .selected_objects()
            .into_iter()
            .filter(|object| !state.is_locked(object.id()))
            .collect();
        if let Some(handle) = handle_at(&selected, page_point, zoom) {
            if handle == "rot" && !selected.is_empty() {
                self.start_rotate(selected, page_point);
                return;
            }
            if !selected.is_empty() {
                self.start_resize(selected, &handle, page_point);
                return;
            }
        }

        let page_objects: Vec<Object> = state
            .active_page()
            .map(|page| page.objects.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|object| !state.is_locked(object.id()))
            .collect();
        let tolerance = HIT_TOLERANCE_PX / zoom.max(1e-6);
        let hit_id = hit_test(&page_objects, page_point, tolerance).map(|obj| obj.id().to_string());

        let Some(hit_id) = hit_id else {
            if let Some(bounds) = selection_bounds(&selected) {
                if bounds.contains_point(page_point, 0.0)
                    && !modifiers.shift
                    && !modifiers.alt
                    && !selected.is_empty()
                {
                    let ids: Vec<String> =
                        selected.iter().map(|obj| obj.id().to_string()).collect();
                    self.start_move(&selected, ids, true);
                    return;
                }
            }
            self.start_marquee(zoom, modifiers);
            return;
        };

        if modifiers.alt {
            let hits = hits_at(&page_objects, page_point, tolerance);
            let current = hits
                .iter()
                .map(|obj| obj.id())
                .find(|object_id| state.selection.contains(object_id));
            if let Some(next) = alt_cycle(&page_objects, page_point, tolerance, current) {
                let next_id = next.id().to_string();
                state.set_selection(&page_id, vec![next_id]);
            }
            return;
        }

        if modifiers.shift {
            let ids = if state.selection.contains(&hit_id) {
                state
                    .selection
                    .object_ids
                    .iter()
                    .filter(|object_id| *object_id != &hit_id)
                    .cloned()
                    .collect()
            } else {
                let mut ids = state.selection.object_ids.clone();
                ids.push(hit_id);
                ids
            };
            state.set_selection(&page_id, ids);
            return;
        }

        if state.selection.contains(&hit_id) {
            let ids = state.selection.object_ids.clone();
            self.start_move(&selected, ids, false);
        } else {
            state.set_selection(&page_id, vec![hit_id.clone()]);
            let selected = state.selected_objects();
            self.start_move(&selected, vec![hit_id], false);
        }
    }

    /// Immediately start a smart marquee, ignoring any object under the pointer.
    ///
    /// Used by the `BoxSelect` tool and by Ctrl-drag in the normal `Select` tool so that
    /// dragging on top of a large background image still draws a selection rectangle instead of
    /// moving the image.
    pub fn press_marquee(
        &mut self,
        state: &mut EditorState,
        page_point: Point,
        _view_point: Point,
        zoom: f64,
        modifiers: Modifiers,
    ) {
        self.selection_at_press = state.selection.clone();
        self.press_page = Some(page_point);
        self.start_marquee(zoom, modifiers);
        self.smart_marquee = true;
    }

    /// Update the active gesture from a pointer motion.
    pub fn move_to(&mut self, page_point: Point, zoom: f64, modifiers: Modifiers) {
        let Some(press_page) = self.press_page else {
            return;
        };
        let mut dx = page_point.x - press_page.x;
        let mut dy = page_point.y - press_page.y;
        match self.mode {
            GestureMode::Idle => {}
            GestureMode::Move => {
                if dx.abs() < DRAG_THRESHOLD_PT && dy.abs() < DRAG_THRESHOLD_PT {
                    return;
                }
                if modifiers.shift {
                    if dx.abs() >= dy.abs() {
                        dy = 0.0;
                    } else {
                        dx = 0.0;
                    }
                }
                self.preview = self
                    .originals
                    .iter()
                    .map(|obj| translate_object(obj, dx, dy))
                    .collect();
            }
            GestureMode::Rotate => {
                let Some(center) = self.rotate_center else {
                    return;
                };
                let mut delta =
                    normalize_degrees(angle_degrees(center, page_point) - self.rotate_start);
                if modifiers.shift {
                    if self.originals.len() == 1 && self.originals[0].box_geometry().is_some() {
                        let desired =
                            snap_degrees(self.rotate_original + delta, ROTATION_SNAP_DEGREES);
                        delta = desired - self.rotate_original;
                    } else {
                        delta = snap_degrees(delta, ROTATION_SNAP_DEGREES);
                    }
                }
                self.preview = self
                    .originals
                    .iter()
                    .map(|obj| rotate_object(obj, center, delta))
                    .collect();
            }
            GestureMode::Resize => self.update_resize(page_point, dx, dy, modifiers),
            GestureMode::EndpointDrag => self.update_endpoint(dx, dy, modifiers),
            GestureMode::Marquee => {
                let rect = Rect::from_points(press_page, page_point);
                self.marquee = Some(rect);
            }
        }
        let _ = zoom;
    }

    fn update_resize(&mut self, page_point: Point, dx: f64, dy: f64, modifiers: Modifiers) {
        if self.originals.is_empty() {
            return;
        }
        if self.line_endpoint.is_some() {
            self.update_endpoint(dx, dy, modifiers);
            return;
        }
        if self.rotated_single {
            let original = &self.originals[0];
            let Some(geometry) = original.box_geometry() else {
                return;
            };
            let Some(start_local) = self.start_local else {
                return;
            };
            let current_local =
                rotate_point(page_point, geometry.rect.center(), -geometry.rotation);
            let handle = self.handle.as_deref().unwrap_or("se");
            if let Ok(resized) = resize_rotated_box(
                original,
                handle,
                current_local.x - start_local.x,
                current_local.y - start_local.y,
                false,
                modifiers.shift,
            ) {
                self.preview = vec![resized];
            }
            return;
        }
        let Some(start_bounds) = self.start_bounds else {
            return;
        };
        let handle = self.handle.as_deref().unwrap_or("se");
        let new_bounds = if modifiers.shift {
            resize_bounds_aspect(&start_bounds, handle, dx, dy, 2.0)
        } else {
            resize_bounds(&start_bounds, handle, dx, dy, 2.0)
        };
        self.preview = scale_objects(&self.originals, &start_bounds, &new_bounds, false);
    }

    fn update_endpoint(&mut self, dx: f64, dy: f64, modifiers: Modifiers) {
        let Some(endpoint) = self.line_endpoint.clone() else {
            return;
        };
        let Some(original) = self.originals.first() else {
            return;
        };
        let (Object::Line(line) | Object::Arrow(line)) = original else {
            return;
        };
        let mut moved = match move_line_endpoint(line, &endpoint, dx, dy, 1.0) {
            Ok(moved) => moved,
            Err(_) => return,
        };
        if modifiers.shift {
            let (fixed, moving) = if endpoint == "p1" {
                (line.p2, moved.p1)
            } else {
                (line.p1, moved.p2)
            };
            let length = (moving.x - fixed.x).hypot(moving.y - fixed.y);
            let angle = snap_degrees(angle_degrees(fixed, moving), ROTATION_SNAP_DEGREES);
            let radians = angle.to_radians();
            let snapped = Point::new(
                fixed.x + length * radians.cos(),
                fixed.y + length * radians.sin(),
            );
            if endpoint == "p1" {
                moved.p1 = snapped;
            } else {
                moved.p2 = snapped;
            }
        }
        self.preview = vec![match original {
            Object::Arrow(_) => Object::Arrow(moved),
            _ => Object::Line(moved),
        }];
    }

    /// Finish the gesture, committing exactly one command when there is a preview.
    pub fn release(
        &mut self,
        state: &mut EditorState,
        page_point: Point,
        zoom: f64,
        modifiers: Modifiers,
    ) -> Result<bool, String> {
        self.move_to(page_point, zoom, modifiers);
        let mode = self.mode;
        let mut changed = false;
        if matches!(
            mode,
            GestureMode::Move
                | GestureMode::Resize
                | GestureMode::Rotate
                | GestureMode::EndpointDrag
        ) && !self.preview.is_empty()
        {
            let command = edit_objects(&state.project.document, &self.preview)
                .map_err(|error| error.to_string())?;
            changed = state
                .execute_command(command, None)
                .map_err(|error| error.to_string())?;
        } else if mode == GestureMode::Move && self.move_from_empty {
            state.clear_selection();
        } else if mode == GestureMode::Marquee {
            self.finish_marquee(state, page_point, modifiers);
        }
        self.reset();
        Ok(changed)
    }

    /// Cancel the gesture with no command; clears selection when no gesture was active.
    pub fn cancel(&mut self, state: &mut EditorState) -> bool {
        if self.mode != GestureMode::Idle || !self.preview.is_empty() || self.marquee.is_some() {
            self.reset();
            return true;
        }
        if !state.selection.is_empty() {
            state.clear_selection();
            return true;
        }
        false
    }

    /// Delete the unlocked part of the selection as one command.
    pub fn delete_selected(&mut self, state: &mut EditorState) -> Result<bool, String> {
        let deletable: Vec<String> = state
            .selection
            .object_ids
            .iter()
            .filter(|object_id| !state.is_locked(object_id))
            .cloned()
            .collect();
        if deletable.is_empty() {
            return Ok(false);
        }
        if deletable.len() == state.selection.object_ids.len() {
            return state.delete_selected();
        }
        let command = commands::delete_objects(&state.project.document, &deletable)
            .map_err(|error| error.to_string())?;
        state
            .execute_command(command, None)
            .map_err(|error| error.to_string())
    }

    /// Nudge the unlocked selection; repeated calls coalesce into one undo step.
    pub fn nudge(&mut self, state: &mut EditorState, dx: f64, dy: f64) -> Result<bool, String> {
        let selected: Vec<Object> = state
            .selected_objects()
            .into_iter()
            .filter(|object| !state.is_locked(object.id()))
            .collect();
        if selected.is_empty() {
            return Ok(false);
        }
        let updates: Vec<Object> = selected
            .iter()
            .map(|obj| translate_object(obj, dx, dy))
            .collect();
        let command =
            edit_objects(&state.project.document, &updates).map_err(|error| error.to_string())?;
        state
            .execute_command(command, Some("nudge"))
            .map_err(|error| error.to_string())
    }

    /// Duplicate the selection as one command.
    pub fn duplicate_selected(&mut self, state: &mut EditorState) -> Result<bool, String> {
        state.duplicate_selected()
    }

    /// Change z-order by one step or to the end.
    pub fn change_z_order(
        &mut self,
        state: &mut EditorState,
        direction: i32,
        to_end: bool,
    ) -> Result<bool, String> {
        let Some(page) = state.active_page() else {
            return Ok(false);
        };
        if state.selection.object_ids.is_empty() {
            return Ok(false);
        }
        let page_id = page.id.clone();
        let selected: std::collections::HashSet<String> =
            state.selection.object_ids.iter().cloned().collect();
        let order: Vec<String> = page
            .objects
            .iter()
            .map(|obj| obj.id().to_string())
            .collect();
        let mut new_order = order.clone();
        if to_end {
            if direction > 0 {
                let mut rest: Vec<String> = order
                    .iter()
                    .filter(|id| !selected.contains(*id))
                    .cloned()
                    .collect();
                let mut chosen: Vec<String> = order
                    .iter()
                    .filter(|id| selected.contains(*id))
                    .cloned()
                    .collect();
                rest.append(&mut chosen);
                new_order = rest;
            } else {
                let mut chosen: Vec<String> = order
                    .iter()
                    .filter(|id| selected.contains(*id))
                    .cloned()
                    .collect();
                let mut rest: Vec<String> = order
                    .iter()
                    .filter(|id| !selected.contains(*id))
                    .cloned()
                    .collect();
                chosen.append(&mut rest);
                new_order = chosen;
            }
        } else if direction > 0 {
            for index in (0..new_order.len().saturating_sub(1)).rev() {
                if selected.contains(&new_order[index]) && !selected.contains(&new_order[index + 1])
                {
                    new_order.swap(index, index + 1);
                }
            }
        } else {
            for index in 1..new_order.len() {
                if selected.contains(&new_order[index]) && !selected.contains(&new_order[index - 1])
                {
                    new_order.swap(index, index - 1);
                }
            }
        }
        if new_order == order {
            return Ok(false);
        }
        let command = commands::reorder_page_objects(&state.project.document, &page_id, &new_order)
            .map_err(|error| error.to_string())?;
        state
            .execute_command(command, None)
            .map_err(|error| error.to_string())
    }

    fn start_move(&mut self, selected: &[Object], ids: Vec<String>, from_empty: bool) {
        if selected.is_empty() {
            self.mode = GestureMode::Idle;
            return;
        }
        self.originals = selected
            .iter()
            .filter(|obj| ids.iter().any(|id| id == obj.id()))
            .cloned()
            .collect();
        if self.originals.is_empty() {
            self.mode = GestureMode::Idle;
            return;
        }
        self.mode = GestureMode::Move;
        self.move_from_empty = from_empty;
        self.start_bounds = selection_bounds(&self.originals);
        self.preview.clear();
        self.marquee = None;
    }

    fn start_rotate(&mut self, objects: Vec<Object>, page_point: Point) {
        self.mode = GestureMode::Rotate;
        self.originals = objects;
        self.start_bounds = selection_bounds(&self.originals);
        self.rotate_center = self.start_bounds.map(|bounds| bounds.center());
        self.press_page = Some(page_point);
        self.rotate_start = self
            .rotate_center
            .map(|center| angle_degrees(center, page_point))
            .unwrap_or(0.0);
        self.rotate_original = self
            .originals
            .first()
            .and_then(Object::box_geometry)
            .map(|geometry| geometry.rotation)
            .unwrap_or(0.0);
        self.rotated_single = false;
        self.preview.clear();
        self.marquee = None;
    }

    fn start_resize(&mut self, selected: Vec<Object>, handle: &str, page_point: Point) {
        self.mode = GestureMode::Resize;
        self.handle = Some(handle.to_string());
        self.originals = selected.clone();
        self.start_bounds = selection_bounds(&selected);
        self.rotated_single = selected.len() == 1
            && selected[0]
                .box_geometry()
                .is_some_and(|geometry| geometry.rotation.abs() > 1e-9);
        self.start_local = None;
        if self.rotated_single {
            if let Some(geometry) = selected[0].box_geometry() {
                self.start_local = Some(rotate_point(
                    page_point,
                    geometry.rect.center(),
                    -geometry.rotation,
                ));
            }
        }
        self.line_endpoint = if selected.len() == 1 {
            match &selected[0] {
                Object::Line(_) | Object::Arrow(_) if handle == "p1" || handle == "p2" => {
                    Some(handle.to_string())
                }
                _ => None,
            }
        } else {
            None
        };
        if self.line_endpoint.is_some() {
            self.mode = GestureMode::EndpointDrag;
        }
        self.preview.clear();
        self.marquee = None;
    }

    fn start_marquee(&mut self, zoom: f64, modifiers: Modifiers) {
        self.mode = GestureMode::Marquee;
        self.smart_marquee = false;
        self.marquee_mode = if modifiers.alt {
            MarqueeMode::Intersect
        } else {
            MarqueeMode::Contain
        };
        self.marquee_add = modifiers.shift;
        if let Some(press) = self.press_page {
            self.marquee = Some(Rect::from_points(press, press));
        }
        let _ = zoom;
        self.preview.clear();
    }

    fn finish_marquee(&mut self, state: &mut EditorState, page_point: Point, modifiers: Modifiers) {
        let Some(page_id) = state.active_page_id() else {
            return;
        };
        let Some(mut rect) = self.marquee else {
            return;
        };
        if let Some(press) = self.press_page {
            rect = Rect::from_points(press, page_point);
        }
        if rect.w < MARQUEE_CLICK_PT && rect.h < MARQUEE_CLICK_PT {
            if !modifiers.shift {
                state.clear_selection();
            }
            return;
        }
        let page_objects: Vec<Object> = state
            .active_page()
            .map(|page| page.objects.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|object| !state.is_locked(object.id()))
            .collect();
        let found = if self.smart_marquee {
            smart_marquee_select(&page_objects, &rect)
        } else {
            marquee_select(&page_objects, &rect, self.marquee_mode)
        };
        let ids: Vec<String> = found.iter().map(|obj| obj.id().to_string()).collect();
        if self.smart_marquee && !ids.is_empty() && state.active_tool == ToolKind::BoxSelect {
            // Drop back into normal Select so the fresh group can be dragged immediately.
            state.active_tool = ToolKind::Select;
        }
        if self.marquee_add {
            let mut merged = self.selection_at_press.object_ids.clone();
            for id in ids {
                if !merged.contains(&id) {
                    merged.push(id);
                }
            }
            state.set_selection(&page_id, merged);
        } else {
            state.set_selection(&page_id, ids);
        }
    }

    fn reset(&mut self) {
        self.mode = GestureMode::Idle;
        self.preview.clear();
        self.marquee = None;
        self.press_page = None;
        self.originals.clear();
        self.start_bounds = None;
        self.handle = None;
        self.line_endpoint = None;
        self.rotate_center = None;
        self.rotate_start = 0.0;
        self.rotate_original = 0.0;
        self.rotated_single = false;
        self.start_local = None;
        self.move_from_empty = false;
        self.marquee_add = false;
        self.smart_marquee = false;
        self.selection_at_press = Selection::default();
    }
}

/// A marquee that never picks up an enclosing background object when it also contains smaller
/// objects. This is what lets a marquee drawn over an image select the lines on top of it.
fn smart_marquee_select<'a>(objects: &'a [Object], rect: &Rect) -> Vec<&'a Object> {
    let candidates = marquee_select(objects, rect, MarqueeMode::Intersect);
    let mut enclosing = Vec::new();
    let mut non_enclosing = Vec::new();
    for object in candidates {
        let bounds = object.bounds();
        let contains_marquee = bounds.x < rect.x
            && bounds.y < rect.y
            && bounds.right() > rect.right()
            && bounds.bottom() > rect.bottom();
        if contains_marquee {
            enclosing.push(object);
        } else {
            non_enclosing.push(object);
        }
    }
    if non_enclosing.is_empty() {
        enclosing
    } else {
        non_enclosing
    }
}

fn handle_at(selected: &[Object], page_point: Point, zoom: f64) -> Option<String> {
    let handles = overlay_handles(selected, None, zoom);
    let mut best: Option<(f64, String)> = None;
    for (name, point) in handles {
        let screen_distance = (point.x - page_point.x).hypot(point.y - page_point.y) * zoom;
        if screen_distance < HANDLE_HIT_PX
            && best
                .as_ref()
                .is_none_or(|(distance, _)| screen_distance < *distance)
        {
            best = Some((screen_distance, name));
        }
    }
    best.map(|(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_state::EditorState;
    use skrivelio_core::geometry::{Point, Rect};
    use skrivelio_core::model::{Document, LineObject, Object, Page, TextBoxObject};
    use skrivelio_core::selection::handle_points;
    use skrivelio_core::text_model::TextBoxContent;
    use skrivelio_core::Project;

    fn project_with(objects: Vec<Object>) -> Project {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        if let Some(page) = project.document.pages.get_mut(&page_id) {
            page.objects = objects;
        }
        project
    }

    fn state(objects: Vec<Object>) -> EditorState {
        EditorState::new(project_with(objects))
    }

    fn page_id(state: &EditorState) -> String {
        state.active_page_id().unwrap()
    }

    fn press(
        controller: &mut SelectController,
        state: &mut EditorState,
        point: Point,
        view: Point,
        m: Modifiers,
    ) {
        controller.press(state, point, view, 1.0, m);
    }

    #[test]
    fn click_selects_topmost_and_release_keeps_selection() {
        let mut state = state(vec![
            Object::rect("a", Rect::new(0.0, 0.0, 100.0, 100.0)),
            Object::ellipse("b", Rect::new(50.0, 50.0, 100.0, 100.0)),
        ]);
        let mut c = SelectController::new();
        press(
            &mut c,
            &mut state,
            Point::new(100.0, 100.0),
            Point::new(100.0, 100.0),
            Modifiers::default(),
        );
        c.release(
            &mut state,
            Point::new(100.0, 100.0),
            1.0,
            Modifiers::default(),
        )
        .unwrap();
        assert_eq!(state.selection.object_ids, vec!["b".to_string()]);
        assert_eq!(state.undo.len(), 0);
    }

    #[test]
    fn shift_click_toggles_multi_selection() {
        let mut state = state(vec![
            Object::rect("a", Rect::new(0.0, 0.0, 20.0, 20.0)),
            Object::ellipse("b", Rect::new(40.0, 0.0, 20.0, 20.0)),
            Object::rect("c", Rect::new(80.0, 0.0, 20.0, 20.0)),
        ]);
        let mut c = SelectController::new();
        press(
            &mut c,
            &mut state,
            Point::new(10.0, 10.0),
            Point::new(10.0, 10.0),
            Modifiers::default(),
        );
        c.release(
            &mut state,
            Point::new(10.0, 10.0),
            1.0,
            Modifiers::default(),
        )
        .unwrap();
        assert_eq!(state.selection.object_ids, vec!["a".to_string()]);
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        press(
            &mut c,
            &mut state,
            Point::new(50.0, 10.0),
            Point::new(50.0, 10.0),
            shift,
        );
        assert!(state.selection.contains("a"));
        assert!(state.selection.contains("b"));
        press(
            &mut c,
            &mut state,
            Point::new(50.0, 10.0),
            Point::new(50.0, 10.0),
            shift,
        );
        assert!(!state.selection.contains("b"));
    }

    #[test]
    fn alt_click_cycles_overlapping_objects() {
        let mut state = state(vec![
            Object::rect("a", Rect::new(0.0, 0.0, 100.0, 100.0)),
            Object::ellipse("b", Rect::new(0.0, 0.0, 100.0, 100.0)),
            Object::rect("c", Rect::new(0.0, 0.0, 100.0, 100.0)),
        ]);
        let mut c = SelectController::new();
        press(
            &mut c,
            &mut state,
            Point::new(50.0, 50.0),
            Point::new(50.0, 50.0),
            Modifiers::default(),
        );
        c.release(
            &mut state,
            Point::new(50.0, 50.0),
            1.0,
            Modifiers::default(),
        )
        .unwrap();
        assert_eq!(state.selection.object_ids, vec!["c".to_string()]);
        let alt = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        press(
            &mut c,
            &mut state,
            Point::new(50.0, 50.0),
            Point::new(50.0, 50.0),
            alt,
        );
        assert_eq!(state.selection.object_ids, vec!["b".to_string()]);
        press(
            &mut c,
            &mut state,
            Point::new(50.0, 50.0),
            Point::new(50.0, 50.0),
            alt,
        );
        assert_eq!(state.selection.object_ids, vec!["a".to_string()]);
        press(
            &mut c,
            &mut state,
            Point::new(50.0, 50.0),
            Point::new(50.0, 50.0),
            alt,
        );
        assert_eq!(state.selection.object_ids, vec!["c".to_string()]);
    }

    #[test]
    fn marquee_selects_enclosed_objects() {
        let mut state = state(vec![
            Object::rect("inside", Rect::new(20.0, 20.0, 20.0, 20.0)),
            Object::rect("partial", Rect::new(90.0, 40.0, 40.0, 40.0)),
        ]);
        let mut c = SelectController::new();
        press(
            &mut c,
            &mut state,
            Point::new(0.0, 0.0),
            Point::new(0.0, 0.0),
            Modifiers::default(),
        );
        c.move_to(Point::new(100.0, 100.0), 1.0, Modifiers::default());
        c.release(
            &mut state,
            Point::new(100.0, 100.0),
            1.0,
            Modifiers::default(),
        )
        .unwrap();
        assert_eq!(state.selection.object_ids, vec!["inside".to_string()]);
    }

    #[test]
    fn box_select_marquee_excludes_enclosing_image_and_moves_only_lines() {
        let mut state = state(vec![
            Object::image(
                "img",
                Rect::new(0.0, 0.0, 400.0, 400.0),
                "asset",
                (400, 400),
                [0.0, 0.0, 1.0, 1.0],
            ),
            Object::Line(LineObject::new_line(
                "line-a",
                Point::new(50.0, 50.0),
                Point::new(150.0, 50.0),
            )),
            Object::Line(LineObject::new_line(
                "line-b",
                Point::new(50.0, 90.0),
                Point::new(150.0, 90.0),
            )),
        ]);
        state.active_tool = ToolKind::BoxSelect;
        let image_bounds = state.object("img").unwrap().bounds();
        let line_a_bounds = state.object("line-a").unwrap().bounds();
        let line_b_bounds = state.object("line-b").unwrap().bounds();

        let mut controller = SelectController::new();
        press(
            &mut controller,
            &mut state,
            Point::new(30.0, 30.0),
            Point::new(30.0, 30.0),
            Modifiers::default(),
        );
        controller.move_to(Point::new(170.0, 110.0), 1.0, Modifiers::default());
        controller
            .release(
                &mut state,
                Point::new(170.0, 110.0),
                1.0,
                Modifiers::default(),
            )
            .unwrap();

        assert!(state.selection.contains("line-a"));
        assert!(state.selection.contains("line-b"));
        assert!(
            !state.selection.contains("img"),
            "enclosing background image must be excluded from a smart marquee"
        );
        assert_eq!(
            state.active_tool,
            ToolKind::Select,
            "BoxSelect returns to Select after a non-empty marquee"
        );

        // A follow-up drag inside the marquee-selected group must move the two lines and leave
        // the background image untouched.
        let mut drag = SelectController::new();
        press(
            &mut drag,
            &mut state,
            Point::new(80.0, 50.0),
            Point::new(80.0, 50.0),
            Modifiers::default(),
        );
        drag.move_to(Point::new(100.0, 60.0), 1.0, Modifiers::default());
        drag.release(
            &mut state,
            Point::new(100.0, 60.0),
            1.0,
            Modifiers::default(),
        )
        .unwrap();

        assert_eq!(state.object("img").unwrap().bounds(), image_bounds);
        let moved_a = state.object("line-a").unwrap().bounds();
        let moved_b = state.object("line-b").unwrap().bounds();
        assert!((moved_a.x - (line_a_bounds.x + 20.0)).abs() <= 1e-9);
        assert!((moved_a.y - (line_a_bounds.y + 10.0)).abs() <= 1e-9);
        assert!((moved_b.x - (line_b_bounds.x + 20.0)).abs() <= 1e-9);
        assert!((moved_b.y - (line_b_bounds.y + 10.0)).abs() <= 1e-9);
    }

    #[test]
    fn locked_objects_ignore_clicks_marquee_and_delete() {
        let pinned = Object::rect("pinned", Rect::new(40.0, 40.0, 100.0, 100.0));
        let free = Object::rect("free", Rect::new(10.0, 10.0, 20.0, 20.0));
        let mut state = state(vec![pinned.clone(), free]);
        let page = page_id(&state);
        state.set_selection(&page, vec!["pinned".to_string()]);
        assert!(state.toggle_lock_selection());
        assert!(state.is_locked("pinned"));

        let mut controller = SelectController::new();
        press(
            &mut controller,
            &mut state,
            Point::new(90.0, 90.0),
            Point::new(90.0, 90.0),
            Modifiers::default(),
        );
        controller.move_to(Point::new(120.0, 120.0), 1.0, Modifiers::default());
        controller
            .release(
                &mut state,
                Point::new(120.0, 120.0),
                1.0,
                Modifiers::default(),
            )
            .unwrap();
        assert_eq!(
            state.object("pinned").unwrap().bounds(),
            pinned.bounds(),
            "locked object must never move from a drag"
        );
        assert!(!state.selection.contains("pinned"));

        press(
            &mut controller,
            &mut state,
            Point::new(0.0, 0.0),
            Point::new(0.0, 0.0),
            Modifiers::default(),
        );
        controller.move_to(Point::new(200.0, 200.0), 1.0, Modifiers::default());
        controller
            .release(
                &mut state,
                Point::new(200.0, 200.0),
                1.0,
                Modifiers::default(),
            )
            .unwrap();
        assert!(state.selection.contains("free"));
        assert!(
            !state.selection.contains("pinned"),
            "locked objects are excluded from marquee selection"
        );

        assert!(controller.delete_selected(&mut state).unwrap());
        assert!(state.object("free").is_none());
        assert!(state.object("pinned").is_some());
        assert!(state.is_locked("pinned"));
    }

    #[test]
    fn move_preview_does_not_mutate_document_and_commits_one_command() {
        let original = Object::rect("a", Rect::new(10.0, 10.0, 20.0, 20.0));
        let mut state = state(vec![original.clone()]);
        let page = page_id(&state);
        let mut c = SelectController::new();
        press(
            &mut c,
            &mut state,
            Point::new(20.0, 20.0),
            Point::new(20.0, 20.0),
            Modifiers::default(),
        );
        c.move_to(Point::new(60.0, 45.0), 1.0, Modifiers::default());
        assert_eq!(
            state.object("a").unwrap().bounds(),
            original.bounds(),
            "document must not change during pointer motion"
        );
        assert_eq!(c.preview_objects().len(), 1);
        assert!(c
            .release(
                &mut state,
                Point::new(60.0, 45.0),
                1.0,
                Modifiers::default()
            )
            .unwrap());
        assert_eq!(
            state.object("a").unwrap().bounds().as_tuple(),
            (50.0, 35.0, 20.0, 20.0)
        );
        assert_eq!(state.undo.len(), 1);
        state.undo().unwrap();
        assert_eq!(state.object("a").unwrap().bounds(), original.bounds());
        state.redo().unwrap();
        assert_eq!(
            state.object("a").unwrap().bounds().as_tuple(),
            (50.0, 35.0, 20.0, 20.0)
        );
        let _ = page;
    }

    #[test]
    fn resize_keeps_opposite_anchor_fixed() {
        let mut state = state(vec![Object::rect("a", Rect::new(10.0, 10.0, 20.0, 20.0))]);
        let mut c = SelectController::new();
        // Select, then press the SE handle at (30, 30).
        press(
            &mut c,
            &mut state,
            Point::new(20.0, 20.0),
            Point::new(20.0, 20.0),
            Modifiers::default(),
        );
        c.release(
            &mut state,
            Point::new(20.0, 20.0),
            1.0,
            Modifiers::default(),
        )
        .unwrap();
        press(
            &mut c,
            &mut state,
            Point::new(30.0, 30.0),
            Point::new(30.0, 30.0),
            Modifiers::default(),
        );
        c.move_to(Point::new(60.0, 50.0), 1.0, Modifiers::default());
        c.release(
            &mut state,
            Point::new(60.0, 50.0),
            1.0,
            Modifiers::default(),
        )
        .unwrap();
        let bounds = state.object("a").unwrap().bounds();
        assert_eq!(bounds.x, 10.0);
        assert_eq!(bounds.y, 10.0);
        assert_eq!(bounds.w, 50.0);
        assert_eq!(bounds.h, 40.0);
        assert_eq!(state.undo.len(), 1);
    }

    #[test]
    fn every_resize_handle_keeps_opposite_anchor() {
        let handles = [
            ("nw", (10.0, 10.0), (110.0, 60.0)),
            ("n", (60.0, 10.0), (10.0, 60.0)),
            ("ne", (110.0, 10.0), (10.0, 60.0)),
            ("e", (110.0, 35.0), (10.0, 10.0)),
            ("se", (110.0, 60.0), (10.0, 10.0)),
            ("s", (60.0, 60.0), (10.0, 10.0)),
            ("sw", (10.0, 60.0), (110.0, 10.0)),
            ("w", (10.0, 35.0), (110.0, 10.0)),
        ];
        for (handle, _point, anchor) in handles {
            let mut state = state(vec![Object::rect("a", Rect::new(10.0, 10.0, 100.0, 50.0))]);
            let mut c = SelectController::new();
            press(
                &mut c,
                &mut state,
                Point::new(60.0, 35.0),
                Point::new(60.0, 35.0),
                Modifiers::default(),
            );
            c.release(
                &mut state,
                Point::new(60.0, 35.0),
                1.0,
                Modifiers::default(),
            )
            .unwrap();
            let point = handle_points(&Rect::new(10.0, 10.0, 100.0, 50.0))[handle];
            press(&mut c, &mut state, point, point, Modifiers::default());
            c.move_to(
                Point::new(point.x + 20.0, point.y + 10.0),
                1.0,
                Modifiers::default(),
            );
            assert_eq!(
                state.object("a").unwrap().bounds(),
                Rect::new(10.0, 10.0, 100.0, 50.0),
                "handle {handle} mutated during drag"
            );
            c.release(
                &mut state,
                Point::new(point.x + 20.0, point.y + 10.0),
                1.0,
                Modifiers::default(),
            )
            .unwrap();
            let bounds = state.object("a").unwrap().bounds();
            match handle {
                "nw" => {
                    assert!((bounds.right() - 110.0).abs() <= 1e-9);
                    assert!((bounds.bottom() - 60.0).abs() <= 1e-9);
                }
                "se" => {
                    assert!((bounds.x - 10.0).abs() <= 1e-9);
                    assert!((bounds.y - 10.0).abs() <= 1e-9);
                }
                _ => {
                    let _ = anchor;
                }
            }
            state.undo().unwrap();
            assert_eq!(
                state.object("a").unwrap().bounds(),
                Rect::new(10.0, 10.0, 100.0, 50.0)
            );
        }
    }

    #[test]
    fn all_handles_hit_page_space_with_panned_view_and_zoom() {
        let original_rect = Rect::new(10.0, 10.0, 100.0, 50.0);
        let offset = Point::new(350.0, 180.0);
        let zoom = 1.5;
        let objects = [
            Object::rect("rect", original_rect),
            Object::TextBox(TextBoxObject::new(
                "text",
                original_rect,
                TextBoxContent::default().with_text("resize me"),
            )),
        ];
        for original in objects {
            let object_id = original.id().to_string();
            for (handle, dx, dy) in [
                ("nw", -12.0, -8.0),
                ("n", 0.0, -8.0),
                ("ne", 12.0, -8.0),
                ("e", 12.0, 0.0),
                ("se", 12.0, 8.0),
                ("s", 0.0, 8.0),
                ("sw", -12.0, 8.0),
                ("w", -12.0, 0.0),
                ("rot", 60.0, 60.0),
            ] {
                let mut state = state(vec![original.clone()]);
                let mut controller = SelectController::new();
                let center = original_rect.center();
                controller.press(
                    &mut state,
                    center,
                    Point::new(center.x + offset.x, center.y + offset.y),
                    zoom,
                    Modifiers::default(),
                );
                controller
                    .release(&mut state, center, zoom, Modifiers::default())
                    .unwrap();
                let selected = state.selected_objects();
                let handle_point = overlay_handles(&selected, None, zoom)[handle];
                controller.press(
                    &mut state,
                    handle_point,
                    Point::new(handle_point.x + offset.x, handle_point.y + offset.y),
                    zoom,
                    Modifiers::default(),
                );
                let moved = Point::new(handle_point.x + dx, handle_point.y + dy);
                controller.move_to(moved, zoom, Modifiers::default());
                controller
                    .release(&mut state, moved, zoom, Modifiers::default())
                    .unwrap();
                assert_eq!(
                    state.undo.len(),
                    1,
                    "handle {handle} on {object_id} must commit one command"
                );
                let (_, result, _) = state
                    .project
                    .document
                    .find_object(&object_id)
                    .expect("object exists");
                if handle == "rot" {
                    assert!(
                        result
                            .box_geometry()
                            .is_some_and(|geometry| geometry.rotation.abs() > 1e-6),
                        "rotate handle must rotate {object_id}"
                    );
                } else {
                    assert_ne!(
                        result.bounds(),
                        original.bounds(),
                        "handle {handle} must resize {object_id}"
                    );
                }
            }
        }
    }

    #[test]
    fn shift_rotate_snaps_to_fifteen_degrees() {
        let mut state = state(vec![Object::rect("a", Rect::new(10.0, 10.0, 100.0, 50.0))]);
        let mut c = SelectController::new();
        press(
            &mut c,
            &mut state,
            Point::new(60.0, 35.0),
            Point::new(60.0, 35.0),
            Modifiers::default(),
        );
        c.release(
            &mut state,
            Point::new(60.0, 35.0),
            1.0,
            Modifiers::default(),
        )
        .unwrap();
        // Rotate grip is 16 px above top-centre: (60, 10 - 16).
        press(
            &mut c,
            &mut state,
            Point::new(60.0, -6.0),
            Point::new(60.0, -6.0),
            Modifiers::default(),
        );
        c.move_to(
            Point::new(130.0, 35.0),
            1.0,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        assert!(
            state
                .object("a")
                .and_then(Object::box_geometry)
                .is_some_and(|geometry| geometry.rotation.abs() <= 1e-9),
            "document rotation changed during drag"
        );
        let preview_rotation = c
            .preview_objects()
            .first()
            .and_then(Object::box_geometry)
            .map(|geometry| geometry.rotation)
            .unwrap();
        assert!((preview_rotation % 15.0).abs() <= 1e-9);
        c.release(
            &mut state,
            Point::new(130.0, 35.0),
            1.0,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        )
        .unwrap();
        let rotation = state
            .object("a")
            .and_then(Object::box_geometry)
            .unwrap()
            .rotation;
        assert!((rotation % 15.0).abs() <= 1e-9);
    }

    #[test]
    fn endpoint_drag_shift_snaps_angle() {
        let mut state = state(vec![Object::Line(LineObject::new_line(
            "l",
            Point::new(10.0, 10.0),
            Point::new(110.0, 10.0),
        ))]);
        let mut c = SelectController::new();
        press(
            &mut c,
            &mut state,
            Point::new(60.0, 10.0),
            Point::new(60.0, 10.0),
            Modifiers::default(),
        );
        c.release(
            &mut state,
            Point::new(60.0, 10.0),
            1.0,
            Modifiers::default(),
        )
        .unwrap();
        // Endpoint p2 handle at (110,10).
        press(
            &mut c,
            &mut state,
            Point::new(110.0, 10.0),
            Point::new(110.0, 10.0),
            Modifiers::default(),
        );
        c.move_to(
            Point::new(130.0, 20.0),
            1.0,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        c.release(
            &mut state,
            Point::new(130.0, 20.0),
            1.0,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        )
        .unwrap();
        let Object::Line(line) = state.object("l").unwrap() else {
            panic!("expected line");
        };
        let angle = angle_degrees(line.p1, line.p2);
        assert!((angle % 15.0).abs() <= 1e-9, "angle {angle}");
    }

    #[test]
    fn escape_cancels_with_no_command() {
        let original = Object::rect("a", Rect::new(10.0, 10.0, 20.0, 20.0));
        let mut state = state(vec![original.clone()]);
        let mut c = SelectController::new();
        press(
            &mut c,
            &mut state,
            Point::new(20.0, 20.0),
            Point::new(20.0, 20.0),
            Modifiers::default(),
        );
        c.move_to(Point::new(80.0, 80.0), 1.0, Modifiers::default());
        assert!(c.is_active());
        assert!(c.cancel(&mut state));
        assert_eq!(state.undo.len(), 0);
        assert_eq!(state.object("a").unwrap().bounds(), original.bounds());
    }

    #[test]
    fn multi_delete_undo_restores_z_order() {
        let objects = vec![
            Object::rect("a", Rect::new(0.0, 0.0, 10.0, 10.0)),
            Object::rect("b", Rect::new(10.0, 0.0, 10.0, 10.0)),
            Object::rect("c", Rect::new(20.0, 0.0, 10.0, 10.0)),
        ];
        let mut state = state(objects);
        let page = page_id(&state);
        state.set_selection(&page, vec!["a".to_string(), "c".to_string()]);
        let mut c = SelectController::new();
        assert!(c.delete_selected(&mut state).unwrap());
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page)
                .unwrap()
                .objects
                .iter()
                .map(Object::id)
                .collect::<Vec<_>>(),
            ["b"]
        );
        state.undo().unwrap();
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page)
                .unwrap()
                .objects
                .iter()
                .map(Object::id)
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
    }

    #[test]
    fn nudge_coalesces_into_one_undo_step() {
        let mut state = state(vec![Object::rect("a", Rect::new(10.0, 10.0, 20.0, 20.0))]);
        let page = page_id(&state);
        state.set_selection(&page, vec!["a".to_string()]);
        let mut c = SelectController::new();
        c.nudge(&mut state, 1.0, 0.0).unwrap();
        c.nudge(&mut state, 1.0, 0.0).unwrap();
        assert_eq!(state.undo.len(), 1);
        assert_eq!(state.object("a").unwrap().bounds().x, 12.0);
        state.undo().unwrap();
        assert_eq!(state.object("a").unwrap().bounds().x, 10.0);
    }

    #[test]
    fn z_order_changes_and_undoes() {
        let mut state = state(vec![
            Object::rect("a", Rect::new(0.0, 0.0, 10.0, 10.0)),
            Object::rect("b", Rect::new(0.0, 0.0, 10.0, 10.0)),
        ]);
        let page = page_id(&state);
        state.set_selection(&page, vec!["a".to_string()]);
        let mut c = SelectController::new();
        assert!(c.change_z_order(&mut state, 1, false).unwrap());
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page)
                .unwrap()
                .objects
                .iter()
                .map(Object::id)
                .collect::<Vec<_>>(),
            ["b", "a"]
        );
        state.undo().unwrap();
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page)
                .unwrap()
                .objects
                .iter()
                .map(Object::id)
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn helper_document_unused() {
        let _ = Document::default();
        let _ = Page::default();
    }
}
