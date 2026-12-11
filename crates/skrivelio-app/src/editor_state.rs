//! Document, undo stack, selection, style and clipboard state for the interactive editor.
//!
//! This module is deliberately GTK-free so selection/draw controllers and clipboard semantics can
//! be unit-tested headlessly. Every document mutation goes through
//! [`skrivelio_core::commands::Command`].

use skrivelio_core::commands::{self, Command, CommandError, UndoStack};
use skrivelio_core::object_clipboard;
use skrivelio_core::transform;
use skrivelio_core::{Object, Page, Project};
use std::collections::{HashMap, HashSet};

/// Active pointer tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    /// Select, move, resize, rotate and marquee-select.
    Select,
    /// Always start a smart marquee selection, even on top of images.
    BoxSelect,
    /// Freehand pen.
    Pen,
    /// Straight line.
    Line,
    /// Arrow (line with an end head).
    Arrow,
    /// Rectangle.
    Rect,
    /// Ellipse.
    Ellipse,
    /// Canvas-native text editing.
    Text,
    /// Insert inline math into a new auto-sizing text box.
    Math,
    /// Equation table creation/editing (explicit `.techdoc` compatibility).
    Equation,
}

impl ToolKind {
    /// Toolbar label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            ToolKind::Select => "Select (V)",
            ToolKind::BoxSelect => "Box Select (B)",
            ToolKind::Pen => "Pen (P)",
            ToolKind::Line => "Line (L)",
            ToolKind::Arrow => "Arrow (A)",
            ToolKind::Rect => "Rect (R)",
            ToolKind::Ellipse => "Ellipse (E)",
            ToolKind::Text => "Text (T)",
            ToolKind::Math => "∑ Math (M)",
            ToolKind::Equation => "Eq Table (Q)",
        }
    }

    /// Compact header-bar label.
    #[must_use]
    pub fn short_label(self) -> &'static str {
        match self {
            ToolKind::Select => "V",
            ToolKind::BoxSelect => "B",
            ToolKind::Text => "T",
            ToolKind::Math => "∑",
            ToolKind::Pen => "P",
            ToolKind::Line => "L",
            ToolKind::Arrow => "A",
            ToolKind::Rect => "R",
            ToolKind::Ellipse => "E",
            ToolKind::Equation => "Eq",
        }
    }

    /// True for drawing tools (everything except the select-like tools).
    #[must_use]
    pub fn is_draw(self) -> bool {
        matches!(
            self,
            ToolKind::Pen | ToolKind::Line | ToolKind::Arrow | ToolKind::Rect | ToolKind::Ellipse
        )
    }

    /// All tools in toolbar order.
    #[must_use]
    pub fn all() -> [ToolKind; 10] {
        [
            ToolKind::Select,
            ToolKind::BoxSelect,
            ToolKind::Text,
            ToolKind::Math,
            ToolKind::Equation,
            ToolKind::Pen,
            ToolKind::Line,
            ToolKind::Arrow,
            ToolKind::Rect,
            ToolKind::Ellipse,
        ]
    }
}

/// One style property change applied to the current selection.
#[derive(Clone, Debug, PartialEq)]
pub enum StyleChange {
    /// Stroke colour.
    Stroke(String),
    /// Fill colour, or `None` for no fill.
    Fill(Option<String>),
    /// Stroke width in points.
    Width(f64),
    /// Dash style.
    Dash(String),
}

/// Style used for newly drawn objects.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawStyle {
    /// Stroke colour (`#rrggbb`).
    pub stroke: String,
    /// Fill colour, or `None` for no fill.
    pub fill: Option<String>,
    /// Stroke width in points.
    pub width_pt: f64,
    /// Dash style (`solid`, `dash`, `dot`).
    pub dash: String,
}

impl Default for DrawStyle {
    fn default() -> Self {
        Self {
            stroke: "#000000".to_string(),
            fill: None,
            width_pt: 1.5,
            dash: "solid".to_string(),
        }
    }
}

/// Per-page selection.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    /// Page containing the selection.
    pub page_id: Option<String>,
    /// Selected object ids in selection order.
    pub object_ids: Vec<String>,
}

impl Selection {
    /// True when nothing is selected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.object_ids.is_empty()
    }

    /// Whether one id is selected.
    #[must_use]
    pub fn contains(&self, object_id: &str) -> bool {
        self.object_ids.iter().any(|id| id == object_id)
    }
}

/// Editor document plus history, selection, style and clipboard state.
pub struct EditorState {
    /// Current project (document + assets).
    pub project: Project,
    /// Undo/redo history.
    pub undo: UndoStack,
    /// Current selection.
    pub selection: Selection,
    /// Active tool.
    pub active_tool: ToolKind,
    /// Style for new objects.
    pub draw_style: DrawStyle,
    /// True when the document has unsaved changes.
    pub dirty: bool,
    /// Objects pinned against selection, movement and deletion (ephemeral session state).
    locked_ids: HashSet<String>,
    page_revisions: HashMap<String, u64>,
    last_changed_pages: Vec<String>,
    clipboard: Option<Vec<u8>>,
    clipboard_owned: bool,
}

impl EditorState {
    /// Create editor state for a project.
    #[must_use]
    pub fn new(project: Project) -> Self {
        let page_revisions = project
            .document
            .page_order
            .iter()
            .map(|page_id| (page_id.clone(), 1))
            .collect();
        Self {
            project,
            undo: UndoStack::default(),
            selection: Selection::default(),
            active_tool: ToolKind::Select,
            draw_style: DrawStyle::default(),
            dirty: false,
            locked_ids: HashSet::new(),
            page_revisions,
            last_changed_pages: Vec::new(),
            clipboard: None,
            clipboard_owned: false,
        }
    }

    /// Revision used by the page cache for one page.
    #[must_use]
    pub fn page_revision(&self, page_id: &str) -> u64 {
        self.page_revisions.get(page_id).copied().unwrap_or(0)
    }

    /// Pages changed by the most recent command/undo/redo.
    #[must_use]
    pub fn last_changed_pages(&self) -> &[String] {
        &self.last_changed_pages
    }

    /// Active page id: the selection's page, or the first page.
    #[must_use]
    pub fn active_page_id(&self) -> Option<String> {
        if let Some(page_id) = &self.selection.page_id {
            if self.project.document.pages.contains_key(page_id) {
                return Some(page_id.clone());
            }
        }
        self.project.document.page_order.first().cloned()
    }

    /// Active page.
    #[must_use]
    pub fn active_page(&self) -> Option<&Page> {
        self.active_page_id()
            .and_then(|page_id| self.project.document.pages.get(&page_id))
    }

    /// Select the active page, clearing the object selection when the page changes.
    pub fn set_active_page(&mut self, page_id: &str) {
        if self.selection.page_id.as_deref() != Some(page_id) {
            self.selection = Selection {
                page_id: Some(page_id.to_string()),
                object_ids: Vec::new(),
            };
        }
    }

    /// Switch back to Select after a text-edit session commits or cancels.
    pub fn finish_text_editing(&mut self) {
        self.active_tool = ToolKind::Select;
    }

    /// Whether an object is pinned against accidental movement/selection.
    #[must_use]
    pub fn is_locked(&self, object_id: &str) -> bool {
        self.locked_ids.contains(object_id)
    }

    /// Number of locked objects.
    #[must_use]
    pub fn locked_count(&self) -> usize {
        self.locked_ids.len()
    }

    /// Lock every selected object, or unlock the selection when all of it is already locked.
    ///
    /// Returns true when the lock set changed.
    pub fn toggle_lock_selection(&mut self) -> bool {
        if self.selection.object_ids.is_empty() {
            return false;
        }
        let lock = self
            .selection
            .object_ids
            .iter()
            .any(|object_id| !self.locked_ids.contains(object_id));
        for object_id in &self.selection.object_ids {
            if lock {
                self.locked_ids.insert(object_id.clone());
            } else {
                self.locked_ids.remove(object_id);
            }
        }
        true
    }

    /// Remove every lock in the current session.
    pub fn unlock_all(&mut self) -> bool {
        if self.locked_ids.is_empty() {
            return false;
        }
        self.locked_ids.clear();
        true
    }

    /// Move the current selection to the back of the active page's z-order.
    pub fn send_selection_to_back(&mut self) -> Result<bool, String> {
        self.reorder_selection(false)
    }

    /// Move the current selection to the front of the active page's z-order.
    pub fn bring_selection_to_front(&mut self) -> Result<bool, String> {
        self.reorder_selection(true)
    }

    fn reorder_selection(&mut self, to_front: bool) -> Result<bool, String> {
        let Some(page) = self.active_page() else {
            return Ok(false);
        };
        if self.selection.object_ids.is_empty() {
            return Ok(false);
        }
        let page_id = page.id.clone();
        let selected: HashSet<String> = self.selection.object_ids.iter().cloned().collect();
        let order: Vec<String> = page
            .objects
            .iter()
            .map(|object| object.id().to_string())
            .collect();
        let chosen: Vec<String> = order
            .iter()
            .filter(|object_id| selected.contains(*object_id))
            .cloned()
            .collect();
        let rest: Vec<String> = order
            .iter()
            .filter(|object_id| !selected.contains(*object_id))
            .cloned()
            .collect();
        let new_order = if to_front {
            let mut new_order = rest;
            new_order.extend(chosen);
            new_order
        } else {
            let mut new_order = chosen;
            new_order.extend(rest);
            new_order
        };
        if new_order == order {
            return Ok(false);
        }
        let command = commands::reorder_page_objects(&self.project.document, &page_id, &new_order)
            .map_err(|error| error.to_string())?;
        self.execute_command(command, None)
            .map_err(|error| error.to_string())
    }

    /// Replace the selection.
    pub fn set_selection(&mut self, page_id: &str, object_ids: Vec<String>) {
        self.selection = Selection {
            page_id: Some(page_id.to_string()),
            object_ids,
        };
    }

    /// Clear the object selection but keep the current page.
    pub fn clear_selection(&mut self) {
        if let Some(page_id) = self.active_page_id() {
            self.selection = Selection {
                page_id: Some(page_id),
                object_ids: Vec::new(),
            };
        } else {
            self.selection = Selection::default();
        }
    }

    /// Clone selected objects on the active page.
    #[must_use]
    pub fn selected_objects(&self) -> Vec<Object> {
        let Some(page) = self.active_page() else {
            return Vec::new();
        };
        page.objects
            .iter()
            .filter(|obj| self.selection.contains(obj.id()))
            .cloned()
            .collect()
    }

    /// One object by id on the active page.
    #[cfg(test)]
    #[must_use]
    pub fn object(&self, object_id: &str) -> Option<&Object> {
        self.active_page()?
            .objects
            .iter()
            .find(|obj| obj.id() == object_id)
    }

    /// Apply a command through the undo stack, bump revisions and mark the document dirty.
    pub fn execute_command(
        &mut self,
        command: Command,
        coalesce_key: Option<&str>,
    ) -> Result<bool, CommandError> {
        let affected = affected_pages(&command);
        let changed =
            self.undo
                .do_command(command, &mut self.project.document, coalesce_key, None)?;
        if changed {
            self.bump_pages(&affected);
            self.last_changed_pages = affected;
            self.dirty = true;
            self.prune_selection();
        } else {
            self.last_changed_pages.clear();
        }
        Ok(changed)
    }

    /// Undo the last command.
    pub fn undo(&mut self) -> Result<bool, CommandError> {
        let pages = self
            .undo
            .undo_commands()
            .last()
            .map(affected_pages)
            .unwrap_or_default();
        let changed = self.undo.undo(&mut self.project.document)?;
        if changed {
            self.after_history_change(pages);
        }
        Ok(changed)
    }

    /// Redo the last undone command.
    pub fn redo(&mut self) -> Result<bool, CommandError> {
        let pages = self
            .undo
            .redo_commands()
            .last()
            .map(affected_pages)
            .unwrap_or_default();
        let changed = self.undo.redo(&mut self.project.document)?;
        if changed {
            self.after_history_change(pages);
        }
        Ok(changed)
    }

    fn after_history_change(&mut self, pages: Vec<String>) {
        self.bump_pages(&pages);
        self.last_changed_pages = pages;
        self.dirty = true;
        self.prune_selection();
    }

    fn bump_pages(&mut self, pages: &[String]) {
        for page_id in pages {
            let revision = self.page_revisions.entry(page_id.clone()).or_insert(0);
            *revision = revision.wrapping_add(1);
        }
    }

    fn prune_selection(&mut self) {
        let Some(page_id) = self.active_page_id() else {
            self.selection = Selection::default();
            return;
        };
        let available: HashSet<String> = self
            .project
            .document
            .pages
            .get(&page_id)
            .map(|page| {
                page.objects
                    .iter()
                    .map(|obj| obj.id().to_string())
                    .collect()
            })
            .unwrap_or_default();
        self.selection.page_id = Some(page_id);
        self.selection
            .object_ids
            .retain(|object_id| available.contains(object_id));
    }

    // -- clipboard ---------------------------------------------------------------------

    /// Whether this editor has an internal clipboard payload (headless fallback).
    #[must_use]
    pub fn has_internal_clipboard(&self) -> bool {
        self.clipboard_owned && self.clipboard.is_some()
    }

    /// Copy the current selection, returning the encoded payload.
    pub fn copy_selected(&mut self) -> Result<Option<Vec<u8>>, String> {
        let objects = self.selected_objects();
        if objects.is_empty() {
            return Ok(None);
        }
        let payload = object_clipboard::encode_objects(&objects)
            .map_err(|error| format!("cannot copy objects: {error}"))?;
        self.clipboard = Some(payload.clone());
        self.clipboard_owned = true;
        Ok(Some(payload))
    }

    /// Cut the current selection, returning the encoded payload.
    pub fn cut_selected(&mut self) -> Result<Option<Vec<u8>>, String> {
        let payload = self.copy_selected()?;
        if payload.is_some() {
            self.delete_selected()?;
        }
        Ok(payload)
    }

    /// Paste canonical object-clipboard bytes into the active page.
    pub fn paste_payload(&mut self, payload: &[u8]) -> Result<bool, String> {
        let objects = object_clipboard::decode_objects(payload)
            .map_err(|error| format!("cannot paste objects: {error}"))?;
        self.paste_objects(objects)
    }

    /// Paste the internal clipboard payload.
    pub fn paste_internal(&mut self) -> Result<bool, String> {
        let Some(payload) = self.clipboard.clone() else {
            return Ok(false);
        };
        self.paste_payload(&payload)
    }

    fn paste_objects(&mut self, objects: Vec<Object>) -> Result<bool, String> {
        let Some(page_id) = self.active_page_id() else {
            return Ok(false);
        };
        let pasted: Vec<Object> = objects
            .iter()
            .map(|obj| {
                transform::translate_object(&transform::duplicate_object(obj, None), 12.0, 12.0)
            })
            .collect();
        let ids: Vec<String> = pasted.iter().map(|obj| obj.id().to_string()).collect();
        let command =
            commands::add_objects(&self.project.document, &page_id, &pasted, None, "Paste")
                .map_err(|error| error.to_string())?;
        let changed = self
            .execute_command(command, None)
            .map_err(|error| error.to_string())?;
        if changed {
            self.set_selection(&page_id, ids);
        }
        Ok(changed)
    }

    /// Delete every selected object in one command.
    pub fn delete_selected(&mut self) -> Result<bool, String> {
        if self.selection.object_ids.is_empty() {
            return Ok(false);
        }
        let deleted_ids = self.selection.object_ids.clone();
        let command = commands::delete_objects(&self.project.document, &self.selection.object_ids)
            .map_err(|error| error.to_string())?;
        let changed = self
            .execute_command(command, None)
            .map_err(|error| error.to_string())?;
        if changed {
            self.locked_ids
                .retain(|object_id| !deleted_ids.contains(object_id));
            self.clear_selection();
        }
        Ok(changed)
    }

    /// Duplicate the selection with a +12 pt offset and select the clones.
    pub fn duplicate_selected(&mut self) -> Result<bool, String> {
        if self.selection.object_ids.is_empty() {
            return Ok(false);
        }
        let (command, clones) =
            commands::duplicate_objects(&self.project.document, &self.selection.object_ids, 12.0)
                .map_err(|error| error.to_string())?;
        let ids: Vec<String> = clones.iter().map(|obj| obj.id().to_string()).collect();
        let changed = self
            .execute_command(command, None)
            .map_err(|error| error.to_string())?;
        if changed {
            if let Some(page_id) = self.active_page_id() {
                self.set_selection(&page_id, ids);
            }
        }
        Ok(changed)
    }

    /// Apply one style property to compatible selected objects as one command.
    pub fn apply_style_change(&mut self, change: StyleChange) -> Result<bool, String> {
        let selected = self.selected_objects();
        if selected.is_empty() {
            return Ok(false);
        }
        let mut updates = Vec::new();
        for mut obj in selected {
            let before = obj.clone();
            match (&mut obj, &change) {
                (Object::Rect(shape) | Object::Ellipse(shape), StyleChange::Stroke(color)) => {
                    shape.stroke_color = color.clone();
                }
                (Object::Rect(shape) | Object::Ellipse(shape), StyleChange::Fill(color)) => {
                    shape.fill = color.clone().unwrap_or_else(|| "none".to_string());
                }
                (Object::Rect(shape) | Object::Ellipse(shape), StyleChange::Width(width)) => {
                    shape.stroke_width_pt = *width;
                }
                (Object::Rect(shape) | Object::Ellipse(shape), StyleChange::Dash(dash)) => {
                    shape.dash = dash.clone();
                }
                (Object::Line(line) | Object::Arrow(line), StyleChange::Stroke(color)) => {
                    line.color = color.clone();
                }
                (Object::Line(line) | Object::Arrow(line), StyleChange::Width(width)) => {
                    line.width_pt = *width;
                }
                (Object::Line(line) | Object::Arrow(line), StyleChange::Dash(dash)) => {
                    line.dash = dash.clone();
                }
                (Object::Stroke(stroke), StyleChange::Stroke(color)) => {
                    stroke.color = color.clone();
                }
                (Object::Stroke(stroke), StyleChange::Width(width)) => {
                    stroke.width_pt = *width;
                }
                _ => {}
            }
            if obj != before {
                updates.push(obj);
            }
        }
        if updates.is_empty() {
            return Ok(false);
        }
        let command = commands::edit_objects(&self.project.document, &updates)
            .map_err(|error| error.to_string())?;
        self.execute_command(command, Some("style"))
            .map_err(|error| error.to_string())
    }
}

fn affected_pages(command: &Command) -> Vec<String> {
    let mut pages: Vec<String> = Vec::new();
    for change in &command.objects {
        if !pages.iter().any(|page| page == &change.page_id) {
            pages.push(change.page_id.clone());
        }
    }
    for change in &command.pages {
        if !pages.iter().any(|page| page == &change.page_id) {
            pages.push(change.page_id.clone());
        }
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::geometry::Rect;
    use skrivelio_core::model::{Object, Page};

    fn project() -> Project {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        let objects = vec![
            Object::rect("a", Rect::new(10.0, 10.0, 20.0, 20.0)),
            Object::rect("b", Rect::new(40.0, 10.0, 20.0, 20.0)),
            Object::ellipse("c", Rect::new(70.0, 10.0, 20.0, 20.0)),
        ];
        if let Some(page) = project.document.pages.get_mut(&page_id) {
            page.objects = objects;
        }
        project
    }

    fn page_id(state: &EditorState) -> String {
        state.active_page_id().unwrap()
    }

    #[test]
    fn command_bumps_only_affected_page_revision_and_dirty() {
        let mut state = EditorState::new(project());
        let page = page_id(&state);
        let before = state.page_revision(&page);
        let command = commands::edit_object(
            &state.project.document,
            "a",
            Object::rect("a", Rect::new(20.0, 20.0, 20.0, 20.0)),
        )
        .unwrap();
        assert!(state.execute_command(command, None).unwrap());
        assert_eq!(state.page_revision(&page), before + 1);
        assert_eq!(state.last_changed_pages(), &[page]);
        assert!(state.dirty);
    }

    #[test]
    fn undo_redo_and_selection_pruning() {
        let mut state = EditorState::new(project());
        let page = page_id(&state);
        state.set_selection(&page, vec!["a".to_string()]);
        state.delete_selected().unwrap();
        assert!(state.selected_objects().is_empty());
        assert!(state.undo().unwrap());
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
        assert!(state.redo().unwrap());
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page)
                .unwrap()
                .objects
                .len(),
            2
        );
    }

    #[test]
    fn copy_paste_round_trip_offsets_and_selects() {
        let mut state = EditorState::new(project());
        let page = page_id(&state);
        state.set_selection(&page, vec!["a".to_string()]);
        let payload = state.copy_selected().unwrap().unwrap();
        assert!(state.paste_payload(&payload).unwrap());
        assert_eq!(state.selection.object_ids.len(), 1);
        let pasted_id = state.selection.object_ids[0].clone();
        assert_ne!(pasted_id, "a");
        let pasted = state.object(&pasted_id).unwrap();
        assert_eq!(pasted.bounds().x, 22.0);
        assert_eq!(pasted.bounds().y, 22.0);

        assert!(state.undo().unwrap());
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page)
                .unwrap()
                .objects
                .len(),
            3
        );
    }

    #[test]
    fn cut_and_duplicate() {
        let mut state = EditorState::new(project());
        let page = page_id(&state);
        state.set_selection(&page, vec!["b".to_string()]);
        let payload = state.cut_selected().unwrap().unwrap();
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page)
                .unwrap()
                .objects
                .len(),
            2
        );
        assert!(state.paste_payload(&payload).unwrap());
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page)
                .unwrap()
                .objects
                .len(),
            3
        );

        state.set_selection(&page, vec!["c".to_string()]);
        assert!(state.duplicate_selected().unwrap());
        assert_eq!(state.selection.object_ids.len(), 1);
        assert_eq!(
            state
                .project
                .document
                .pages
                .get(&page)
                .unwrap()
                .objects
                .len(),
            4
        );
    }

    #[test]
    fn style_changes_apply_to_compatible_selection() {
        let mut state = EditorState::new(project());
        let page = page_id(&state);
        state.set_selection(&page, vec!["a".to_string(), "c".to_string()]);
        assert!(state
            .apply_style_change(StyleChange::Stroke("#ff0000".to_string()))
            .unwrap());
        assert!(state
            .apply_style_change(StyleChange::Fill(Some("#00ff00".to_string())))
            .unwrap());
        assert!(state.apply_style_change(StyleChange::Width(3.0)).unwrap());
        assert!(state
            .apply_style_change(StyleChange::Dash("dash".to_string()))
            .unwrap());
        match state.object("a").unwrap() {
            Object::Rect(shape) => {
                assert_eq!(shape.stroke_color, "#ff0000");
                assert_eq!(shape.fill, "#00ff00");
                assert_eq!(shape.stroke_width_pt, 3.0);
                assert_eq!(shape.dash, "dash");
            }
            _ => panic!("expected rect"),
        }
    }

    #[test]
    fn page_validation_after_delete_undo() {
        let mut state = EditorState::new(project());
        let page = page_id(&state);
        state.set_selection(&page, vec!["a".to_string(), "c".to_string()]);
        state.delete_selected().unwrap();
        state.undo().unwrap();
        let page_ref = state.project.document.pages.get(&page).unwrap();
        page_ref.validate().unwrap();
        assert!(state.project.validate().is_ok());
    }

    #[test]
    fn locking_pins_selection_and_delete_cleans_locks() {
        let mut state = EditorState::new(project());
        let page = page_id(&state);
        state.set_selection(&page, vec!["a".to_string(), "b".to_string()]);
        assert!(state.toggle_lock_selection());
        assert!(state.is_locked("a"));
        assert!(state.is_locked("b"));
        assert_eq!(state.locked_count(), 2);

        // Toggling an all-locked selection unlocks it.
        assert!(state.toggle_lock_selection());
        assert!(!state.is_locked("a"));
        assert_eq!(state.locked_count(), 0);

        state.set_selection(&page, vec!["a".to_string()]);
        assert!(state.toggle_lock_selection());
        assert!(state.delete_selected().unwrap());
        assert!(!state.is_locked("a"), "deleted objects leave the lock set");
        assert_eq!(state.locked_count(), 0);
        assert!(state.undo().unwrap());
        assert!(state.object("a").is_some());
    }

    #[test]
    fn send_to_back_and_bring_to_front_are_single_commands() {
        let mut state = EditorState::new(project());
        let page = page_id(&state);
        state.set_selection(&page, vec!["a".to_string()]);
        assert!(state.bring_selection_to_front().unwrap());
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
            ["b", "c", "a"]
        );
        assert!(state.send_selection_to_back().unwrap());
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
        assert_eq!(state.undo.len(), 2, "each reorder is one undo step");
        assert!(state.undo().unwrap());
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
            ["b", "c", "a"]
        );
    }

    #[test]
    fn finishing_text_editing_switches_back_to_select() {
        let mut state = EditorState::new(Project::new((210.0, 297.0)));
        state.active_tool = ToolKind::Text;
        state.finish_text_editing();
        assert_eq!(state.active_tool, ToolKind::Select);
    }

    #[test]
    fn helper_objects_include_all_pages() {
        let mut project = project();
        let extra = Page::with_id("extra", (210.0, 297.0));
        project.document.insert_page(extra, None).unwrap();
        let state = EditorState::new(project);
        assert_eq!(state.project.document.page_order.len(), 2);
    }
}
