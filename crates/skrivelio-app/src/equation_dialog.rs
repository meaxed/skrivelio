//! Equation block creation/editing: pure draft state plus a GTK table dialog with live preview.

use crate::canvas;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use skrivelio_core::commands::{Command, ObjectSnapshot};
use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::model::{EquationBlockObject, EquationRow};
use skrivelio_core::serialize::object_to_dict;
use skrivelio_render::equation_render::{paint_equation, EquationLayout};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const MIN_COLUMNS: usize = 3;

/// Pure equation-editor draft state (headless-testable).
pub struct EquationEditorState {
    /// Page containing the block.
    pub page_id: String,
    /// Working block.
    pub block: EquationBlockObject,
    /// True for a newly created block.
    pub is_new: bool,
    original: Option<EquationBlockObject>,
    existing_index: Option<usize>,
    page_object_count: usize,
}

impl EquationEditorState {
    /// Create a new default block.
    #[must_use]
    pub fn new_box(page_id: String, rect: Rect, page_object_count: usize) -> Self {
        let block = EquationBlockObject::new(
            skrivelio_core::ids::new_id(),
            rect,
            vec![EquationRow::new(vec![String::new(); MIN_COLUMNS], "")],
        );
        Self {
            page_id,
            block,
            is_new: true,
            original: None,
            existing_index: None,
            page_object_count,
        }
    }

    /// Edit an existing block.
    #[must_use]
    pub fn from_block(page_id: String, index: usize, block: EquationBlockObject) -> Self {
        Self {
            page_id,
            block: block.clone(),
            is_new: false,
            original: Some(block),
            existing_index: Some(index),
            page_object_count: 0,
        }
    }

    /// Number of columns (at least one).
    #[must_use]
    pub fn columns(&self) -> usize {
        skrivelio_core::equations::column_count(&self.block.rows).max(1)
    }

    /// Ensure all rows have exactly `columns` cells.
    pub fn pad_rows(&mut self) {
        let columns = self.columns();
        if self.block.rows.is_empty() {
            self.block
                .rows
                .push(EquationRow::new(vec![String::new(); columns], ""));
        }
        for row in &mut self.block.rows {
            row.cells.resize(columns, String::new());
        }
    }

    /// Add a row.
    pub fn add_row(&mut self) {
        let columns = self.columns();
        self.block
            .rows
            .push(EquationRow::new(vec![String::new(); columns], ""));
    }

    /// Remove the row at `index` (the last row is never removed).
    pub fn remove_row(&mut self, index: usize) {
        if self.block.rows.len() > 1 && index < self.block.rows.len() {
            self.block.rows.remove(index);
        }
    }

    /// Add a column.
    pub fn add_column(&mut self) {
        self.pad_rows();
        for row in &mut self.block.rows {
            row.cells.push(String::new());
        }
        self.block.column_align.push("left".to_string());
    }

    /// Remove the last column (never below one).
    pub fn remove_column(&mut self) {
        let columns = self.columns();
        if columns <= 1 {
            return;
        }
        for row in &mut self.block.rows {
            row.cells.truncate(columns - 1);
        }
        self.block.column_align.truncate(columns - 1);
    }

    /// Set one cell.
    pub fn set_cell(&mut self, row: usize, column: usize, text: String) {
        self.pad_rows();
        if let Some(equation_row) = self.block.rows.get_mut(row) {
            if column >= equation_row.cells.len() {
                equation_row.cells.resize(column + 1, String::new());
            }
            equation_row.cells[column] = text;
        }
    }

    /// Set one row tag.
    pub fn set_tag(&mut self, row: usize, text: String) {
        self.pad_rows();
        if let Some(equation_row) = self.block.rows.get_mut(row) {
            equation_row.tag = text;
        }
    }

    /// Set per-column alignment.
    pub fn set_column_align(&mut self, column: usize, align: &str) {
        while self.block.column_align.len() <= column {
            self.block.column_align.push("left".to_string());
        }
        self.block.column_align[column] = align.to_string();
    }

    /// Set font size.
    pub fn set_font_size(&mut self, size_pt: f64) {
        self.block.font_size_pt = size_pt.clamp(4.0, 72.0);
    }

    /// Configure auto-numbering.
    pub fn set_numbering(&mut self, enabled: bool, start: i64, format: String) {
        self.block.numbering.enabled = enabled;
        self.block.numbering.start = start.max(0);
        self.block.numbering.format = format;
    }

    /// Build exactly one add/edit command.
    #[must_use]
    pub fn into_command(mut self) -> Option<Command> {
        self.pad_rows();
        self.block.validate().ok()?;
        let after = object_to_dict(&skrivelio_core::model::Object::EquationBlock(
            self.block.clone(),
        ))
        .ok()?;
        let (before, index) = if let Some(original) = &self.original {
            (
                Some(
                    object_to_dict(&skrivelio_core::model::Object::EquationBlock(
                        original.clone(),
                    ))
                    .ok()?,
                ),
                self.existing_index,
            )
        } else {
            (None, Some(self.page_object_count))
        };
        Some(Command {
            label: if self.is_new {
                "Add equation".to_string()
            } else {
                "Edit equation".to_string()
            },
            objects: vec![ObjectSnapshot {
                page_id: self.page_id,
                object_id: self.block.id.clone(),
                before,
                after: Some(after),
                index,
            }],
            ..Command::default()
        })
    }
}

struct RowWidgets {
    cells: Vec<gtk4::Entry>,
    tag: gtk4::Entry,
}

/// Open the equation editor for a new or existing block.
pub fn open(
    parent: &gtk4::ApplicationWindow,
    state: &Rc<RefCell<canvas::Canvas>>,
    draft: EquationEditorState,
) {
    let draft = Rc::new(RefCell::new(draft));
    let window = gtk4::Window::builder()
        .title("Equation block")
        .transient_for(parent)
        .modal(true)
        .default_width(820)
        .default_height(620)
        .build();

    let grid = gtk4::Grid::new();
    grid.set_row_spacing(5);
    grid.set_column_spacing(6);
    let grid_scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&grid)
        .build();

    let rows: Rc<RefCell<Vec<RowWidgets>>> = Rc::new(RefCell::new(Vec::new()));
    let aligns: Rc<RefCell<Vec<gtk4::DropDown>>> = Rc::new(RefCell::new(Vec::new()));
    let font_spin = Rc::new(gtk4::SpinButton::with_range(4.0, 72.0, 1.0));
    let numbering_check = Rc::new(gtk4::CheckButton::with_label("Auto-number"));
    let start_spin = Rc::new(gtk4::SpinButton::with_range(0.0, 9999.0, 1.0));
    let format_entry = Rc::new(gtk4::Entry::new());
    format_entry.set_width_chars(8);
    let error_label = gtk4::Label::new(None);
    error_label.set_xalign(0.0);
    error_label.set_wrap(true);

    let preview = gtk4::DrawingArea::new();
    preview.set_vexpand(true);
    preview.set_content_height(180);

    let state_for_preview = Rc::clone(state);
    let layout_store: Rc<RefCell<Option<EquationLayout>>> = Rc::new(RefCell::new(None));
    let generation = Rc::new(Cell::new(0_u64));
    let rows_for_preview = Rc::clone(&rows);
    let aligns_for_preview = Rc::clone(&aligns);
    let font_for_preview = font_spin.clone();
    let check_for_preview = numbering_check.clone();
    let start_for_preview = start_spin.clone();
    let format_for_preview = format_entry.clone();
    let draft_for_preview = Rc::clone(&draft);
    let layout_for_preview = Rc::clone(&layout_store);
    let error_for_preview = error_label.clone();
    let preview_for_preview = preview.clone();
    let state_for_preview = Rc::clone(&state_for_preview);
    let generation_for_preview = Rc::clone(&generation);
    let schedule_preview = {
        Rc::new(move || {
            let next = generation_for_preview.get().wrapping_add(1);
            generation_for_preview.set(next);
            let rows = Rc::clone(&rows_for_preview);
            let aligns = Rc::clone(&aligns_for_preview);
            let font = font_for_preview.clone();
            let check = check_for_preview.clone();
            let start = start_for_preview.clone();
            let format = format_for_preview.clone();
            let draft = Rc::clone(&draft_for_preview);
            let layout_store = Rc::clone(&layout_for_preview);
            let error_label = error_for_preview.clone();
            let preview = preview_for_preview.clone();
            let state = Rc::clone(&state_for_preview);
            let generation = Rc::clone(&generation_for_preview);
            glib::timeout_add_local_once(Duration::from_millis(120), move || {
                if generation.get() != next {
                    return;
                }
                sync_state_from_widgets(&draft, &rows, &aligns, &font, &check, &start, &format);
                let block = draft.borrow().block.clone();
                match canvas::layout_equation_preview(&state, &block) {
                    Ok(layout) => {
                        let errors = layout
                            .cells
                            .iter()
                            .flat_map(|row| row.iter())
                            .filter_map(|cell| {
                                cell.expression.as_ref().and_then(|expression| {
                                    expression.error.as_ref().map(|error| {
                                        format!(
                                            "row {}, cell {}: {}",
                                            cell.row + 1,
                                            cell.column + 1,
                                            error
                                        )
                                    })
                                })
                            })
                            .collect::<Vec<_>>();
                        error_label.set_text(&errors.join("\n"));
                        *layout_store.borrow_mut() = Some(layout);
                    }
                    Err(error) => {
                        error_label.set_text(&error.to_string());
                        *layout_store.borrow_mut() = None;
                    }
                }
                preview.queue_draw();
            });
        })
    };

    type RebuildSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let rebuild: RebuildSlot = Rc::new(RefCell::new(None));
    {
        let draft = Rc::clone(&draft);
        let grid = grid.clone();
        let rows = Rc::clone(&rows);
        let aligns = Rc::clone(&aligns);
        let schedule_preview = Rc::clone(&schedule_preview);
        let rebuild_slot = Rc::clone(&rebuild);
        let font_widget = font_spin.clone();
        let check_widget = numbering_check.clone();
        let start_widget = start_spin.clone();
        let format_widget = format_entry.clone();
        let rebuild_fn: Rc<dyn Fn()> = Rc::new(move || {
            if !rows.borrow().is_empty() {
                sync_state_from_widgets(
                    &draft,
                    &rows,
                    &aligns,
                    &font_widget,
                    &check_widget,
                    &start_widget,
                    &format_widget,
                );
            }
            while let Some(child) = grid.first_child() {
                grid.remove(&child);
            }
            let block = draft.borrow().block.clone();
            let columns = block
                .rows
                .iter()
                .map(|row| row.cells.len())
                .max()
                .unwrap_or(1)
                .max(1);
            for column in 0..columns {
                let label = gtk4::Label::new(Some(&format!("Cell {}", column + 1)));
                grid.attach(&label, column as i32, 0, 1, 1);
            }
            grid.attach(&gtk4::Label::new(Some("Tag")), columns as i32, 0, 1, 1);
            let mut rows_widgets = Vec::new();
            for (row_index, row) in block.rows.iter().enumerate() {
                let mut cells = Vec::new();
                for column in 0..columns {
                    let entry = gtk4::Entry::new();
                    entry.set_text(row.cells.get(column).map_or("", String::as_str));
                    entry.set_hexpand(true);
                    entry.add_css_class("monospace");
                    let schedule = Rc::clone(&schedule_preview);
                    entry.connect_changed(move |_| schedule());
                    grid.attach(&entry, column as i32, (row_index + 1) as i32, 1, 1);
                    cells.push(entry);
                }
                let tag = gtk4::Entry::new();
                tag.set_text(&row.tag);
                tag.set_width_chars(8);
                let schedule = Rc::clone(&schedule_preview);
                tag.connect_changed(move |_| schedule());
                grid.attach(&tag, columns as i32, (row_index + 1) as i32, 1, 1);
                rows_widgets.push(RowWidgets { cells, tag });
            }
            *rows.borrow_mut() = rows_widgets;
            let align_row = (block.rows.len() + 1) as i32;
            grid.attach(&gtk4::Label::new(Some("Align")), 0, align_row, 1, 1);
            let mut align_widgets = Vec::new();
            for column in 0..columns {
                let dropdown = gtk4::DropDown::from_strings(&["L", "C", "R"]);
                let current = block
                    .column_align
                    .get(column)
                    .map_or("left", String::as_str);
                dropdown.set_selected(match current {
                    "center" => 1,
                    "right" => 2,
                    _ => 0,
                });
                let schedule = Rc::clone(&schedule_preview);
                dropdown.connect_selected_notify(move |_| schedule());
                grid.attach(&dropdown, (column + 1) as i32, align_row, 1, 1);
                align_widgets.push(dropdown);
            }
            *aligns.borrow_mut() = align_widgets;
            schedule_preview();
        });
        *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_fn));
        rebuild_fn();
    }

    let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let add_row = gtk4::Button::with_label("+ Row");
    let remove_row = gtk4::Button::with_label("− Row");
    let add_column = gtk4::Button::with_label("+ Col");
    let remove_column = gtk4::Button::with_label("− Col");
    controls.append(&add_row);
    controls.append(&remove_row);
    controls.append(&add_column);
    controls.append(&remove_column);
    controls.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    controls.append(&gtk4::Label::new(Some("Font")));
    controls.append(font_spin.as_ref());
    controls.append(numbering_check.as_ref());
    controls.append(&gtk4::Label::new(Some("Start")));
    controls.append(start_spin.as_ref());
    controls.append(&gtk4::Label::new(Some("Format")));
    controls.append(format_entry.as_ref());

    let ok_button = gtk4::Button::with_label("OK");
    let cancel_button = gtk4::Button::with_label("Cancel");
    let hint = gtk4::Label::new(Some("Esc cancels · Ctrl+Enter commits · cells are LaTeX"));
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    buttons.append(&hint);
    buttons.append(&cancel_button);
    buttons.append(&ok_button);

    let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    layout.set_margin_top(10);
    layout.set_margin_bottom(10);
    layout.set_margin_start(10);
    layout.set_margin_end(10);
    layout.append(&grid_scroll);
    layout.append(&controls);
    layout.append(&gtk4::Label::new(Some("Preview")));
    layout.append(&preview);
    layout.append(&error_label);
    layout.append(&buttons);
    window.set_child(Some(&layout));

    {
        let expression_layout = Rc::clone(&layout_store);
        preview.set_draw_func(move |area, cr, width, height| {
            let width = f64::from(width.max(1));
            let height = f64::from(height.max(1));
            cr.set_source_rgb(1.0, 1.0, 1.0);
            let _ = cr.paint();
            cr.set_source_rgb(0.80, 0.82, 0.85);
            cr.rectangle(0.5, 0.5, width - 1.0, height - 1.0);
            let _ = cr.stroke();
            let layout_guard = expression_layout.borrow();
            let Some(layout) = layout_guard.as_ref() else {
                return;
            };
            let margin = 14.0;
            let scale = ((width - 2.0 * margin) / layout.width.max(1.0))
                .min((height - 2.0 * margin) / layout.height.max(1.0))
                .clamp(0.01, 2.0);
            let dpr = f64::from(area.scale_factor().max(1));
            let _ = cr.save();
            cr.translate(margin, margin);
            cr.scale(scale, scale);
            paint_equation(cr, layout, Point::new(0.0, 0.0), scale * dpr, "#000000");
            let _ = cr.restore();
        });
    }

    {
        let rebuild = Rc::clone(&rebuild);
        let draft = Rc::clone(&draft);
        let rows = Rc::clone(&rows);
        let aligns = Rc::clone(&aligns);
        let font = Rc::clone(&font_spin);
        let numbering = Rc::clone(&numbering_check);
        let start = Rc::clone(&start_spin);
        let format = Rc::clone(&format_entry);
        add_row.connect_clicked(move |_| {
            sync_state_from_widgets(&draft, &rows, &aligns, &font, &numbering, &start, &format);
            draft.borrow_mut().add_row();
            if let Some(rebuild) = rebuild.borrow().as_ref() {
                rebuild();
            }
        });
    }
    {
        let rebuild = Rc::clone(&rebuild);
        let draft = Rc::clone(&draft);
        let rows = Rc::clone(&rows);
        let aligns = Rc::clone(&aligns);
        let font = Rc::clone(&font_spin);
        let numbering = Rc::clone(&numbering_check);
        let start = Rc::clone(&start_spin);
        let format = Rc::clone(&format_entry);
        remove_row.connect_clicked(move |_| {
            sync_state_from_widgets(&draft, &rows, &aligns, &font, &numbering, &start, &format);
            let current = rows.borrow().len().saturating_sub(1);
            draft.borrow_mut().remove_row(current);
            if let Some(rebuild) = rebuild.borrow().as_ref() {
                rebuild();
            }
        });
    }
    {
        let rebuild = Rc::clone(&rebuild);
        let draft = Rc::clone(&draft);
        let rows = Rc::clone(&rows);
        let aligns = Rc::clone(&aligns);
        let font = Rc::clone(&font_spin);
        let numbering = Rc::clone(&numbering_check);
        let start = Rc::clone(&start_spin);
        let format = Rc::clone(&format_entry);
        add_column.connect_clicked(move |_| {
            sync_state_from_widgets(&draft, &rows, &aligns, &font, &numbering, &start, &format);
            draft.borrow_mut().add_column();
            if let Some(rebuild) = rebuild.borrow().as_ref() {
                rebuild();
            }
        });
    }
    {
        let rebuild = Rc::clone(&rebuild);
        let draft = Rc::clone(&draft);
        let rows = Rc::clone(&rows);
        let aligns = Rc::clone(&aligns);
        let font = Rc::clone(&font_spin);
        let numbering = Rc::clone(&numbering_check);
        let start = Rc::clone(&start_spin);
        let format = Rc::clone(&format_entry);
        remove_column.connect_clicked(move |_| {
            sync_state_from_widgets(&draft, &rows, &aligns, &font, &numbering, &start, &format);
            draft.borrow_mut().remove_column();
            if let Some(rebuild) = rebuild.borrow().as_ref() {
                rebuild();
            }
        });
    }
    {
        let schedule = Rc::clone(&schedule_preview);
        font_spin.connect_value_changed(move |_| schedule());
    }
    {
        let schedule = Rc::clone(&schedule_preview);
        numbering_check.connect_toggled(move |_| schedule());
    }
    {
        let schedule = Rc::clone(&schedule_preview);
        start_spin.connect_value_changed(move |_| schedule());
    }
    {
        let schedule = Rc::clone(&schedule_preview);
        format_entry.connect_changed(move |_| schedule());
    }

    let commit = {
        let state = Rc::clone(state);
        let draft = Rc::clone(&draft);
        let window = window.clone();
        let rows = Rc::clone(&rows);
        let aligns = Rc::clone(&aligns);
        let font = font_spin.clone();
        let check = numbering_check.clone();
        let start = start_spin.clone();
        let format = format_entry.clone();
        Rc::new(move || {
            sync_state_from_widgets(&draft, &rows, &aligns, &font, &check, &start, &format);
            let draft_state = std::mem::replace(
                &mut *draft.borrow_mut(),
                EquationEditorState::new_box(
                    "placeholder".to_string(),
                    Rect::new(0.0, 0.0, 1.0, 1.0),
                    0,
                ),
            );
            canvas::commit_equation(&state, draft_state);
            window.close();
        })
    };
    {
        let commit = Rc::clone(&commit);
        ok_button.connect_clicked(move |_| commit());
    }
    {
        let window = window.clone();
        cancel_button.connect_clicked(move |_| window.close());
    }
    {
        let commit = Rc::clone(&commit);
        let key_window = window.clone();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_controller, key, _keycode, modifiers| {
            if key == gdk::Key::Escape {
                key_window.close();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Return && modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
                commit();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys);
    }

    {
        let draft = draft.borrow();
        font_spin.set_value(draft.block.font_size_pt);
        numbering_check.set_active(draft.block.numbering.enabled);
        start_spin.set_value(draft.block.numbering.start as f64);
        format_entry.set_text(&draft.block.numbering.format);
    }
    window.present();
}

fn sync_state_from_widgets(
    draft: &Rc<RefCell<EquationEditorState>>,
    rows: &Rc<RefCell<Vec<RowWidgets>>>,
    aligns: &Rc<RefCell<Vec<gtk4::DropDown>>>,
    font: &gtk4::SpinButton,
    numbering: &gtk4::CheckButton,
    start: &gtk4::SpinButton,
    format: &gtk4::Entry,
) {
    let mut draft = draft.borrow_mut();
    let rows = rows.borrow();
    let row_count = rows.len().max(1);
    draft.block.rows = vec![EquationRow::new(vec![String::new(); draft.columns()], ""); row_count];
    for (row_index, row) in rows.iter().enumerate() {
        for (column, entry) in row.cells.iter().enumerate() {
            draft.set_cell(row_index, column, entry.text().to_string());
        }
        draft.set_tag(row_index, row.tag.text().to_string());
    }
    draft.pad_rows();
    let align_count = draft.columns();
    for column in 0..align_count {
        let align = aligns
            .borrow()
            .get(column)
            .map_or("left", |dropdown| match dropdown.selected() {
                1 => "center",
                2 => "right",
                _ => "left",
            })
            .to_string();
        draft.set_column_align(column, &align);
    }
    draft.set_font_size(font.value());
    draft.set_numbering(
        numbering.is_active(),
        start.value() as i64,
        format.text().to_string(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_remove_rows_and_columns_and_numbering() {
        let mut document = skrivelio_core::Document::with_blank_page((210.0, 297.0));
        let page_id = document.page_order[0].clone();
        let mut state = EquationEditorState::new_box(page_id, Rect::new(0.0, 0.0, 400.0, 120.0), 0);
        assert_eq!(state.columns(), 3);
        state.add_row();
        assert_eq!(state.block.rows.len(), 2);
        state.add_column();
        assert_eq!(state.columns(), 4);
        assert_eq!(state.block.rows[0].cells.len(), 4);
        state.remove_column();
        assert_eq!(state.columns(), 3);
        state.remove_row(1);
        assert_eq!(state.block.rows.len(), 1);
        state.remove_row(0);
        assert_eq!(state.block.rows.len(), 1, "last row is kept");
        state.set_cell(0, 0, "x".to_string());
        state.set_tag(0, "(7)".to_string());
        state.set_numbering(true, 2, "({n})".to_string());
        assert!(state.block.numbering.enabled);
        assert_eq!(state.block.numbering.start, 2);
        let command = state.into_command().unwrap();
        assert_eq!(command.objects.len(), 1);
        assert!(command.objects[0].before.is_none());
        assert_eq!(command.objects[0].index, Some(0));

        command.apply(&mut document).unwrap();
        document.validate(None).unwrap();
    }

    #[test]
    fn existing_block_edit_records_before_snapshot() {
        let block = EquationBlockObject::new(
            "eq",
            Rect::new(0.0, 0.0, 200.0, 80.0),
            vec![EquationRow::new(vec!["x".to_string()], "(1)")],
        );
        let mut state = EquationEditorState::from_block("p".to_string(), 2, block);
        state.set_cell(0, 0, "y".to_string());
        let command = state.into_command().unwrap();
        assert_eq!(command.objects.len(), 1);
        assert!(command.objects[0].before.is_some());
        assert_eq!(command.objects[0].index, Some(2));
    }
}
