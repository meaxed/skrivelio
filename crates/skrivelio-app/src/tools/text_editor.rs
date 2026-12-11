//! Canvas-native rich-text editing session (pure Rust, no GTK widgets).
//!
//! The canonical [`TextBoxContent`] is the source of truth. While a session is active the document
//! is never mutated; the canvas hides the original box, paints the working box through the same
//! Pango/Cairo path, and commits exactly one command on success.

use skrivelio_core::commands::{Command, ObjectSnapshot};
use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::ids::new_id;
use skrivelio_core::model::{Object, TextBoxObject};
use skrivelio_core::serialize::object_to_dict;
use skrivelio_core::text_clipboard;
use skrivelio_core::text_model::{MathRun, Run, RunStyle, TextBlock, TextBoxContent, TextRun};
use skrivelio_core::units::round_geometry;
use skrivelio_math::MathClient;
use skrivelio_render::{Caret, LaidOutTextBox, RenderError};

/// Cursor in canonical `(block, run, offset)` coordinates.
pub type TextCursor = Caret;

/// Bound on in-session undo/redo history entries.
const EDIT_HISTORY_LIMIT: usize = 200;

/// Snapshot of editable text state used by in-session undo/redo.
type EditSnapshot = (TextBoxContent, TextCursor, Option<TextCursor>);

/// Result of pointer input that the canvas must act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerAction {
    /// The session handled the click itself.
    Handled,
    /// A double-click requested inline-math editing for `(block, run)`.
    EditMath(usize, usize),
}

/// A live rich-text editing session.
pub struct TextEditSession {
    /// Page being edited.
    pub page_id: String,
    /// Existing object id, or the new object's id.
    pub object_id: String,
    /// True for a box created by this session.
    pub is_new: bool,
    original: Option<ObjectSnapshotSource>,
    /// Working canonical box.
    pub working: TextBoxObject,
    /// Caret.
    pub cursor: TextCursor,
    /// Selection anchor.
    pub anchor: Option<TextCursor>,
    /// Style applied to newly typed text when there is no selection.
    pub pending_style: RunStyle,
    /// True once content or formatting changed.
    pub dirty: bool,
    /// Grow/shrink horizontally to fit content, wrapping only at `max_width_pt`.
    pub auto_width: bool,
    /// Maximum outer box width in points for auto-width boxes.
    pub max_width_pt: f64,
    min_height_pt: f64,
    layout: Option<LaidOutTextBox>,
    drag_anchor: Option<TextCursor>,
    undo_stack: Vec<EditSnapshot>,
    redo_stack: Vec<EditSnapshot>,
    record_depth: usize,
}

#[derive(Clone)]
struct ObjectSnapshotSource {
    object: TextBoxObject,
    index: usize,
}

impl TextEditSession {
    /// Start editing an existing text box.
    #[must_use]
    pub fn from_object(page_id: String, index: usize, object: TextBoxObject) -> Self {
        let mut working = object.clone();
        if working.content.blocks.is_empty() {
            working.content.blocks.push(TextBlock::default());
        }
        let cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        };
        let pending_style = working
            .content
            .blocks
            .first()
            .and_then(|block| block.runs.first())
            .map_or_else(RunStyle::default, |run| run.style().clone());
        let max_width_pt = working.geometry.rect.w.max(1.0);
        let min_height_pt = working.geometry.rect.h;
        Self {
            page_id,
            object_id: working.id.clone(),
            is_new: false,
            original: Some(ObjectSnapshotSource { object, index }),
            working,
            cursor,
            anchor: None,
            pending_style,
            dirty: false,
            auto_width: false,
            max_width_pt,
            min_height_pt,
            layout: None,
            drag_anchor: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            record_depth: 0,
        }
    }

    /// Start a new empty fixed-size text box placed at `rect` (kept for headless tests).
    #[must_use]
    #[allow(dead_code)]
    pub fn new_box(
        page_id: String,
        rect: Rect,
        default_style: RunStyle,
        padding_pt: f64,
        _page_object_count: usize,
    ) -> Self {
        let content = TextBoxContent {
            blocks: vec![TextBlock::default()],
            default_style,
            padding_pt,
        };
        let object = TextBoxObject::new(new_id(), rect, content);
        let cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        };
        Self {
            page_id,
            object_id: object.id.clone(),
            is_new: true,
            original: None,
            working: object,
            cursor,
            anchor: None,
            pending_style: RunStyle::default(),
            dirty: false,
            auto_width: false,
            max_width_pt: rect.w.max(1.0),
            min_height_pt: rect.h,
            layout: None,
            drag_anchor: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            record_depth: 0,
        }
    }

    /// Start a new auto-sizing text box whose first line begins at `local_pt`.
    #[must_use]
    pub fn new_auto_box(
        page_id: String,
        local_pt: Point,
        page_width: f64,
        default_style: RunStyle,
        padding_pt: f64,
        _page_object_count: usize,
    ) -> Self {
        let max_width_pt = (page_width - local_pt.x.max(0.0) - 12.0).max(48.0);
        let initial_width = (2.0 * padding_pt + 12.0).max(24.0).min(max_width_pt);
        let single_line = default_style.size_pt.unwrap_or(12.0) * 1.15;
        let initial_height = (single_line + 2.0 * padding_pt).max(1.0);
        let rect = Rect::new(
            local_pt.x.max(0.0),
            (local_pt.y - padding_pt).max(0.0),
            initial_width,
            initial_height,
        );
        let content = TextBoxContent {
            blocks: vec![TextBlock::default()],
            default_style,
            padding_pt,
        };
        let object = TextBoxObject::new(new_id(), rect, content);
        let cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        };
        let mut session = Self {
            page_id,
            object_id: object.id.clone(),
            is_new: true,
            original: None,
            working: object,
            cursor,
            anchor: None,
            pending_style: RunStyle::default(),
            dirty: false,
            auto_width: true,
            max_width_pt,
            min_height_pt: initial_height,
            layout: None,
            drag_anchor: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            record_depth: 0,
        };
        session.estimate_grow();
        session
    }

    /// Current laid-out geometry, if a relayout has run since the last edit.
    #[must_use]
    pub fn layout(&self) -> Option<&LaidOutTextBox> {
        self.layout.as_ref()
    }

    /// Selection range in reading order.
    #[must_use]
    pub fn selection(&self) -> Option<(TextCursor, TextCursor)> {
        self.anchor.map(|anchor| ordered(anchor, self.cursor))
    }

    /// Rebuild the Pango layout and synchronise the box size.
    pub fn relayout(&mut self, math: &mut MathClient) -> Result<(), RenderError> {
        self.sync_box_size(math)?;
        let width = (self.working.geometry.rect.w - 2.0 * self.working.content.padding_pt).max(1.0);
        let layout = skrivelio_render::layout_textbox(&self.working.content, width, math)?;
        let required = layout.content_height_pt();
        if required > self.working.geometry.rect.h {
            self.working.geometry.rect.h = round_geometry(required);
        }
        self.layout = Some(layout);
        Ok(())
    }

    /// Synchronise the box dimensions with the exact Pango layout.
    ///
    /// Auto-width boxes shrink/grow horizontally to their natural single-line width and wrap only at
    /// `max_width_pt`. Fixed-width boxes keep their user-chosen width and grow downward.
    pub fn sync_box_size(&mut self, math: &mut MathClient) -> Result<(), RenderError> {
        let padding = self.working.content.padding_pt;
        if self.auto_width {
            let max_content = (self.max_width_pt - 2.0 * padding).max(1.0);
            let (natural_w, natural_h) =
                skrivelio_render::measure_natural_size(&self.working.content, max_content, math)?;
            self.working.geometry.rect.w =
                (natural_w + 2.0 * padding + 4.0).clamp(24.0, self.max_width_pt);
            self.working.geometry.rect.h =
                round_geometry((natural_h + 2.0 * padding).max(self.min_height_pt));
        } else {
            let width = (self.working.geometry.rect.w - 2.0 * padding).max(1.0);
            let layout = skrivelio_render::layout_textbox(&self.working.content, width, math)?;
            let required = layout.content_height_pt();
            if required > self.working.geometry.rect.h {
                self.working.geometry.rect.h = round_geometry(required);
            }
        }
        Ok(())
    }

    /// Auto-grow from an inexpensive estimate (used between asynchronous relayouts).
    fn estimate_grow(&mut self) {
        if self.auto_width {
            let padding = self.working.content.padding_pt;
            let max_content = (self.max_width_pt - 2.0 * padding).max(1.0);
            let natural = self.estimate_natural_width().min(max_content).max(1.0);
            let width = (natural + 2.0 * padding + 4.0).clamp(24.0, self.max_width_pt);
            self.working.geometry.rect.w = width;
            let estimated = self
                .estimate_height_at((width - 2.0 * padding).max(1.0))
                .max(self.min_height_pt);
            self.working.geometry.rect.h = round_geometry(estimated);
        } else {
            let estimated = self.estimate_height();
            if estimated > self.working.geometry.rect.h {
                self.working.geometry.rect.h = round_geometry(estimated);
            }
        }
    }

    fn estimate_natural_width(&self) -> f64 {
        let content = &self.working.content;
        let default_size = content.default_style.size_pt.unwrap_or(12.0);
        let mut widest: f64 = 0.0;
        for block in &content.blocks {
            let mut width = 0.0;
            for run in &block.runs {
                let size = run.style().size_pt.unwrap_or(default_size);
                let units = match run {
                    Run::Text(text) => text.text.chars().count() as f64,
                    Run::Math(_) => 4.0,
                };
                width += units * (size * 0.55).max(1.0);
            }
            widest = widest.max(width);
        }
        widest.max(1.0)
    }

    fn estimate_height(&self) -> f64 {
        let content = &self.working.content;
        let width = (self.working.geometry.rect.w - 2.0 * content.padding_pt).max(1.0);
        self.estimate_height_at(width)
    }

    fn estimate_height_at(&self, width: f64) -> f64 {
        let content = &self.working.content;
        let base_size = content.default_style.size_pt.unwrap_or(12.0);
        let mut height = 0.0;
        for block in &content.blocks {
            let mut units = 0usize;
            for run in &block.runs {
                match run {
                    Run::Text(text) => units += text.text.chars().count(),
                    Run::Math(_) => units += 4,
                }
            }
            let char_width = (base_size * 0.55).max(1.0);
            let per_line = (width / char_width).max(1.0);
            let lines = ((units as f64) / per_line).ceil().max(1.0);
            height += lines * base_size * block.line_spacing;
        }
        height + 2.0 * content.padding_pt
    }

    fn after_edit(&mut self) {
        self.dirty = true;
        self.layout = None;
        self.estimate_grow();
    }

    fn push_undo_snapshot(&mut self) {
        self.undo_stack
            .push((self.working.content.clone(), self.cursor, self.anchor));
        if self.undo_stack.len() > EDIT_HISTORY_LIMIT {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    /// Begin one user-visible edit, snapshotting only the outermost change.
    fn begin_edit(&mut self) {
        if self.record_depth == 0 {
            self.push_undo_snapshot();
        }
        self.record_depth += 1;
    }

    fn end_edit(&mut self) {
        self.record_depth = self.record_depth.saturating_sub(1);
    }

    /// Undo the last in-session text edit without touching the document undo stack.
    pub fn undo(&mut self) -> bool {
        let Some((content, cursor, anchor)) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push((
            std::mem::replace(&mut self.working.content, content),
            self.cursor,
            self.anchor,
        ));
        if self.redo_stack.len() > EDIT_HISTORY_LIMIT {
            self.redo_stack.remove(0);
        }
        self.cursor = cursor;
        self.anchor = anchor;
        self.dirty = true;
        self.layout = None;
        self.estimate_grow();
        true
    }

    /// Redo the last in-session text edit.
    pub fn redo(&mut self) -> bool {
        let Some((content, cursor, anchor)) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push((
            std::mem::replace(&mut self.working.content, content),
            self.cursor,
            self.anchor,
        ));
        if self.undo_stack.len() > EDIT_HISTORY_LIMIT {
            self.undo_stack.remove(0);
        }
        self.cursor = cursor;
        self.anchor = anchor;
        self.dirty = true;
        self.layout = None;
        self.estimate_grow();
        true
    }

    fn ensure_blocks(&mut self) {
        if self.working.content.blocks.is_empty() {
            self.working.content.blocks.push(TextBlock::default());
        }
    }

    fn sync_pending_style(&mut self) {
        let Some(block) = self.working.content.blocks.get(self.cursor.block) else {
            self.pending_style = RunStyle::default();
            return;
        };
        let style = if let Some(run) = block.runs.get(self.cursor.run) {
            run.style().clone()
        } else {
            block
                .runs
                .last()
                .map_or_else(RunStyle::default, |run| run.style().clone())
        };
        self.pending_style = style;
    }

    /// Set the caret, optionally extending the current selection.
    pub fn set_cursor(&mut self, cursor: TextCursor, extend_selection: bool) {
        if extend_selection {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = clamp_caret(&self.working.content, cursor);
        self.drag_anchor = Some(self.cursor);
        self.sync_pending_style();
    }

    // -- text input -------------------------------------------------------------------

    /// Insert literal UTF-8 text, replacing any active selection.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.begin_edit();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = normalized.as_str();
        if text.contains('\n') {
            let mut parts = text.split('\n');
            if let Some(first) = parts.next() {
                self.insert_text(first);
            }
            for part in parts {
                self.insert_newline();
                self.insert_text(part);
            }
            self.end_edit();
            return;
        }
        if self.delete_selection() {
            // Selection removal already invalidated the layout.
        }
        self.ensure_blocks();
        let block_index = self.cursor.block.min(self.working.content.blocks.len() - 1);
        let run_index = self.cursor.run;
        let inserted_chars = text.chars().count();
        let style = self.pending_style.clone();
        let block = &mut self.working.content.blocks[block_index];
        let new_cursor;
        if run_index < block.runs.len() {
            match &block.runs[run_index] {
                Run::Text(run) => {
                    let offset = self.cursor.offset.min(run.text.chars().count());
                    let (left, right) = split_text(&run.text, offset);
                    let old_style = run.style.clone();
                    let mut runs = Vec::with_capacity(block.runs.len() + 2);
                    runs.extend(block.runs[..run_index].iter().cloned());
                    if !left.is_empty() {
                        runs.push(Run::Text(TextRun {
                            text: left,
                            style: old_style.clone(),
                        }));
                    }
                    let inserted_index = runs.len();
                    runs.push(Run::Text(TextRun {
                        text: text.to_string(),
                        style,
                    }));
                    if !right.is_empty() {
                        runs.push(Run::Text(TextRun {
                            text: right,
                            style: old_style,
                        }));
                    }
                    runs.extend(block.runs[run_index + 1..].iter().cloned());
                    block.runs = runs;
                    new_cursor = TextCursor {
                        block: block_index,
                        run: inserted_index,
                        offset: inserted_chars,
                    };
                }
                Run::Math(_) => {
                    let insert_at = if self.cursor.offset == 0 {
                        run_index
                    } else {
                        run_index + 1
                    };
                    block.runs.insert(
                        insert_at,
                        Run::Text(TextRun {
                            text: text.to_string(),
                            style,
                        }),
                    );
                    new_cursor = TextCursor {
                        block: block_index,
                        run: insert_at,
                        offset: inserted_chars,
                    };
                }
            }
        } else {
            let insert_at = block.runs.len();
            block.runs.push(Run::Text(TextRun {
                text: text.to_string(),
                style,
            }));
            new_cursor = TextCursor {
                block: block_index,
                run: insert_at,
                offset: inserted_chars,
            };
        }
        self.cursor = new_cursor;
        self.anchor = None;
        self.after_edit();
        self.end_edit();
    }

    /// Insert an inline math atom, replacing any selection.
    pub fn insert_math(&mut self, tex: &str, display: bool) -> bool {
        let tex = tex.trim();
        if tex.is_empty() {
            return false;
        }
        self.begin_edit();
        let _ = self.delete_selection();
        self.ensure_blocks();
        let block_index = self.cursor.block.min(self.working.content.blocks.len() - 1);
        let run_index = self.cursor.run;
        let math = Run::Math(MathRun {
            tex: tex.to_string(),
            display,
            style: self.pending_style.clone(),
        });
        let block = &mut self.working.content.blocks[block_index];
        let new_cursor;
        if run_index < block.runs.len() {
            match &block.runs[run_index] {
                Run::Text(run) => {
                    let offset = self.cursor.offset.min(run.text.chars().count());
                    let (left, right) = split_text(&run.text, offset);
                    let old_style = run.style.clone();
                    let mut runs = Vec::with_capacity(block.runs.len() + 2);
                    runs.extend(block.runs[..run_index].iter().cloned());
                    if !left.is_empty() {
                        runs.push(Run::Text(TextRun {
                            text: left,
                            style: old_style.clone(),
                        }));
                    }
                    let inserted_index = runs.len();
                    runs.push(math);
                    if !right.is_empty() {
                        runs.push(Run::Text(TextRun {
                            text: right,
                            style: old_style,
                        }));
                    }
                    runs.extend(block.runs[run_index + 1..].iter().cloned());
                    block.runs = runs;
                    new_cursor = TextCursor {
                        block: block_index,
                        run: inserted_index,
                        offset: 1,
                    };
                }
                Run::Math(_) => {
                    let insert_at = if self.cursor.offset == 0 {
                        run_index
                    } else {
                        run_index + 1
                    };
                    block.runs.insert(insert_at, math);
                    new_cursor = TextCursor {
                        block: block_index,
                        run: insert_at,
                        offset: 1,
                    };
                }
            }
        } else {
            let insert_at = block.runs.len();
            block.runs.push(math);
            new_cursor = TextCursor {
                block: block_index,
                run: insert_at,
                offset: 1,
            };
        }
        self.cursor = new_cursor;
        self.anchor = None;
        self.after_edit();
        self.end_edit();
        true
    }

    /// Replace an existing inline math atom in place.
    pub fn replace_math(&mut self, block: usize, run: usize, tex: &str, display: bool) -> bool {
        let tex = tex.trim();
        if tex.is_empty() {
            return false;
        }
        let valid = matches!(
            self.working
                .content
                .blocks
                .get(block)
                .and_then(|block| block.runs.get(run)),
            Some(Run::Math(_))
        );
        if !valid {
            return false;
        }
        self.begin_edit();
        let Some(block_ref) = self.working.content.blocks.get_mut(block) else {
            self.end_edit();
            return false;
        };
        let Some(Run::Math(math)) = block_ref.runs.get_mut(run) else {
            self.end_edit();
            return false;
        };
        math.tex = tex.to_string();
        math.display = display;
        self.after_edit();
        self.end_edit();
        true
    }

    /// Split the current block into two paragraphs.
    pub fn insert_newline(&mut self) {
        self.begin_edit();
        let _ = self.delete_selection();
        self.ensure_blocks();
        let block_index = self.cursor.block.min(self.working.content.blocks.len() - 1);
        let block = self.working.content.blocks[block_index].clone();
        let run_index = self.cursor.run.min(block.runs.len());
        let (left, right) = if run_index < block.runs.len() {
            match &block.runs[run_index] {
                Run::Text(run) => {
                    let offset = self.cursor.offset.min(run.text.chars().count());
                    if offset == 0 {
                        (
                            block.runs[..run_index].to_vec(),
                            block.runs[run_index..].to_vec(),
                        )
                    } else if offset >= run.text.chars().count() {
                        (
                            block.runs[..=run_index].to_vec(),
                            block.runs[run_index + 1..].to_vec(),
                        )
                    } else {
                        let (left_text, right_text) = split_text(&run.text, offset);
                        let mut left = block.runs[..run_index].to_vec();
                        left.push(Run::Text(TextRun {
                            text: left_text,
                            style: run.style.clone(),
                        }));
                        let mut right = vec![Run::Text(TextRun {
                            text: right_text,
                            style: run.style.clone(),
                        })];
                        right.extend(block.runs[run_index + 1..].iter().cloned());
                        (left, right)
                    }
                }
                Run::Math(_) => {
                    if self.cursor.offset == 0 {
                        (
                            block.runs[..run_index].to_vec(),
                            block.runs[run_index..].to_vec(),
                        )
                    } else {
                        (
                            block.runs[..=run_index].to_vec(),
                            block.runs[run_index + 1..].to_vec(),
                        )
                    }
                }
            }
        } else {
            (block.runs.clone(), Vec::new())
        };
        self.working.content.blocks[block_index] = TextBlock {
            runs: left,
            align: block.align.clone(),
            line_spacing: block.line_spacing,
        };
        self.working.content.blocks.insert(
            block_index + 1,
            TextBlock {
                runs: right,
                align: block.align,
                line_spacing: block.line_spacing,
            },
        );
        self.cursor = TextCursor {
            block: block_index + 1,
            run: 0,
            offset: 0,
        };
        self.anchor = None;
        self.after_edit();
        self.end_edit();
    }

    /// Backspace: delete the selection or the unit before the caret.
    pub fn backspace(&mut self) {
        self.begin_edit();
        if self.delete_selection() {
            self.end_edit();
            return;
        }
        if self.backspace_unit() {
            self.after_edit();
        }
        self.end_edit();
    }

    /// Delete: delete the selection or the unit after the caret.
    pub fn delete(&mut self) {
        self.begin_edit();
        if self.delete_selection() {
            self.end_edit();
            return;
        }
        if self.delete_forward_unit() {
            self.after_edit();
        }
        self.end_edit();
    }

    fn delete_forward_unit(&mut self) -> bool {
        self.ensure_blocks();
        let block_index = self.cursor.block.min(self.working.content.blocks.len() - 1);
        let block = &mut self.working.content.blocks[block_index];
        let run_index = self.cursor.run;
        if run_index < block.runs.len() {
            match &block.runs[run_index] {
                Run::Text(run) => {
                    let len = run.text.chars().count();
                    if self.cursor.offset < len {
                        let byte = char_byte(&run.text, self.cursor.offset);
                        let mut text = run.text.clone();
                        text.remove(byte);
                        if text.is_empty() {
                            block.runs.remove(run_index);
                            self.cursor = clamp_caret(
                                &self.working.content,
                                TextCursor {
                                    block: block_index,
                                    run: run_index,
                                    offset: 0,
                                },
                            );
                        } else if let Run::Text(updated) = &mut block.runs[run_index] {
                            updated.text = text;
                        }
                        return true;
                    }
                    if run_index + 1 < block.runs.len() {
                        self.cursor = TextCursor {
                            block: block_index,
                            run: run_index + 1,
                            offset: 0,
                        };
                        return self.delete_forward_unit();
                    }
                    if block_index + 1 < self.working.content.blocks.len() {
                        return self.merge_blocks(block_index);
                    }
                }
                Run::Math(_) => {
                    if self.cursor.offset == 0 {
                        block.runs.remove(run_index);
                        self.cursor = clamp_caret(
                            &self.working.content,
                            TextCursor {
                                block: block_index,
                                run: run_index,
                                offset: 0,
                            },
                        );
                        return true;
                    }
                    if run_index + 1 < block.runs.len() {
                        self.cursor = TextCursor {
                            block: block_index,
                            run: run_index + 1,
                            offset: 0,
                        };
                        return self.delete_forward_unit();
                    }
                    if block_index + 1 < self.working.content.blocks.len() {
                        return self.merge_blocks(block_index);
                    }
                }
            }
        } else if block_index + 1 < self.working.content.blocks.len() {
            return self.merge_blocks(block_index);
        }
        false
    }

    fn backspace_unit(&mut self) -> bool {
        self.ensure_blocks();
        let block_index = self.cursor.block.min(self.working.content.blocks.len() - 1);
        let block = &mut self.working.content.blocks[block_index];
        let run_index = self.cursor.run;
        if run_index < block.runs.len() {
            match &block.runs[run_index] {
                Run::Math(_) if self.cursor.offset == 1 => {
                    block.runs.remove(run_index);
                    self.cursor = clamp_caret(
                        &self.working.content,
                        TextCursor {
                            block: block_index,
                            run: run_index,
                            offset: 0,
                        },
                    );
                    return true;
                }
                Run::Text(run) if self.cursor.offset > 0 => {
                    let offset = self.cursor.offset.min(run.text.chars().count());
                    let byte = char_byte(&run.text, offset - 1);
                    let mut text = run.text.clone();
                    text.remove(byte);
                    if text.is_empty() {
                        block.runs.remove(run_index);
                        self.cursor = clamp_caret(
                            &self.working.content,
                            TextCursor {
                                block: block_index,
                                run: run_index,
                                offset: 0,
                            },
                        );
                    } else {
                        if let Run::Text(updated) = &mut block.runs[run_index] {
                            updated.text = text;
                        }
                        self.cursor = TextCursor {
                            block: block_index,
                            run: run_index,
                            offset: offset - 1,
                        };
                    }
                    return true;
                }
                _ => {}
            }
        }
        if run_index > 0 {
            let previous = run_index - 1;
            let remove_previous = match &mut block.runs[previous] {
                Run::Text(run) => {
                    let len = run.text.chars().count();
                    if len > 0 {
                        let byte = char_byte(&run.text, len - 1);
                        run.text.remove(byte);
                    }
                    run.text.is_empty()
                }
                Run::Math(_) => true,
            };
            if remove_previous {
                block.runs.remove(previous);
                self.cursor = clamp_caret(
                    &self.working.content,
                    TextCursor {
                        block: block_index,
                        run: previous,
                        offset: 0,
                    },
                );
            } else {
                let offset = block.runs[previous].text_len();
                self.cursor = TextCursor {
                    block: block_index,
                    run: previous,
                    offset,
                };
            }
            true
        } else if block_index > 0 {
            let join_run = self.working.content.blocks[block_index - 1].runs.len();
            let previous = block_index - 1;
            self.merge_blocks(previous);
            self.cursor = clamp_caret(
                &self.working.content,
                TextCursor {
                    block: previous,
                    run: join_run,
                    offset: 0,
                },
            );
            true
        } else {
            false
        }
    }

    fn merge_blocks(&mut self, first: usize) -> bool {
        if first + 1 >= self.working.content.blocks.len() {
            return false;
        }
        let next = self.working.content.blocks.remove(first + 1);
        self.working.content.blocks[first].runs.extend(next.runs);
        true
    }

    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        let units = units_between(&self.working.content, start, end);
        if units == 0 {
            self.anchor = None;
            self.cursor = start;
            return false;
        }
        self.cursor = start;
        self.anchor = None;
        for _ in 0..units {
            self.delete_forward_unit();
        }
        self.cursor = clamp_caret(&self.working.content, self.cursor);
        self.after_edit();
        true
    }

    // -- navigation -------------------------------------------------------------------

    /// Move one character left.
    pub fn move_left(&mut self, extend_selection: bool) {
        let next = previous_cursor(&self.working.content, self.cursor);
        self.set_cursor(next, extend_selection);
    }

    /// Move one character right.
    pub fn move_right(&mut self, extend_selection: bool) {
        let next = next_cursor_position(&self.working.content, self.cursor);
        self.set_cursor(next, extend_selection);
    }

    /// Move to the previous visual line when a layout exists, otherwise the previous block.
    pub fn move_up(&mut self, extend_selection: bool) {
        let next = if let Some(layout) = &self.layout {
            layout
                .caret_rect(self.cursor)
                .and_then(|rect| layout.xy_to_cursor(rect.x, rect.y - 2.0))
                .unwrap_or_else(|| block_start(&self.working.content, self.cursor.block))
        } else if self.cursor.block > 0 {
            block_end(&self.working.content, self.cursor.block - 1)
        } else {
            block_start(&self.working.content, 0)
        };
        self.set_cursor(next, extend_selection);
    }

    /// Move to the next visual line when a layout exists, otherwise the next block.
    pub fn move_down(&mut self, extend_selection: bool) {
        let next = if let Some(layout) = &self.layout {
            layout
                .caret_rect(self.cursor)
                .and_then(|rect| layout.xy_to_cursor(rect.x, rect.bottom() + 2.0))
                .unwrap_or_else(|| block_end(&self.working.content, self.cursor.block))
        } else if self.cursor.block + 1 < self.working.content.blocks.len() {
            block_start(&self.working.content, self.cursor.block + 1)
        } else {
            block_end(&self.working.content, self.cursor.block)
        };
        self.set_cursor(next, extend_selection);
    }

    /// Move to the start of the current block.
    pub fn move_home(&mut self, extend_selection: bool) {
        let next = block_start(&self.working.content, self.cursor.block);
        self.set_cursor(next, extend_selection);
    }

    /// Move to the end of the current block.
    pub fn move_end(&mut self, extend_selection: bool) {
        let next = block_end(&self.working.content, self.cursor.block);
        self.set_cursor(next, extend_selection);
    }

    /// Move one word left.
    pub fn move_word_left(&mut self, extend_selection: bool) {
        let mut position = self.cursor;
        while let Some(ch) = char_before(&self.working.content, position) {
            if !ch.is_whitespace() {
                break;
            }
            position = previous_cursor(&self.working.content, position);
        }
        while let Some(ch) = char_before(&self.working.content, position) {
            if ch.is_whitespace() {
                break;
            }
            position = previous_cursor(&self.working.content, position);
        }
        self.set_cursor(position, extend_selection);
    }

    /// Move one word right.
    pub fn move_word_right(&mut self, extend_selection: bool) {
        let mut position = self.cursor;
        while let Some(ch) = char_after(&self.working.content, position) {
            if !ch.is_whitespace() {
                break;
            }
            position = next_cursor_position(&self.working.content, position);
        }
        while let Some(ch) = char_after(&self.working.content, position) {
            if ch.is_whitespace() {
                break;
            }
            position = next_cursor_position(&self.working.content, position);
        }
        while let Some(ch) = char_after(&self.working.content, position) {
            if !ch.is_whitespace() {
                break;
            }
            position = next_cursor_position(&self.working.content, position);
        }
        self.set_cursor(position, extend_selection);
    }

    /// Select the entire text box.
    pub fn select_all(&mut self) {
        self.anchor = Some(TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        });
        let last = self.working.content.blocks.len().saturating_sub(1);
        self.cursor = block_end(&self.working.content, last);
        self.drag_anchor = Some(self.cursor);
    }

    /// Pointer press in box-local points. Returns a math-edit request for double clicks.
    pub fn pointer_down(
        &mut self,
        local_pt: Point,
        shift: bool,
        click_count: usize,
    ) -> Option<PointerAction> {
        let layout = self.layout.as_ref()?;
        let hit = layout.xy_to_cursor(local_pt.x, local_pt.y)?;
        if click_count >= 2 {
            if let Some((block, run)) = layout.math_atom_at(local_pt) {
                let _ = block;
                let _ = run;
                return Some(PointerAction::EditMath(block, run));
            }
            if click_count >= 3 {
                self.anchor = Some(block_start(&self.working.content, hit.block));
                self.cursor = block_end(&self.working.content, hit.block);
                self.drag_anchor = Some(self.cursor);
                self.sync_pending_style();
                return None;
            }
            self.select_word_at(hit);
            return None;
        }
        self.set_cursor(hit, shift);
        Some(PointerAction::Handled)
    }

    /// Pointer drag in box-local points.
    pub fn pointer_drag(&mut self, local_pt: Point) {
        let Some(layout) = &self.layout else {
            return;
        };
        let Some(hit) = layout.xy_to_cursor(local_pt.x, local_pt.y) else {
            return;
        };
        if self.anchor.is_none() {
            if let Some(anchor) = self.drag_anchor {
                self.anchor = Some(anchor);
            }
        }
        self.cursor = hit;
    }

    fn select_word_at(&mut self, cursor: TextCursor) {
        let Some(block) = self.working.content.blocks.get(cursor.block) else {
            return;
        };
        let Some(Run::Text(run)) = block.runs.get(cursor.run) else {
            return;
        };
        let chars: Vec<char> = run.text.chars().collect();
        if chars.is_empty() {
            return;
        }
        let offset = cursor.offset.min(chars.len());
        let mut start = offset.min(chars.len().saturating_sub(1));
        while start > 0 && is_word_char(chars[start - 1]) {
            start -= 1;
        }
        let mut end = offset.min(chars.len());
        while end < chars.len() && is_word_char(chars[end]) {
            end += 1;
        }
        self.anchor = Some(TextCursor {
            block: cursor.block,
            run: cursor.run,
            offset: start,
        });
        self.cursor = TextCursor {
            block: cursor.block,
            run: cursor.run,
            offset: end,
        };
        self.drag_anchor = Some(self.cursor);
        self.sync_pending_style();
    }

    // -- formatting -------------------------------------------------------------------

    fn format_style(&self) -> &RunStyle {
        if let Some((start, _)) = self.selection() {
            if let Some(style) = self
                .working
                .content
                .blocks
                .get(start.block)
                .and_then(|block| block.runs.get(start.run))
                .map(Run::style)
            {
                return style;
            }
        }
        &self.pending_style
    }

    /// Toggle bold on the selection or the pending typing style.
    pub fn toggle_bold(&mut self) {
        let current = self.format_style().bold.unwrap_or(false);
        self.toggle_bool_style(|style| &mut style.bold, !current);
    }

    /// Toggle italic on the selection or the pending typing style.
    pub fn toggle_italic(&mut self) {
        let current = self.format_style().italic.unwrap_or(false);
        self.toggle_bool_style(|style| &mut style.italic, !current);
    }

    /// Toggle underline on the selection or the pending typing style.
    pub fn toggle_underline(&mut self) {
        let current = self.format_style().underline.unwrap_or(false);
        self.toggle_bool_style(|style| &mut style.underline, !current);
    }

    fn toggle_bool_style(
        &mut self,
        slot: impl Fn(&mut RunStyle) -> &mut Option<bool>,
        value: bool,
    ) {
        self.begin_edit();
        if self.apply_style_to_selection(|style| {
            *slot(style) = Some(value);
        }) {
            self.end_edit();
            return;
        }
        *slot(&mut self.pending_style) = Some(value);
        self.end_edit();
    }

    /// Set/toggle baseline (`normal`, `sub`, `sup`).
    pub fn set_baseline(&mut self, baseline: &str) {
        let current = self.format_style().baseline.as_deref().unwrap_or("normal");
        let value = if current == baseline && baseline != "normal" {
            "normal"
        } else {
            baseline
        }
        .to_string();
        self.begin_edit();
        if self.apply_style_to_selection(|style| {
            style.baseline = Some(value.clone());
        }) {
            self.end_edit();
            return;
        }
        self.pending_style.baseline = Some(value);
        self.end_edit();
    }

    /// Set the font family.
    pub fn set_font_family(&mut self, family: &str) {
        let family = family.to_string();
        self.begin_edit();
        if self.apply_style_to_selection(|style| {
            style.family = Some(family.clone());
        }) {
            self.end_edit();
            return;
        }
        self.pending_style.family = Some(family);
        self.end_edit();
    }

    /// Set the font size in points.
    pub fn set_font_size(&mut self, size_pt: f64) {
        let size_pt = size_pt.max(1.0);
        self.begin_edit();
        if self.apply_style_to_selection(|style| {
            style.size_pt = Some(size_pt);
        }) {
            self.end_edit();
            return;
        }
        self.pending_style.size_pt = Some(size_pt);
        self.end_edit();
    }

    /// Set the text colour.
    pub fn set_text_color(&mut self, color: &str) {
        let color = color.to_lowercase();
        self.begin_edit();
        if self.apply_style_to_selection(|style| {
            style.color = Some(color.clone());
        }) {
            self.end_edit();
            return;
        }
        self.pending_style.color = Some(color);
        self.end_edit();
    }

    /// Set paragraph alignment on the touched blocks.
    pub fn set_block_align(&mut self, align: &str) {
        self.begin_edit();
        let blocks = self.selected_block_range();
        for block in &mut self.working.content.blocks[blocks.0..=blocks.1] {
            block.align = align.to_string();
        }
        self.dirty = true;
        self.layout = None;
        self.end_edit();
    }

    /// Set line spacing on the touched blocks.
    #[allow(dead_code)]
    pub fn set_line_spacing(&mut self, spacing: f64) {
        let spacing = spacing.clamp(0.5, 4.0);
        self.begin_edit();
        let blocks = self.selected_block_range();
        for block in &mut self.working.content.blocks[blocks.0..=blocks.1] {
            block.line_spacing = spacing;
        }
        self.dirty = true;
        self.layout = None;
        self.estimate_grow();
        self.end_edit();
    }

    fn selected_block_range(&self) -> (usize, usize) {
        if let Some((start, end)) = self.selection() {
            let max = self.working.content.blocks.len().saturating_sub(1);
            (start.block.min(max), end.block.min(max))
        } else {
            let block = self
                .cursor
                .block
                .min(self.working.content.blocks.len().saturating_sub(1));
            (block, block)
        }
    }

    fn apply_style_to_selection(&mut self, mut apply: impl FnMut(&mut RunStyle)) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        let start_flat = block_flat_offset(&self.working.content, start);
        let end_flat = block_flat_offset(&self.working.content, end);
        for block_index in start.block..=end.block {
            let Some(block) = self.working.content.blocks.get_mut(block_index) else {
                continue;
            };
            let runs = std::mem::take(&mut block.runs);
            let mut new_runs = Vec::with_capacity(runs.len() + 2);
            for (run_index, run) in runs.into_iter().enumerate() {
                let inside = (block_index > start.block || run_index >= start.run)
                    && (block_index < end.block || run_index <= end.run);
                if !inside {
                    new_runs.push(run);
                    continue;
                }
                match run {
                    Run::Text(text_run) => {
                        let len = text_run.text.chars().count();
                        let from = if block_index == start.block && run_index == start.run {
                            start.offset.min(len)
                        } else {
                            0
                        };
                        let to = if block_index == end.block && run_index == end.run {
                            end.offset.min(len)
                        } else {
                            len
                        };
                        if from >= to {
                            new_runs.push(Run::Text(text_run));
                            continue;
                        }
                        let (prefix, rest) = split_text(&text_run.text, from);
                        let (middle, suffix) = split_text(&rest, to - from);
                        let old_style = text_run.style.clone();
                        if !prefix.is_empty() {
                            new_runs.push(Run::Text(TextRun {
                                text: prefix,
                                style: old_style.clone(),
                            }));
                        }
                        if !middle.is_empty() {
                            let mut style = old_style.clone();
                            apply(&mut style);
                            new_runs.push(Run::Text(TextRun {
                                text: middle,
                                style,
                            }));
                        }
                        if !suffix.is_empty() {
                            new_runs.push(Run::Text(TextRun {
                                text: suffix,
                                style: old_style,
                            }));
                        }
                    }
                    Run::Math(mut math_run) => {
                        let include = if block_index == start.block && run_index == start.run {
                            start.offset == 0
                        } else if block_index == end.block && run_index == end.run {
                            end.offset == 1
                        } else {
                            true
                        };
                        if include {
                            apply(&mut math_run.style);
                        }
                        new_runs.push(Run::Math(math_run));
                    }
                }
            }
            block.runs = new_runs;
        }
        normalize_content(&mut self.working.content);
        self.anchor = Some(flat_to_caret(
            &self.working.content,
            start.block,
            start_flat,
        ));
        self.cursor = flat_to_caret(&self.working.content, end.block, end_flat);
        self.dirty = true;
        self.layout = None;
        self.estimate_grow();
        true
    }

    // -- clipboard --------------------------------------------------------------------

    /// Copy the selection as canonical JSON bytes plus a plain-text fallback.
    pub fn copy_selection(&self) -> Option<(Vec<u8>, String)> {
        let (start, end) = self.selection()?;
        let content = slice_content(&self.working.content, start, end);
        let payload = text_clipboard::encode_content(&content).ok()?;
        let plain = content.plain_text();
        Some((payload, plain))
    }

    /// Cut the selection, returning the copied payload.
    pub fn cut_selection(&mut self) -> Option<(Vec<u8>, String)> {
        let copied = self.copy_selection()?;
        self.begin_edit();
        let _ = self.delete_selection();
        self.end_edit();
        Some(copied)
    }

    /// Paste canonical rich-text payload at the caret.
    pub fn paste_canonical(&mut self, bytes: &[u8]) -> bool {
        let Ok(content) = text_clipboard::decode_content(bytes) else {
            return false;
        };
        self.begin_edit();
        let _ = self.delete_selection();
        let default_style = content.default_style.clone();
        for (block_index, block) in content.blocks.iter().enumerate() {
            if block_index > 0 {
                self.insert_newline();
            }
            for run in &block.runs {
                let style = merge_styles(&default_style, run.style());
                self.pending_style = style;
                match run {
                    Run::Text(text) => self.insert_text(&text.text),
                    Run::Math(math) => {
                        let _ = self.insert_math(&math.tex, math.display);
                    }
                }
            }
        }
        self.dirty = true;
        self.end_edit();
        true
    }

    /// Paste plain text, preserving line breaks.
    pub fn paste_plain_text(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        self.begin_edit();
        let _ = self.delete_selection();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut lines = normalized.split('\n');
        if let Some(first) = lines.next() {
            self.insert_text(first);
        }
        for line in lines {
            self.insert_newline();
            self.insert_text(line);
        }
        self.dirty = true;
        self.end_edit();
        true
    }

    // -- commit / cancel ---------------------------------------------------------------

    /// Normalize and build exactly one command, or `None` when unchanged/empty.
    pub fn into_commit_command(mut self) -> Option<Command> {
        if !self.dirty {
            return None;
        }
        normalize_content(&mut self.working.content);
        if self.is_new && !content_has_visible_content(&self.working.content) {
            return None;
        }
        if let Err(error) = self.working.validate() {
            eprintln!("text commit rejected invalid box: {error}");
            return None;
        }
        let after = match object_to_dict(&Object::TextBox(self.working.clone())) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("text commit could not serialize box: {error}");
                return None;
            }
        };
        let (before, index) = if let Some(original) = &self.original {
            let before = match object_to_dict(&Object::TextBox(original.object.clone())) {
                Ok(value) => value,
                Err(error) => {
                    eprintln!("text commit could not serialize original box: {error}");
                    return None;
                }
            };
            (Some(before), Some(original.index))
        } else {
            // New boxes are appended to the top of the page z-order; a stale index could make
            // `add_object` reject the insertion and silently drop the text box.
            (None, None)
        };
        Some(Command {
            label: if self.is_new {
                "Add text".to_string()
            } else {
                "Edit text".to_string()
            },
            objects: vec![ObjectSnapshot {
                page_id: self.page_id.clone(),
                object_id: self.object_id.clone(),
                before,
                after: Some(after),
                index,
            }],
            ..Command::default()
        })
    }
}

fn block_flat_offset(content: &TextBoxContent, cursor: TextCursor) -> usize {
    let Some(block) = content.blocks.get(cursor.block) else {
        return 0;
    };
    let mut offset = 0;
    for (index, run) in block.runs.iter().enumerate() {
        if index >= cursor.run {
            break;
        }
        offset += run_len(run);
    }
    offset + cursor.offset
}

fn flat_to_caret(content: &TextBoxContent, block_index: usize, flat: usize) -> TextCursor {
    let block_index = block_index.min(content.blocks.len().saturating_sub(1));
    let Some(block) = content.blocks.get(block_index) else {
        return TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        };
    };
    let mut remaining = flat;
    for (run_index, run) in block.runs.iter().enumerate() {
        let len = run_len(run);
        if remaining <= len {
            return TextCursor {
                block: block_index,
                run: run_index,
                offset: remaining,
            };
        }
        remaining -= len;
    }
    block_end(content, block_index)
}

fn ordered(a: TextCursor, b: TextCursor) -> (TextCursor, TextCursor) {
    if (a.block, a.run, a.offset) <= (b.block, b.run, b.offset) {
        (a, b)
    } else {
        (b, a)
    }
}

fn split_text(text: &str, offset: usize) -> (String, String) {
    let byte = char_byte(text, offset);
    (text[..byte].to_string(), text[byte..].to_string())
}

fn char_byte(text: &str, offset: usize) -> usize {
    text.char_indices()
        .nth(offset)
        .map_or(text.len(), |(index, _)| index)
}

fn run_len(run: &Run) -> usize {
    match run {
        Run::Text(text) => text.text.chars().count(),
        Run::Math(_) => 1,
    }
}

trait RunTextLen {
    fn text_len(&self) -> usize;
}

impl RunTextLen for Run {
    fn text_len(&self) -> usize {
        run_len(self)
    }
}

fn clamp_caret(content: &TextBoxContent, cursor: TextCursor) -> TextCursor {
    if content.blocks.is_empty() {
        return TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        };
    }
    let block_index = cursor.block.min(content.blocks.len() - 1);
    let block = &content.blocks[block_index];
    let run_index = cursor.run.min(block.runs.len());
    let offset = if run_index < block.runs.len() {
        cursor.offset.min(run_len(&block.runs[run_index]))
    } else {
        0
    };
    TextCursor {
        block: block_index,
        run: run_index,
        offset,
    }
}

fn next_cursor_position(content: &TextBoxContent, cursor: TextCursor) -> TextCursor {
    let block = content.blocks.get(cursor.block);
    if let Some(block) = block {
        if cursor.run < block.runs.len() {
            let len = run_len(&block.runs[cursor.run]);
            if cursor.offset < len {
                return TextCursor {
                    offset: cursor.offset + 1,
                    ..cursor
                };
            }
            if cursor.run + 1 < block.runs.len() {
                return TextCursor {
                    run: cursor.run + 1,
                    offset: 0,
                    ..cursor
                };
            }
        }
        if cursor.block + 1 < content.blocks.len() {
            return TextCursor {
                block: cursor.block + 1,
                run: 0,
                offset: 0,
            };
        }
        return block_end(content, cursor.block);
    }
    cursor
}

fn previous_cursor(content: &TextBoxContent, cursor: TextCursor) -> TextCursor {
    let block = content.blocks.get(cursor.block);
    if let Some(block) = block {
        if cursor.run < block.runs.len() {
            if cursor.offset > 0 {
                return TextCursor {
                    offset: cursor.offset - 1,
                    ..cursor
                };
            }
            if cursor.run > 0 {
                let previous = cursor.run - 1;
                return TextCursor {
                    run: previous,
                    offset: run_len(&block.runs[previous]),
                    ..cursor
                };
            }
        }
        if cursor.block > 0 {
            return block_end(content, cursor.block - 1);
        }
        return TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        };
    }
    cursor
}

fn block_start(content: &TextBoxContent, block: usize) -> TextCursor {
    TextCursor {
        block: block.min(content.blocks.len().saturating_sub(1)),
        run: 0,
        offset: 0,
    }
}

fn block_end(content: &TextBoxContent, block_index: usize) -> TextCursor {
    let block_index = block_index.min(content.blocks.len().saturating_sub(1));
    let Some(block) = content.blocks.get(block_index) else {
        return TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        };
    };
    if let Some((run, last)) = block.runs.iter().enumerate().next_back() {
        TextCursor {
            block: block_index,
            run,
            offset: run_len(last),
        }
    } else {
        TextCursor {
            block: block_index,
            run: 0,
            offset: 0,
        }
    }
}

fn char_after(content: &TextBoxContent, cursor: TextCursor) -> Option<char> {
    let block = content.blocks.get(cursor.block)?;
    if let Some(Run::Text(run)) = block.runs.get(cursor.run) {
        run.text.chars().nth(cursor.offset)
    } else {
        None
    }
}

fn char_before(content: &TextBoxContent, cursor: TextCursor) -> Option<char> {
    let block = content.blocks.get(cursor.block)?;
    if cursor.offset > 0 {
        if let Some(Run::Text(run)) = block.runs.get(cursor.run) {
            return run.text.chars().nth(cursor.offset - 1);
        }
    }
    None
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn units_between(content: &TextBoxContent, start: TextCursor, end: TextCursor) -> usize {
    let mut total = 0;
    for block_index in start.block..=end.block {
        let Some(block) = content.blocks.get(block_index) else {
            continue;
        };
        let run_start = if block_index == start.block {
            start.run
        } else {
            0
        };
        let run_end = if block_index == end.block {
            end.run + 1
        } else {
            block.runs.len()
        };
        for (run_index, run) in block
            .runs
            .iter()
            .enumerate()
            .take(run_end.min(block.runs.len()))
            .skip(run_start)
        {
            let len = run_len(run);
            let from = if block_index == start.block && run_index == start.run {
                start.offset.min(len)
            } else {
                0
            };
            let to = if block_index == end.block && run_index == end.run {
                end.offset.min(len)
            } else {
                len
            };
            total += to.saturating_sub(from);
        }
        if block_index > start.block {
            total += 1;
        }
    }
    total
}

fn normalize_content(content: &mut TextBoxContent) {
    if content.blocks.is_empty() {
        content.blocks.push(TextBlock::default());
    }
    for block in &mut content.blocks {
        let runs = std::mem::take(&mut block.runs);
        let mut normalized: Vec<Run> = Vec::with_capacity(runs.len());
        for run in runs {
            match run {
                Run::Text(text) => {
                    if text.text.is_empty() {
                        continue;
                    }
                    if let Some(Run::Text(previous)) = normalized.last_mut() {
                        if previous.style == text.style {
                            previous.text.push_str(&text.text);
                            continue;
                        }
                    }
                    normalized.push(Run::Text(text));
                }
                Run::Math(math) => normalized.push(Run::Math(math)),
            }
        }
        block.runs = normalized;
    }
}

fn content_has_visible_content(content: &TextBoxContent) -> bool {
    content.blocks.iter().any(|block| {
        block.runs.iter().any(|run| match run {
            Run::Text(text) => !text.text.trim().is_empty(),
            Run::Math(_) => true,
        })
    })
}

fn merge_styles(base: &RunStyle, delta: &RunStyle) -> RunStyle {
    RunStyle {
        family: delta.family.clone().or_else(|| base.family.clone()),
        size_pt: delta.size_pt.or(base.size_pt),
        bold: delta.bold.or(base.bold),
        italic: delta.italic.or(base.italic),
        underline: delta.underline.or(base.underline),
        color: delta.color.clone().or_else(|| base.color.clone()),
        baseline: delta.baseline.clone().or_else(|| base.baseline.clone()),
    }
}

fn slice_content(content: &TextBoxContent, start: TextCursor, end: TextCursor) -> TextBoxContent {
    let mut blocks = Vec::new();
    for block_index in start.block..=end.block {
        let Some(block) = content.blocks.get(block_index) else {
            continue;
        };
        let mut runs = Vec::new();
        for (run_index, run) in block.runs.iter().enumerate() {
            let inside = (block_index > start.block || run_index >= start.run)
                && (block_index < end.block || run_index <= end.run);
            if !inside {
                continue;
            }
            match run {
                Run::Text(text_run) => {
                    let len = text_run.text.chars().count();
                    let from = if block_index == start.block && run_index == start.run {
                        start.offset.min(len)
                    } else {
                        0
                    };
                    let to = if block_index == end.block && run_index == end.run {
                        end.offset.min(len)
                    } else {
                        len
                    };
                    if from < to {
                        let byte_from = char_byte(&text_run.text, from);
                        let byte_to = char_byte(&text_run.text, to);
                        runs.push(Run::Text(TextRun {
                            text: text_run.text[byte_from..byte_to].to_string(),
                            style: text_run.style.clone(),
                        }));
                    }
                }
                Run::Math(math_run) => {
                    let include = if block_index == start.block && run_index == start.run {
                        start.offset == 0
                    } else if block_index == end.block && run_index == end.run {
                        end.offset == 1
                    } else {
                        true
                    };
                    if include {
                        runs.push(Run::Math(math_run.clone()));
                    }
                }
            }
        }
        blocks.push(TextBlock {
            runs,
            align: block.align.clone(),
            line_spacing: block.line_spacing,
        });
    }
    TextBoxContent {
        blocks,
        default_style: content.default_style.clone(),
        padding_pt: content.padding_pt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_state::EditorState;
    use skrivelio_core::geometry::Rect;
    use skrivelio_core::model::Object;
    use skrivelio_core::Project;

    fn session(content: TextBoxContent) -> TextEditSession {
        let object = TextBoxObject::new("t", Rect::new(10.0, 10.0, 300.0, 80.0), content);
        TextEditSession::from_object("p".to_string(), 0, object)
    }

    fn text_session(text: &str) -> TextEditSession {
        session(TextBoxContent::default().with_text(text))
    }

    fn plain(session: &TextEditSession) -> String {
        session.working.content.plain_text()
    }

    #[test]
    fn insert_text_utf8_and_dead_keys() {
        let mut session = text_session("Hallo");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 5,
        };
        session.insert_text("ä");
        session.insert_text("ü");
        session.insert_text("é");
        assert_eq!(plain(&session), "Halloäüé");
        assert!(session.dirty);
        assert_eq!(session.cursor.offset, 1);
        assert_eq!(
            session.working.content.blocks[0].runs.len(),
            4,
            "each typed character keeps its inserted run"
        );
    }

    #[test]
    fn in_session_undo_redo_does_not_touch_document_undo() {
        let project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        let mut session = TextEditSession::new_auto_box(
            page_id,
            Point::new(20.0, 40.0),
            520.0,
            RunStyle::default(),
            4.0,
            0,
        );
        let object_id = session.object_id.clone();
        session.insert_text("hello");
        session.insert_text(" world");
        assert_eq!(plain(&session), "hello world");
        assert!(session.undo());
        assert_eq!(plain(&session), "hello");
        assert!(session.redo());
        assert_eq!(plain(&session), "hello world");

        let mut state = EditorState::new(project);
        assert_eq!(state.undo.len(), 0, "document history is untouched");
        let command = session.into_commit_command().expect("session commits");
        assert_eq!(state.undo.len(), 0, "commit is still a pending command");
        assert!(state.execute_command(command, None).unwrap());
        assert_eq!(state.undo.len(), 1);
        match state.object(&object_id).unwrap() {
            Object::TextBox(text) => assert_eq!(text.content.plain_text(), "hello world"),
            _ => panic!("expected text box"),
        }
    }

    #[test]
    fn in_session_undo_of_existing_box_never_removes_document_object() {
        let object = TextBoxObject::new(
            "box",
            Rect::new(50.0, 20.0, 200.0, 60.0),
            TextBoxContent::default().with_text("hello"),
        );
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        project.document.pages.get_mut(&page_id).unwrap().objects =
            vec![Object::TextBox(object.clone())];
        let mut state = EditorState::new(project);
        let mut session = TextEditSession::from_object(page_id, 0, object);
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 5,
        };
        session.insert_text(" world");
        assert!(session.undo());
        assert_eq!(plain(&session), "hello");
        assert!(
            state.object("box").is_some(),
            "in-session undo must not remove the document textbox"
        );
        assert_eq!(state.undo.len(), 0);
        assert!(session.redo());
        let command = session.into_commit_command().expect("commit edited box");
        assert!(state.execute_command(command, None).unwrap());
        match state.object("box").unwrap() {
            Object::TextBox(text) => assert_eq!(text.content.plain_text(), "hello world"),
            _ => panic!("expected text box"),
        }
    }

    #[test]
    fn newline_splits_and_backspace_merges() {
        let mut session = text_session("Hello World");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 5,
        };
        session.insert_newline();
        assert_eq!(session.working.content.blocks.len(), 2);
        assert_eq!(session.cursor.block, 1);
        assert_eq!(plain(&session), "Hello\n World");
        session.backspace();
        assert_eq!(session.working.content.blocks.len(), 1);
        assert_eq!(plain(&session), "Hello World");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 5,
        };
        session.delete();
        assert_eq!(plain(&session), "HelloWorld");
    }

    #[test]
    fn insert_delete_and_replace_inline_math() {
        let mut session = text_session("A B");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 2,
        };
        assert!(session.insert_math(r"\sum x", false));
        assert!(plain(&session).contains(r"$\sum x$"));
        let (block, run) = (0, 1);
        assert!(session.replace_math(block, run, r"\int y", false));
        assert!(plain(&session).contains(r"$\int y$"));
        session.cursor = TextCursor {
            block,
            run,
            offset: 1,
        };
        session.backspace();
        assert!(!plain(&session).contains("$"));
        assert_eq!(plain(&session), "A B");
    }

    #[test]
    fn formatting_splits_and_normalizes_runs() {
        let mut session = text_session("abcdef");
        session.anchor = Some(TextCursor {
            block: 0,
            run: 0,
            offset: 2,
        });
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 4,
        };
        session.toggle_bold();
        let block = &session.working.content.blocks[0];
        assert_eq!(block.runs.len(), 3);
        match &block.runs[1] {
            Run::Text(text) => {
                assert_eq!(text.text, "cd");
                assert_eq!(text.style.bold, Some(true));
            }
            _ => panic!("expected text"),
        }
        session.toggle_italic();
        session.set_baseline("sub");
        session.set_font_size(14.0);
        session.set_font_family("DejaVu Sans");
        session.set_text_color("#ff0000");
        for run in &session.working.content.blocks[0].runs {
            if let Run::Text(text) = run {
                if text.text == "cd" {
                    assert_eq!(text.style.italic, Some(true));
                    assert_eq!(text.style.baseline.as_deref(), Some("sub"));
                    assert_eq!(text.style.size_pt, Some(14.0));
                    assert_eq!(text.style.family.as_deref(), Some("DejaVu Sans"));
                    assert_eq!(text.style.color.as_deref(), Some("#ff0000"));
                }
            }
        }
        session.set_block_align("center");
        assert_eq!(session.working.content.blocks[0].align, "center");
        session.set_line_spacing(1.4);
        assert!((session.working.content.blocks[0].line_spacing - 1.4).abs() <= 1e-9);
        session.working.content.validate().unwrap();
    }

    #[test]
    fn clipboard_round_trip_preserves_math_and_styles() {
        let mut session = text_session("Hello");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 5,
        };
        assert!(session.insert_math(r"\alpha", false));
        session.anchor = Some(TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        });
        session.cursor = TextCursor {
            block: 0,
            run: 1,
            offset: 1,
        };
        let (payload, plain_text) = session.copy_selection().unwrap();
        assert!(plain_text.contains("Hello"));
        let mut other = text_session("");
        assert!(other.paste_canonical(&payload));
        assert!(plain(&other).contains("Hello"));
        assert!(plain(&other).contains(r"$\alpha$"));
        other.working.content.validate().unwrap();
    }

    #[test]
    fn clipboard_preserves_styled_text_and_math_runs() {
        let bold = RunStyle {
            bold: Some(true),
            ..RunStyle::default()
        };
        let italic = RunStyle {
            italic: Some(true),
            color: Some("#ff0000".to_string()),
            ..RunStyle::default()
        };
        let content = TextBoxContent {
            blocks: vec![TextBlock {
                runs: vec![
                    Run::Text(TextRun {
                        text: "Bold".to_string(),
                        style: bold.clone(),
                    }),
                    Run::Math(MathRun {
                        tex: r"\frac{a}{b}".to_string(),
                        display: false,
                        style: RunStyle::default(),
                    }),
                    Run::Text(TextRun {
                        text: "Italic".to_string(),
                        style: italic.clone(),
                    }),
                ],
                ..TextBlock::default()
            }],
            ..TextBoxContent::default()
        };
        let mut session = session(content);
        session.select_all();
        let (payload, _plain) = session.copy_selection().unwrap();
        let mut target = text_session("");
        assert!(target.paste_canonical(&payload));
        let runs = &target.working.content.blocks[0].runs;
        assert_eq!(runs.len(), 3);
        match &runs[0] {
            Run::Text(text) => {
                assert_eq!(text.text, "Bold");
                assert_eq!(text.style.bold, Some(true));
            }
            _ => panic!("expected bold text run"),
        }
        assert!(matches!(&runs[1], Run::Math(math) if math.tex == r"\frac{a}{b}"));
        match &runs[2] {
            Run::Text(text) => {
                assert_eq!(text.text, "Italic");
                assert_eq!(text.style.italic, Some(true));
                assert_eq!(text.style.color.as_deref(), Some("#ff0000"));
            }
            _ => panic!("expected italic text run"),
        }
        target.working.content.validate().unwrap();
    }

    #[test]
    fn paste_plain_text_respects_newlines() {
        let mut session = text_session("");
        assert!(session.paste_plain_text("one\ntwo"));
        assert_eq!(session.working.content.blocks.len(), 2);
        assert_eq!(plain(&session), "one\ntwo");
    }

    #[test]
    fn selection_deletion_across_blocks() {
        let mut session = text_session("first second");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 6,
        };
        session.insert_newline();
        session.anchor = Some(TextCursor {
            block: 0,
            run: 0,
            offset: 2,
        });
        session.cursor = TextCursor {
            block: 1,
            run: 0,
            offset: 3,
        };
        session.delete();
        assert_eq!(plain(&session), "fiond");
    }

    #[test]
    fn navigation_and_word_movement() {
        let mut session = text_session("one two three");
        session.move_word_right(false);
        assert_eq!(session.cursor.offset, 4);
        session.move_word_left(false);
        assert_eq!(session.cursor.offset, 0);
        session.move_end(false);
        assert_eq!(session.cursor.offset, 13);
        session.move_home(false);
        assert_eq!(session.cursor.offset, 0);
        session.move_right(true);
        assert!(session.selection().is_some());
        session.select_all();
        assert_eq!(
            session.selection(),
            Some((
                TextCursor {
                    block: 0,
                    run: 0,
                    offset: 0
                },
                TextCursor {
                    block: 0,
                    run: 0,
                    offset: 13
                }
            ))
        );
    }

    #[test]
    fn commit_produces_one_command_and_empty_new_box_none() {
        let mut session = text_session("Hello");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 5,
        };
        session.insert_text("!");
        let command = session.into_commit_command().unwrap();
        assert_eq!(command.objects.len(), 1);
        assert!(command.objects[0].before.is_some());

        let empty = TextEditSession::new_box(
            "p".to_string(),
            Rect::new(0.0, 0.0, 100.0, 40.0),
            RunStyle::default(),
            4.0,
            3,
        );
        assert!(empty.into_commit_command().is_none());

        let mut new = TextEditSession::new_box(
            "p".to_string(),
            Rect::new(0.0, 0.0, 100.0, 40.0),
            RunStyle::default(),
            4.0,
            3,
        );
        new.insert_text("new");
        let command = new.into_commit_command().unwrap();
        assert!(command.objects[0].before.is_none());
        assert_eq!(
            command.objects[0].index, None,
            "new boxes append instead of relying on a stale page object count"
        );
    }

    #[test]
    fn middle_of_line_insert_wraps_without_moving_rect_x() {
        let rect = Rect::new(50.0, 20.0, 120.0, 40.0);
        let object = TextBoxObject::new(
            "wrap",
            rect,
            TextBoxContent::default().with_text("alpha beta gamma"),
        );
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        project.document.pages.get_mut(&page_id).unwrap().objects =
            vec![Object::TextBox(object.clone())];
        let mut session = TextEditSession::from_object(page_id, 0, object);
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 5,
        };
        session.insert_text(" superlongword1 superlongword2 ");
        let mut math = MathClient::new().with_script("/nonexistent");
        session.relayout(&mut math).unwrap();

        assert_eq!(
            session.working.geometry.rect.x, 50.0,
            "rect.x must not move"
        );
        let padding = session.working.content.padding_pt;
        let box_width = session.working.geometry.rect.w;
        let layout = session.layout().unwrap();
        assert!(
            layout.blocks[0].lines.len() >= 2,
            "middle-of-line insert should wrap cleanly"
        );
        let caret = layout
            .caret_rect(session.cursor)
            .expect("caret has a rectangle");
        assert!(caret.x >= padding - 1e-9, "caret drifted left: {caret:?}");
        assert!(
            caret.x <= box_width + 1e-9,
            "caret outside the box: {caret:?}"
        );

        let command = session.into_commit_command().expect("wrapped text commits");
        assert!(!command.is_noop());
        command.apply(&mut project.document).unwrap();
        let (_, object, _) = project.document.find_object("wrap").unwrap();
        match object {
            Object::TextBox(text) => {
                assert!(text.content.plain_text().contains("superlongword1"));
                assert!(text.content.plain_text().contains("superlongword2"));
            }
            _ => panic!("expected text box"),
        }
    }

    #[test]
    fn tab_inserts_four_spaces_and_survives_commit_and_serialize() {
        let object = TextBoxObject::new(
            "tab",
            Rect::new(20.0, 30.0, 200.0, 50.0),
            TextBoxContent::default(),
        );
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        project.document.pages.get_mut(&page_id).unwrap().objects =
            vec![Object::TextBox(object.clone())];
        let mut session = TextEditSession::from_object(page_id, 0, object);
        session.insert_text("    ");
        assert_eq!(session.cursor.offset, 4, "tab advances by four columns");
        assert_eq!(plain(&session), "    ");

        let command = session.into_commit_command().expect("tab text commits");
        command.apply(&mut project.document).unwrap();
        let (_, object, _) = project.document.find_object("tab").unwrap();
        match object {
            Object::TextBox(text) => assert_eq!(text.content.plain_text(), "    "),
            _ => panic!("expected text box"),
        }

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tab.skrivelio");
        project.save(Some(&path), None, false).unwrap();
        let loaded = Project::load(&path).unwrap();
        let (_, loaded_object, _) = loaded.document.find_object("tab").unwrap();
        match loaded_object {
            Object::TextBox(text) => assert_eq!(text.content.plain_text(), "    "),
            _ => panic!("expected text box"),
        }
    }

    #[test]
    fn unchanged_session_commits_none() {
        let session = text_session("unchanged");
        assert!(session.into_commit_command().is_none());
    }

    fn auto_session(page_width: f64) -> TextEditSession {
        TextEditSession::new_auto_box(
            "p".to_string(),
            Point::new(20.0, 40.0),
            page_width,
            RunStyle::default(),
            4.0,
            0,
        )
    }

    #[test]
    fn auto_width_starts_small_and_grows_and_shrinks() {
        let mut session = auto_session(595.0);
        let initial = session.working.geometry.rect.w;
        assert!(initial <= 36.0, "new box should start small: {initial}");
        session.insert_text("Hello world");
        let grown = session.working.geometry.rect.w;
        assert!(grown > initial, "typing should grow width");
        assert!(grown < session.max_width_pt);
        for _ in 0..5 {
            session.backspace();
        }
        assert!(
            session.working.geometry.rect.w < grown,
            "backspace should shrink auto-width"
        );
    }

    #[test]
    fn auto_width_clamps_wraps_and_enter_grows_height() {
        let mut session = auto_session(180.0);
        let initial_height = session.working.geometry.rect.h;
        session.insert_text(&"word ".repeat(30));
        assert!(
            (session.working.geometry.rect.w - session.max_width_pt).abs() < 1e-6,
            "width should clamp at max_width_pt"
        );
        let wrapped_height = session.working.geometry.rect.h;
        assert!(
            wrapped_height > initial_height,
            "wrapped text must grow height"
        );
        session.insert_newline();
        assert!(
            session.working.geometry.rect.h > wrapped_height,
            "Enter should grow height"
        );
    }

    #[test]
    fn auto_width_inline_math_commits_a_text_box_not_equation_block() {
        let mut document = skrivelio_core::Document::with_blank_page((210.0, 297.0));
        let page_id = document.page_order[0].clone();
        let mut session = TextEditSession::new_auto_box(
            page_id.clone(),
            Point::new(20.0, 40.0),
            300.0,
            RunStyle::default(),
            4.0,
            0,
        );
        assert!(session.insert_math(r"\alpha + \beta", false));
        let command = session.into_commit_command().unwrap();
        command.apply(&mut document).unwrap();
        let objects = &document.pages[&page_id].objects;
        assert_eq!(objects.len(), 1);
        match &objects[0] {
            Object::TextBox(text) => {
                assert!(text.content.blocks[0]
                    .runs
                    .iter()
                    .any(|run| matches!(run, Run::Math(math) if math.tex == r"\alpha + \beta")));
            }
            other => panic!("expected TextBox, got {}", other.object_type()),
        }
    }

    #[test]
    fn auto_grow_height_on_newlines() {
        let mut session = TextEditSession::new_box(
            "p".to_string(),
            Rect::new(0.0, 0.0, 200.0, 30.0),
            RunStyle::default(),
            4.0,
            0,
        );
        let original_height = session.working.geometry.rect.h;
        session.insert_text("line");
        for _ in 0..8 {
            session.insert_newline();
            session.insert_text("more text");
        }
        assert!(session.working.geometry.rect.h > original_height);
    }

    #[test]
    fn pointer_selection_and_math_hit() {
        let mut session = text_session("Hello World");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 5,
        };
        session.insert_math(r"\pi", false);
        let script = skrivelio_math::default_script_path();
        if !script.exists() {
            return;
        }
        let mut math = MathClient::new().with_script(script);
        session.relayout(&mut math).unwrap();
        let (point, hit) = {
            let layout = session.layout().unwrap();
            let atom = &layout.math_atoms[0];
            let point = Point::new(
                atom.x_pt + layout.padding_pt,
                atom.baseline_pt + layout.padding_pt,
            );
            let hit = layout
                .text_char_center(0, 0, 1)
                .map(|(x, y)| Point::new(x + layout.padding_pt, y + layout.padding_pt))
                .unwrap();
            (point, hit)
        };
        assert_eq!(
            session.pointer_down(point, false, 2),
            Some(PointerAction::EditMath(0, 1))
        );
        assert!(session.pointer_down(hit, false, 1).is_some());
        session.pointer_drag(Point::new(hit.x + 20.0, hit.y));
        assert!(session.selection().is_some());
    }

    #[test]
    fn backspace_across_run_boundary_keeps_caret_after_text() {
        let content = TextBoxContent {
            blocks: vec![TextBlock {
                runs: vec![
                    Run::Text(TextRun {
                        text: "abc".to_string(),
                        style: RunStyle {
                            bold: Some(true),
                            ..RunStyle::default()
                        },
                    }),
                    Run::Text(TextRun {
                        text: "def".to_string(),
                        ..TextRun::default()
                    }),
                ],
                ..TextBlock::default()
            }],
            ..TextBoxContent::default()
        };
        let mut session = session(content);
        session.cursor = TextCursor {
            block: 0,
            run: 1,
            offset: 0,
        };
        session.backspace();
        assert_eq!(plain(&session), "abdef");
        assert_eq!(
            session.cursor,
            TextCursor {
                block: 0,
                run: 0,
                offset: 2,
            }
        );
    }

    #[test]
    fn no_op_deletion_keeps_session_unchanged() {
        let mut session = text_session("abc");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 0,
        };
        session.backspace();
        assert!(!session.dirty);
        assert!(session.into_commit_command().is_none());

        let mut session = text_session("abc");
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 3,
        };
        session.delete();
        assert!(!session.dirty);
        assert!(session.into_commit_command().is_none());
    }

    #[test]
    fn commit_undo_redo_restores_original_text_box() {
        let mut document = skrivelio_core::Document::with_blank_page((210.0, 297.0));
        let page_id = document.page_order[0].clone();
        let original = TextBoxObject::new(
            "t",
            Rect::new(10.0, 10.0, 300.0, 80.0),
            TextBoxContent::default().with_text("before"),
        );
        document
            .pages
            .get_mut(&page_id)
            .unwrap()
            .objects
            .push(Object::TextBox(original.clone()));
        let mut session = TextEditSession::from_object(page_id.clone(), 0, original.clone());
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 6,
        };
        session.insert_text("!");
        let command = session.into_commit_command().unwrap();
        let mut undo = skrivelio_core::commands::UndoStack::default();
        assert!(undo.do_command(command, &mut document, None, None).unwrap());
        let edited = document.pages[&page_id].objects[0].clone();
        assert!(matches!(
            &edited,
            Object::TextBox(text) if text.content.plain_text().ends_with('!')
        ));
        assert!(undo.undo(&mut document).unwrap());
        assert_eq!(
            document.pages[&page_id].objects[0],
            Object::TextBox(original.clone())
        );
        assert!(undo.redo(&mut document).unwrap());
        assert_eq!(document.pages[&page_id].objects[0], edited);
    }

    fn commit_multiline(
        mut session: TextEditSession,
        mut state: EditorState,
        object_id: &str,
    ) -> (Object, f64, Project) {
        let mut math = MathClient::new().with_script("/nonexistent");
        session.relayout(&mut math).unwrap();
        let layout_height = session.layout().unwrap().content_height_pt();
        let command = session.into_commit_command().expect("multiline commit");
        assert!(state
            .execute_command(command, None)
            .expect("commit applies"));
        state
            .project
            .document
            .validate(None)
            .expect("document validates");
        let (_, object, _) = state
            .project
            .document
            .find_object(object_id)
            .expect("committed object");
        (object.clone(), layout_height, state.project)
    }

    #[test]
    fn new_and_existing_multiline_commits_save_and_reload() {
        let project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        let mut new_session = TextEditSession::new_auto_box(
            page_id.clone(),
            Point::new(20.0, 40.0),
            520.0,
            RunStyle::default(),
            4.0,
            0,
        );
        let new_id = new_session.object_id.clone();
        new_session.insert_text("line 1");
        new_session.insert_newline();
        new_session.insert_text("line 2");
        let state = EditorState::new(project.clone());
        let (object, layout_height, mut saved_project) =
            commit_multiline(new_session, state, &new_id);
        match &object {
            Object::TextBox(text) => {
                assert_eq!(text.content.plain_text(), "line 1\nline 2");
                assert!(text.geometry.rect.h + 1e-3 >= layout_height);
            }
            _ => panic!("expected text box"),
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multiline.skrivelio");
        saved_project.save(Some(&path), None, false).unwrap();
        let loaded = Project::load(&path).unwrap();
        let (_, loaded_object, _) = loaded.document.find_object(&new_id).unwrap();
        assert_eq!(loaded_object, &object);

        let existing = TextBoxObject::new(
            "existing",
            Rect::new(30.0, 50.0, 300.0, 60.0),
            TextBoxContent::default().with_text("first"),
        );
        let mut existing_project = Project::new((210.0, 297.0));
        let existing_page = existing_project.document.page_order[0].clone();
        existing_project
            .document
            .pages
            .get_mut(&existing_page)
            .unwrap()
            .objects
            .push(Object::TextBox(existing.clone()));
        let mut existing_session = TextEditSession::from_object(existing_page, 0, existing);
        existing_session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: "first".chars().count(),
        };
        existing_session.insert_newline();
        existing_session.insert_text("second");
        let state = EditorState::new(existing_project);
        let (object, layout_height, mut saved_project) =
            commit_multiline(existing_session, state, "existing");
        match &object {
            Object::TextBox(text) => {
                assert_eq!(text.content.plain_text(), "first\nsecond");
                assert!(text.geometry.rect.h + 1e-3 >= layout_height);
            }
            _ => panic!("expected text box"),
        }
        let path = dir.path().join("existing.skrivelio");
        saved_project.save(Some(&path), None, false).unwrap();
        let loaded = Project::load(&path).unwrap();
        assert_eq!(loaded.document.find_object("existing").unwrap().1, &object);
    }

    #[test]
    fn trailing_newline_and_crlf_input_commit() {
        let mut document = skrivelio_core::Document::with_blank_page((210.0, 297.0));
        let page_id = document.page_order[0].clone();
        let mut trailing = TextEditSession::new_auto_box(
            page_id.clone(),
            Point::new(20.0, 40.0),
            500.0,
            RunStyle::default(),
            4.0,
            0,
        );
        trailing.insert_text("line1");
        trailing.insert_newline();
        let command = trailing
            .into_commit_command()
            .expect("trailing newline commits");
        command.apply(&mut document).unwrap();
        let objects = &document.pages[&page_id].objects;
        match &objects[0] {
            Object::TextBox(text) => {
                assert_eq!(text.content.blocks.len(), 2);
                assert_eq!(text.content.plain_text(), "line1\n");
            }
            _ => panic!("expected text box"),
        }

        let mut crlf = text_session("");
        crlf.insert_text("a\r\nb");
        assert_eq!(plain(&crlf), "a\nb");
        assert_eq!(crlf.working.content.blocks.len(), 2);
        assert!(crlf.into_commit_command().is_some());
    }

    #[test]
    fn document_object_unchanged_during_session() {
        let object = TextBoxObject::new(
            "t",
            Rect::new(10.0, 10.0, 300.0, 80.0),
            TextBoxContent::default().with_text("original"),
        );
        let original = Object::TextBox(object.clone());
        let mut session = TextEditSession::from_object("p".to_string(), 0, object);
        session.insert_text("changed");
        assert_eq!(
            original,
            Object::TextBox(session.original.as_ref().unwrap().object.clone())
        );
    }

    #[test]
    fn cancel_is_just_dropping_session() {
        let mut session = text_session("original");
        session.insert_text("changed");
        drop(session);
    }

    #[test]
    fn double_click_edit_then_outside_click_with_motion_keeps_position_and_text() {
        use crate::tools::{Modifiers, SelectController};

        let rect = Rect::new(40.0, 50.0, 200.0, 80.0);
        let object = TextBoxObject::new("box", rect, TextBoxContent::default().with_text("hello"));
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        project.document.pages.get_mut(&page_id).unwrap().objects =
            vec![Object::TextBox(object.clone())];
        let mut state = EditorState::new(project);
        let mut select = SelectController::new();

        // First click of the double-click starts a Move gesture on the existing box.
        select.press(
            &mut state,
            Point::new(60.0, 60.0),
            Point::new(60.0, 60.0),
            1.0,
            Modifiers::default(),
        );
        assert!(select.is_active());
        // start_text_existing() now cancels that stale gesture before opening the session.
        select.cancel(&mut state);

        let mut session = TextEditSession::from_object(page_id.clone(), 0, object);
        session.cursor = TextCursor {
            block: 0,
            run: 0,
            offset: 5,
        };
        session.insert_text(" world");
        let command = session.into_commit_command().expect("edited box commits");
        assert!(state.execute_command(command, None).unwrap());

        // Clicking outside with a slight pointer motion must not feed a stale Move/release.
        select.move_to(Point::new(90.0, 90.0), 1.0, Modifiers::default());
        select
            .release(
                &mut state,
                Point::new(90.0, 90.0),
                1.0,
                Modifiers::default(),
            )
            .unwrap();

        let committed = state.object("box").expect("text box still exists");
        assert_eq!(committed.bounds().as_tuple(), rect.as_tuple());
        match committed {
            Object::TextBox(text) => {
                assert_eq!(text.content.plain_text(), "hello world");
            }
            _ => panic!("expected text box"),
        }
    }

    #[test]
    fn new_textbox_two_lines_survives_stale_index_and_outside_click() {
        use crate::tools::{Modifiers, SelectController};

        let project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        let mut state = EditorState::new(project);
        // The deliberately stale count must not make the insertion fail.
        let mut session = TextEditSession::new_auto_box(
            page_id.clone(),
            Point::new(40.0, 50.0),
            595.0,
            RunStyle::default(),
            4.0,
            0,
        );
        let object_id = session.object_id.clone();
        session.insert_text("line 1");
        session.insert_newline();
        session.insert_text("line 2");
        let expected = session.working.geometry.rect;

        // Objects appearing while the session is open used to invalidate the saved index.
        if let Some(page) = state.project.document.pages.get_mut(&page_id) {
            page.objects
                .push(Object::rect("late-a", Rect::new(0.0, 0.0, 10.0, 10.0)));
            page.objects
                .push(Object::rect("late-b", Rect::new(20.0, 0.0, 10.0, 10.0)));
        }

        let command = session.into_commit_command().expect("new box commits");
        assert_eq!(
            command.objects[0].index, None,
            "new boxes append instead of using a stale index"
        );
        assert!(state.execute_command(command, None).unwrap());

        // An outside click with motion must leave the fresh box exactly where it was created.
        let mut select = SelectController::new();
        select.move_to(Point::new(100.0, 100.0), 1.0, Modifiers::default());
        select
            .release(
                &mut state,
                Point::new(100.0, 100.0),
                1.0,
                Modifiers::default(),
            )
            .unwrap();

        let page = state.project.document.pages.get(&page_id).unwrap();
        let object = page
            .objects
            .iter()
            .find(|object| object.id() == object_id)
            .expect("new text box exists in the document");
        assert_eq!(object.bounds().x, expected.x);
        assert_eq!(object.bounds().y, expected.y);
        match object {
            Object::TextBox(text) => {
                assert_eq!(text.content.plain_text(), "line 1\nline 2");
            }
            _ => panic!("expected text box"),
        }
    }
}
