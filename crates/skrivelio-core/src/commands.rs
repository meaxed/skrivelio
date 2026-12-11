//! Undo/redo commands.
//!
//! Commands store serialized before/after snapshots, not whole-document copies:
//! - object edits/inserts/deletes carry one object dict each (page id + z index);
//! - page inserts/deletes carry one page dict; page reordering carries the two orders.
//!
//! This keeps history memory proportional to what changed and restores z-order exactly.

use crate::model::{Document, Object, Page};
use crate::serialize::{
    object_from_dict, object_to_dict, page_from_dict, page_to_dict, SerializationError,
};
use crate::transform;
use serde_json::Value;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

/// Errors raised while building or applying commands.
#[derive(Debug, Error, Clone, PartialEq)]
#[error("{0}")]
pub struct CommandError(pub String);

impl CommandError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// One object's before/after snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectSnapshot {
    /// Page containing the object.
    pub page_id: String,
    /// Persistent object id.
    pub object_id: String,
    /// Serialized object before the command, or `None` for an insertion.
    pub before: Option<Value>,
    /// Serialized object after the command, or `None` for a deletion.
    pub after: Option<Value>,
    /// Z index used when inserting.
    pub index: Option<usize>,
}

/// One page's before/after snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct PageSnapshot {
    /// Persistent page id.
    pub page_id: String,
    /// Serialized page before the command, or `None` for an insertion.
    pub before: Option<Value>,
    /// Serialized page after the command, or `None` for a deletion.
    pub after: Option<Value>,
    /// Page order index used when inserting.
    pub index: Option<usize>,
}

/// A reversible editing operation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Command {
    /// Human-readable label.
    pub label: String,
    /// Object-level changes.
    pub objects: Vec<ObjectSnapshot>,
    /// Page-level changes.
    pub pages: Vec<PageSnapshot>,
    /// Page order before a reorder command.
    pub order_before: Option<Vec<String>>,
    /// Page order after a reorder command.
    pub order_after: Option<Vec<String>>,
}

impl Command {
    /// True when the command would change nothing.
    #[must_use]
    pub fn is_noop(&self) -> bool {
        if self
            .objects
            .iter()
            .any(|change| change.before != change.after)
        {
            return false;
        }
        if self
            .pages
            .iter()
            .any(|change| change.before != change.after)
        {
            return false;
        }
        if self.order_before.is_some() && self.order_before != self.order_after {
            return false;
        }
        true
    }

    /// Apply the command to a document.
    pub fn apply(&self, document: &mut Document) -> Result<(), CommandError> {
        for change in &self.pages {
            if change.before.is_none() {
                let page = page_from(change.after.as_ref())?;
                document
                    .insert_page(page, change.index)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            } else if change.after.is_none() {
                document
                    .remove_page(&change.page_id)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            } else {
                let page = page_from(change.after.as_ref())?;
                document
                    .replace_page(&change.page_id, page)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            }
        }

        for change in &self.objects {
            if change.before.is_none() {
                let object = object_from(change.after.as_ref())?;
                document
                    .add_object(&change.page_id, object, change.index)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            } else if change.after.is_none() {
                document
                    .remove_object(&change.object_id)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            } else {
                let object = object_from(change.after.as_ref())?;
                document
                    .replace_object(&change.object_id, object)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            }
        }

        if let Some(order) = &self.order_after {
            document.page_order = order.clone();
        }
        Ok(())
    }

    /// Revert the command, restoring z-order and page order.
    pub fn revert(&self, document: &mut Document) -> Result<(), CommandError> {
        if let Some(order) = &self.order_before {
            document.page_order = order.clone();
        }

        // Undo replacements/inserts first …
        for change in self.objects.iter().rev() {
            if change.before.is_none() {
                document
                    .remove_object(&change.object_id)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            } else if change.after.is_some() {
                let object = object_from(change.before.as_ref())?;
                document
                    .replace_object(&change.object_id, object)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            }
        }

        // … then reinsert deleted objects in ascending index order so positions line up again.
        for change in &self.objects {
            if change.before.is_some() && change.after.is_none() {
                let object = object_from(change.before.as_ref())?;
                document
                    .add_object(&change.page_id, object, change.index)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            }
        }

        for change in self.pages.iter().rev() {
            if change.before.is_none() {
                document
                    .remove_page(&change.page_id)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            } else if change.after.is_none() {
                let page = page_from(change.before.as_ref())?;
                document
                    .insert_page(page, change.index)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            } else {
                let page = page_from(change.before.as_ref())?;
                document
                    .replace_page(&change.page_id, page)
                    .map_err(|error| CommandError::new(error.to_string()))?;
            }
        }
        Ok(())
    }

    /// Human-readable description.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.label
    }
}

fn object_from(data: Option<&Value>) -> Result<Object, CommandError> {
    let data = data.ok_or_else(|| CommandError::new("missing object snapshot"))?;
    object_from_dict(data).map_err(|error: SerializationError| {
        CommandError::new(format!("invalid object snapshot: {error}"))
    })
}

fn page_from(data: Option<&Value>) -> Result<Page, CommandError> {
    let data = data.ok_or_else(|| CommandError::new("missing page snapshot"))?;
    page_from_dict(data).map_err(|error: SerializationError| {
        CommandError::new(format!("invalid page snapshot: {error}"))
    })
}

fn snapshot(page_id: &str, obj: &Object, index: usize) -> Result<ObjectSnapshot, CommandError> {
    Ok(ObjectSnapshot {
        page_id: page_id.to_string(),
        object_id: obj.id().to_string(),
        before: Some(object_to_dict(obj).map_err(|error| CommandError::new(error.to_string()))?),
        after: None,
        index: Some(index),
    })
}

// --- command factories ---------------------------------------------------------------

/// Command adding one object.
pub fn add_object(
    document: &Document,
    page_id: &str,
    obj: Object,
    index: Option<usize>,
) -> Result<Command, CommandError> {
    let page = document
        .page(page_id)
        .map_err(|error| CommandError::new(error.to_string()))?;
    let position = index.unwrap_or(page.objects.len());
    Ok(Command {
        label: "Add".to_string(),
        objects: vec![ObjectSnapshot {
            page_id: page_id.to_string(),
            object_id: obj.id().to_string(),
            before: None,
            after: Some(
                object_to_dict(&obj).map_err(|error| CommandError::new(error.to_string()))?,
            ),
            index: Some(position),
        }],
        ..Command::default()
    })
}

/// Command deleting one object.
pub fn delete_object(document: &Document, object_id: &str) -> Result<Command, CommandError> {
    let (page, obj, index) = document
        .find_object(object_id)
        .ok_or_else(|| CommandError::new(format!("unknown object {object_id}")))?;
    Ok(Command {
        label: "Delete".to_string(),
        objects: vec![snapshot(&page.id, obj, index)?],
        ..Command::default()
    })
}

/// Command replacing one object.
pub fn edit_object(
    document: &Document,
    object_id: &str,
    updated: Object,
) -> Result<Command, CommandError> {
    let (page, obj, index) = document
        .find_object(object_id)
        .ok_or_else(|| CommandError::new(format!("unknown object {object_id}")))?;
    if updated.id() != object_id {
        return Err(CommandError::new("updated object id mismatch"));
    }
    Ok(Command {
        label: "Edit".to_string(),
        objects: vec![ObjectSnapshot {
            page_id: page.id.clone(),
            object_id: obj.id().to_string(),
            before: Some(
                object_to_dict(obj).map_err(|error| CommandError::new(error.to_string()))?,
            ),
            after: Some(
                object_to_dict(&updated).map_err(|error| CommandError::new(error.to_string()))?,
            ),
            index: Some(index),
        }],
        ..Command::default()
    })
}

/// Command replacing several objects.
pub fn edit_objects(document: &Document, updates: &[Object]) -> Result<Command, CommandError> {
    let mut snapshots = Vec::with_capacity(updates.len());
    for updated in updates {
        let (page, obj, index) = document
            .find_object(updated.id())
            .ok_or_else(|| CommandError::new(format!("unknown object {}", updated.id())))?;
        snapshots.push(ObjectSnapshot {
            page_id: page.id.clone(),
            object_id: obj.id().to_string(),
            before: Some(
                object_to_dict(obj).map_err(|error| CommandError::new(error.to_string()))?,
            ),
            after: Some(
                object_to_dict(updated).map_err(|error| CommandError::new(error.to_string()))?,
            ),
            index: Some(index),
        });
    }
    Ok(Command {
        label: "Edit objects".to_string(),
        objects: snapshots,
        ..Command::default()
    })
}

/// Command adding several objects.
pub fn add_objects(
    document: &Document,
    page_id: &str,
    objects: &[Object],
    index: Option<usize>,
    label: &str,
) -> Result<Command, CommandError> {
    let page = document
        .page(page_id)
        .map_err(|error| CommandError::new(error.to_string()))?;
    let position = index.unwrap_or(page.objects.len());
    let mut snapshots = Vec::with_capacity(objects.len());
    for (offset, obj) in objects.iter().enumerate() {
        snapshots.push(ObjectSnapshot {
            page_id: page_id.to_string(),
            object_id: obj.id().to_string(),
            before: None,
            after: Some(object_to_dict(obj).map_err(|error| CommandError::new(error.to_string()))?),
            index: Some(position + offset),
        });
    }
    Ok(Command {
        label: label.to_string(),
        objects: snapshots,
        ..Command::default()
    })
}

/// Command deleting several objects.
pub fn delete_objects(document: &Document, object_ids: &[String]) -> Result<Command, CommandError> {
    let mut snapshots: Vec<ObjectSnapshot> = Vec::with_capacity(object_ids.len());
    for object_id in object_ids {
        let (page, obj, index) = document
            .find_object(object_id)
            .ok_or_else(|| CommandError::new(format!("unknown object {object_id}")))?;
        snapshots.push(snapshot(&page.id, obj, index)?);
    }
    snapshots.sort_by(|a, b| {
        a.page_id
            .cmp(&b.page_id)
            .then_with(|| a.index.unwrap_or(0).cmp(&b.index.unwrap_or(0)))
    });
    Ok(Command {
        label: "Delete".to_string(),
        objects: snapshots,
        ..Command::default()
    })
}

/// Command duplicating objects, offset by `offset` points.
pub fn duplicate_objects(
    document: &Document,
    object_ids: &[String],
    offset: f64,
) -> Result<(Command, Vec<Object>), CommandError> {
    let mut snapshots = Vec::with_capacity(object_ids.len());
    let mut clones = Vec::with_capacity(object_ids.len());
    let mut counts: HashMap<String, usize> = HashMap::new();
    for object_id in object_ids {
        let (page, obj, _index) = document
            .find_object(object_id)
            .ok_or_else(|| CommandError::new(format!("unknown object {object_id}")))?;
        let clone =
            transform::translate_object(&transform::duplicate_object(obj, None), offset, offset);
        let count = counts.entry(page.id.clone()).or_insert(0);
        let position = page.objects.len() + *count;
        *count += 1;
        snapshots.push(ObjectSnapshot {
            page_id: page.id.clone(),
            object_id: clone.id().to_string(),
            before: None,
            after: Some(
                object_to_dict(&clone).map_err(|error| CommandError::new(error.to_string()))?,
            ),
            index: Some(position),
        });
        clones.push(clone);
    }
    Ok((
        Command {
            label: "Duplicate".to_string(),
            objects: snapshots,
            ..Command::default()
        },
        clones,
    ))
}

/// Command reordering the objects on a page.
pub fn reorder_page_objects(
    document: &Document,
    page_id: &str,
    new_order: &[String],
) -> Result<Command, CommandError> {
    let page = document
        .page(page_id)
        .map_err(|error| CommandError::new(error.to_string()))?;
    let current: Vec<String> = page
        .objects
        .iter()
        .map(|obj| obj.id().to_string())
        .collect();
    let mut sorted_current = current.clone();
    sorted_current.sort();
    let mut sorted_new = new_order.to_vec();
    sorted_new.sort();
    if sorted_current != sorted_new {
        return Err(CommandError::new(
            "new order must be a permutation of the page objects",
        ));
    }
    if current == new_order {
        return Ok(Command {
            label: "Reorder".to_string(),
            ..Command::default()
        });
    }
    let before = page_to_dict(page).map_err(|error| CommandError::new(error.to_string()))?;
    let by_id: HashMap<&str, &Object> = page.objects.iter().map(|obj| (obj.id(), obj)).collect();
    let mut after_objects = Vec::with_capacity(new_order.len());
    for object_id in new_order {
        let obj = by_id
            .get(object_id.as_str())
            .ok_or_else(|| CommandError::new("new order is not a permutation"))?;
        after_objects
            .push(object_to_dict(obj).map_err(|error| CommandError::new(error.to_string()))?);
    }
    let mut after = before.clone();
    if let Value::Object(map) = &mut after {
        map.insert("objects".to_string(), Value::Array(after_objects));
    }
    Ok(Command {
        label: "Reorder".to_string(),
        pages: vec![PageSnapshot {
            page_id: page_id.to_string(),
            before: Some(before),
            after: Some(after),
            index: None,
        }],
        ..Command::default()
    })
}

/// Command adding one page.
pub fn add_page(
    document: &Document,
    page: Page,
    index: Option<usize>,
) -> Result<Command, CommandError> {
    let position = index.unwrap_or(document.page_order.len());
    Ok(Command {
        label: "Add page".to_string(),
        pages: vec![PageSnapshot {
            page_id: page.id.clone(),
            before: None,
            after: Some(page_to_dict(&page).map_err(|error| CommandError::new(error.to_string()))?),
            index: Some(position),
        }],
        ..Command::default()
    })
}

/// Command replacing page properties.
pub fn edit_page(document: &Document, page_id: &str, page: Page) -> Result<Command, CommandError> {
    if page.id != page_id {
        return Err(CommandError::new("edit_page id mismatch"));
    }
    let before = document
        .page(page_id)
        .map_err(|error| CommandError::new(error.to_string()))?;
    Ok(Command {
        label: "Page properties".to_string(),
        pages: vec![PageSnapshot {
            page_id: page_id.to_string(),
            before: Some(
                page_to_dict(before).map_err(|error| CommandError::new(error.to_string()))?,
            ),
            after: Some(page_to_dict(&page).map_err(|error| CommandError::new(error.to_string()))?),
            index: None,
        }],
        ..Command::default()
    })
}

/// Command adding several pages.
pub fn add_pages(
    document: &Document,
    pages: &[Page],
    index: Option<usize>,
    label: &str,
) -> Result<Command, CommandError> {
    let position = index.unwrap_or(document.page_order.len());
    let mut snapshots = Vec::with_capacity(pages.len());
    for (offset, page) in pages.iter().enumerate() {
        snapshots.push(PageSnapshot {
            page_id: page.id.clone(),
            before: None,
            after: Some(page_to_dict(page).map_err(|error| CommandError::new(error.to_string()))?),
            index: Some(position + offset),
        });
    }
    Ok(Command {
        label: label.to_string(),
        pages: snapshots,
        ..Command::default()
    })
}

/// Command deleting one page.
pub fn delete_page(document: &Document, page_id: &str) -> Result<Command, CommandError> {
    let page = document
        .page(page_id)
        .map_err(|error| CommandError::new(error.to_string()))?;
    if document.page_order.len() <= 1 {
        return Err(CommandError::new("cannot delete the last page"));
    }
    let index = document
        .page_order
        .iter()
        .position(|id| id == page_id)
        .ok_or_else(|| CommandError::new(format!("unknown page {page_id}")))?;
    Ok(Command {
        label: "Delete page".to_string(),
        pages: vec![PageSnapshot {
            page_id: page_id.to_string(),
            before: Some(page_to_dict(page).map_err(|error| CommandError::new(error.to_string()))?),
            after: None,
            index: Some(index),
        }],
        ..Command::default()
    })
}

/// Command duplicating a page (with fresh ids).
pub fn duplicate_page(
    document: &Document,
    page_id: &str,
    index: Option<usize>,
) -> Result<(Command, Page), CommandError> {
    let clone = document
        .duplicate_page(page_id)
        .map_err(|error| CommandError::new(error.to_string()))?;
    let source_index = document
        .page_order
        .iter()
        .position(|id| id == page_id)
        .ok_or_else(|| CommandError::new(format!("unknown page {page_id}")))?;
    let position = index.unwrap_or(source_index + 1);
    let mut command = add_page(document, clone.clone(), Some(position))?;
    command.label = "Duplicate page".to_string();
    Ok((command, clone))
}

/// Command moving a page to a new index.
pub fn move_page(
    document: &Document,
    page_id: &str,
    new_index: usize,
) -> Result<Command, CommandError> {
    if !document.page_order.iter().any(|id| id == page_id) {
        return Err(CommandError::new(format!("unknown page {page_id}")));
    }
    if new_index >= document.page_order.len() {
        return Err(CommandError::new(format!(
            "page index {new_index} out of range"
        )));
    }
    let before = document.page_order.clone();
    let mut after = before.clone();
    after.retain(|id| id != page_id);
    after.insert(new_index, page_id.to_string());
    Ok(Command {
        label: "Reorder pages".to_string(),
        order_before: Some(before),
        order_after: Some(after),
        ..Command::default()
    })
}

// --- undo stack ----------------------------------------------------------------------

fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64())
}

/// Bounded undo/redo history with optional keyed coalescing.
#[derive(Clone, Debug)]
pub struct UndoStack {
    /// Maximum number of undo entries.
    pub limit: usize,
    /// Coalescing window in seconds.
    pub coalesce_seconds: f64,
    undo: Vec<Command>,
    redo: Vec<Command>,
    last_key: Option<String>,
    last_time: f64,
    /// Monotonically increasing state revision.
    pub revision: u64,
}

impl Default for UndoStack {
    fn default() -> Self {
        Self::new(200, 0.6)
    }
}

impl UndoStack {
    /// Construct an empty stack.
    #[must_use]
    pub fn new(limit: usize, coalesce_seconds: f64) -> Self {
        Self {
            limit,
            coalesce_seconds,
            undo: Vec::new(),
            redo: Vec::new(),
            last_key: None,
            last_time: 0.0,
            revision: 0,
        }
    }

    /// Whether an undo step is available.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Whether a redo step is available.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Label of the next undo step.
    #[must_use]
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|command| command.label.as_str())
    }

    /// Label of the next redo step.
    #[must_use]
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|command| command.label.as_str())
    }

    /// Number of undo entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.undo.len()
    }

    /// True when there are no undo entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.undo.is_empty()
    }

    /// Apply a command and push it; returns `false` for no-op commands.
    pub fn do_command(
        &mut self,
        command: Command,
        document: &mut Document,
        coalesce_key: Option<&str>,
        now: Option<f64>,
    ) -> Result<bool, CommandError> {
        if command.is_noop() {
            return Ok(false);
        }
        command.apply(document)?;
        Ok(self.push(command, coalesce_key, now))
    }

    /// Push an already-applied command.
    pub fn push(&mut self, command: Command, coalesce_key: Option<&str>, now: Option<f64>) -> bool {
        if command.is_noop() {
            return false;
        }
        let now = now.unwrap_or_else(now_seconds);
        let coalesced = if let Some(key) = coalesce_key {
            self.undo.last().is_some_and(|previous| {
                self.last_key.as_deref() == Some(key)
                    && now - self.last_time <= self.coalesce_seconds
                    && Self::can_coalesce(previous, &command)
            })
        } else {
            false
        };
        if coalesced {
            if let Some(previous) = self.undo.last_mut() {
                Self::merge(previous, &command);
            }
            if self.undo.last().is_some_and(Command::is_noop) {
                self.undo.pop();
            }
        } else {
            self.undo.push(command);
            if self.undo.len() > self.limit {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_key = coalesce_key.map(ToString::to_string);
        self.last_time = now;
        self.revision += 1;
        true
    }

    /// Undo the last command.
    pub fn undo(&mut self, document: &mut Document) -> Result<bool, CommandError> {
        let Some(command) = self.undo.pop() else {
            return Ok(false);
        };
        if let Err(error) = command.revert(document) {
            self.undo.push(command);
            return Err(error);
        }
        self.redo.push(command);
        self.last_key = None;
        self.revision += 1;
        Ok(true)
    }

    /// Redo the last undone command.
    pub fn redo(&mut self, document: &mut Document) -> Result<bool, CommandError> {
        let Some(command) = self.redo.pop() else {
            return Ok(false);
        };
        if let Err(error) = command.apply(document) {
            self.redo.push(command);
            return Err(error);
        }
        self.undo.push(command);
        self.last_key = None;
        self.revision += 1;
        Ok(true)
    }

    /// Clear both history lists.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.last_key = None;
        self.revision += 1;
    }

    fn can_coalesce(previous: &Command, new: &Command) -> bool {
        if !previous.pages.is_empty()
            || !new.pages.is_empty()
            || previous.order_after.is_some()
            || new.order_after.is_some()
        {
            return false;
        }
        if new.objects.len() != 1 {
            return false;
        }
        let Some(target) = new.objects.first() else {
            return false;
        };
        if target.before.is_none() || target.after.is_none() {
            return false;
        }
        previous
            .objects
            .iter()
            .any(|change| change.page_id == target.page_id && change.object_id == target.object_id)
    }

    fn merge(previous: &mut Command, new: &Command) {
        let Some(incoming) = new.objects.first() else {
            return;
        };
        for change in &mut previous.objects {
            if change.page_id == incoming.page_id && change.object_id == incoming.object_id {
                change.after = incoming.after.clone();
                previous.label = new.label.clone();
                return;
            }
        }
        previous.objects.push(incoming.clone());
    }

    /// Serialized undo entries (for diagnostics/tests).
    #[must_use]
    pub fn undo_commands(&self) -> &[Command] {
        &self.undo
    }

    /// Serialized redo entries (for diagnostics/tests).
    #[must_use]
    pub fn redo_commands(&self) -> &[Command] {
        &self.redo
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;

    #[test]
    fn noop_detection() {
        let command = Command {
            label: "noop".to_string(),
            objects: vec![ObjectSnapshot {
                page_id: "p".to_string(),
                object_id: "o".to_string(),
                before: Some(Value::from(1)),
                after: Some(Value::from(1)),
                index: None,
            }],
            ..Command::default()
        };
        assert!(command.is_noop());
    }

    #[test]
    fn undo_empty_is_safe() {
        let mut stack = UndoStack::default();
        let mut document = Document::with_blank_page((210.0, 297.0));
        assert!(!stack.undo(&mut document).unwrap());
        assert!(!stack.redo(&mut document).unwrap());
        assert!(stack.undo_label().is_none());
    }

    #[test]
    fn add_and_undo_object() {
        let mut document = Document::with_blank_page((210.0, 297.0));
        let page_id = document.page_order[0].clone();
        let obj = Object::rect("new-rect", Rect::new(5.0, 5.0, 20.0, 20.0));
        let command = add_object(&document, &page_id, obj, Some(0)).unwrap();
        let mut stack = UndoStack::default();
        assert!(stack
            .do_command(command, &mut document, None, Some(0.0))
            .unwrap());
        assert_eq!(document.find_object("new-rect").unwrap().2, 0);
        assert!(stack.undo(&mut document).unwrap());
        assert!(document.find_object("new-rect").is_none());
        assert!(stack.redo(&mut document).unwrap());
        assert_eq!(document.find_object("new-rect").unwrap().2, 0);
    }
}
