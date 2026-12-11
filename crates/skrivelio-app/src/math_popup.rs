//! Inline math popup: LaTeX entry, debounced vector preview, errors and quick snippets.

use crate::canvas;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// Whether the popup inserts a new atom or replaces an existing one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MathEditMode {
    /// Insert at the caret.
    Insert,
    /// Replace an existing inline math run.
    Replace {
        /// Block index.
        block: usize,
        /// Run index.
        run: usize,
    },
}

const PREVIEW_EM_PT: f64 = 20.0;
const SNIPPETS: &[(&str, &str)] = &[
    ("a/b", r"\frac{}{}"),
    ("√", r"\sqrt{}"),
    ("Σ", r"\sum_{}^{}"),
    ("∫", r"\int_{}^{}"),
    ("x²", "^{}"),
    ("xₙ", "_{}"),
    ("α", r"\alpha"),
    ("β", r"\beta"),
    ("π", r"\pi"),
    ("·", r"\cdot"),
    ("±", r"\pm"),
    ("≤", r"\leq"),
    ("≥", r"\geq"),
    ("≠", r"\neq"),
    ("→", r"\to"),
];

/// Open the math popup for the active text session.
pub fn open(
    parent: &gtk4::ApplicationWindow,
    state: &Rc<RefCell<canvas::Canvas>>,
    mode: MathEditMode,
) {
    if !canvas::text_session_active(state) {
        return;
    }
    let initial = match &mode {
        MathEditMode::Insert => canvas::text_selected_plain(state).unwrap_or_default(),
        MathEditMode::Replace { block, run } => {
            canvas::text_math_tex(state, *block, *run).unwrap_or_default()
        }
    };
    let window = gtk4::Window::builder()
        .title("Inline math")
        .transient_for(parent)
        .modal(true)
        .default_width(560)
        .default_height(380)
        .build();

    let entry = gtk4::Entry::new();
    entry.set_position(-1);
    entry.add_css_class("monospace");
    entry.set_placeholder_text(Some(r"LaTeX, e.g. \frac{a}{b}"));

    let preview = gtk4::DrawingArea::new();
    preview.set_vexpand(true);
    preview.set_content_height(150);
    let error_label = gtk4::Label::new(None);
    error_label.set_xalign(0.0);
    error_label.set_wrap(true);
    error_label.add_css_class("error");

    let palette = gtk4::FlowBox::new();
    palette.set_selection_mode(gtk4::SelectionMode::None);
    palette.set_max_children_per_line(8);
    palette.set_min_children_per_line(4);
    for (label, snippet) in SNIPPETS {
        let button = gtk4::Button::with_label(label);
        button.set_tooltip_text(Some(*snippet));
        let entry = entry.clone();
        let snippet = (*snippet).to_string();
        button.connect_clicked(move |_| {
            let mut text = entry.text().to_string();
            text.push_str(&snippet);
            entry.set_text(&text);
            entry.set_position(-1);
        });
        palette.insert(&button, -1);
    }

    let insert_button = gtk4::Button::with_label("Insert");
    let cancel_button = gtk4::Button::with_label("Cancel");
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    buttons.set_halign(gtk4::Align::End);
    buttons.append(&cancel_button);
    buttons.append(&insert_button);

    let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    layout.set_margin_top(10);
    layout.set_margin_bottom(10);
    layout.set_margin_start(10);
    layout.set_margin_end(10);
    layout.append(&entry);
    layout.append(&preview);
    layout.append(&error_label);
    layout.append(&palette);
    layout.append(&buttons);
    window.set_child(Some(&layout));

    let generation = Rc::new(Cell::new(0_u64));
    let expression = Rc::new(RefCell::new(None::<skrivelio_math::MathExpression>));
    let state_for_preview = Rc::clone(state);

    {
        let generation = Rc::clone(&generation);
        let expression = Rc::clone(&expression);
        let state = Rc::clone(&state_for_preview);
        let error_label = error_label.clone();
        let preview = preview.clone();
        entry.connect_changed(move |entry| {
            let next = generation.get().wrapping_add(1);
            generation.set(next);
            let text = entry.text().to_string();
            let expression = Rc::clone(&expression);
            let state = Rc::clone(&state);
            let error_label = error_label.clone();
            let preview = preview.clone();
            let timeout_generation = Rc::clone(&generation);
            glib::timeout_add_local_once(Duration::from_millis(120), move || {
                if timeout_generation.get() != next {
                    return;
                }
                if text.trim().is_empty() {
                    *expression.borrow_mut() = None;
                    error_label.set_text("");
                    preview.queue_draw();
                    return;
                }
                match canvas::render_math_preview(&state, &text, false) {
                    Ok(rendered) => {
                        let message = rendered.error.clone();
                        *expression.borrow_mut() = Some(rendered);
                        error_label.set_text(message.as_deref().unwrap_or(""));
                    }
                    Err(error) => {
                        *expression.borrow_mut() = None;
                        error_label.set_text(&error);
                    }
                }
                preview.queue_draw();
            });
        });
    }

    {
        let expression = Rc::clone(&expression);
        preview.set_draw_func(move |_area, cr, width, height| {
            let width = f64::from(width.max(1));
            let height = f64::from(height.max(1));
            cr.set_source_rgb(1.0, 1.0, 1.0);
            let _ = cr.paint();
            cr.set_source_rgb(0.75, 0.77, 0.80);
            cr.set_line_width(1.0);
            cr.rectangle(0.5, 0.5, width - 1.0, height - 1.0);
            let _ = cr.stroke();
            let Some(expression) = expression.borrow().clone() else {
                return;
            };
            let metrics = &expression.metrics;
            let expression_w = metrics.width_at(PREVIEW_EM_PT);
            let expression_h = metrics.height_at(PREVIEW_EM_PT);
            if expression_w <= 0.0 || expression_h <= 0.0 {
                return;
            }
            let available_w = (width - 24.0).max(1.0);
            let available_h = (height - 20.0).max(1.0);
            let scale = (available_w / expression_w)
                .min(available_h / expression_h)
                .min(1.5);
            let target_w = (expression_w * scale).max(1.0);
            let target_h = (expression_h * scale).max(1.0);
            let dpr = f64::from(_area.scale_factor().max(1));
            let width_px = (target_w * dpr).ceil() as u32;
            let height_px = (target_h * dpr).ceil() as u32;
            let svg = expression.colored("#000000");
            if let Ok(data) = skrivelio_math::render_svg_bgra(&svg, width_px, height_px) {
                let stride = (width_px * 4) as i32;
                if let Ok(surface) = cairo::ImageSurface::create_for_data(
                    data,
                    cairo::Format::ARgb32,
                    width_px as i32,
                    height_px as i32,
                    stride,
                ) {
                    let x = (width - target_w) / 2.0;
                    let y = (height - target_h) / 2.0;
                    let _ = cr.save();
                    cr.translate(x, y);
                    cr.scale(
                        target_w / f64::from(width_px),
                        target_h / f64::from(height_px),
                    );
                    let _ = cr.set_source_surface(&surface, 0.0, 0.0);
                    let _ = cr.paint();
                    let _ = cr.restore();
                }
            }
        });
    }

    let commit = {
        let state = Rc::clone(state);
        let mode = mode.clone();
        let entry = entry.clone();
        let window = window.clone();
        Rc::new(move || {
            let tex = entry.text().to_string();
            if tex.trim().is_empty() {
                window.close();
                return;
            }
            canvas::apply_text_math(&state, &mode, &tex);
            window.close();
        })
    };
    {
        let commit = Rc::clone(&commit);
        insert_button.connect_clicked(move |_| commit());
    }
    {
        let window = window.clone();
        cancel_button.connect_clicked(move |_| window.close());
    }
    {
        let commit = Rc::clone(&commit);
        entry.connect_activate(move |_| commit());
    }
    {
        let commit = Rc::clone(&commit);
        let key_window = window.clone();
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_controller, key, _keycode, _modifiers| match key {
            gdk::Key::Escape => {
                key_window.close();
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                commit();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        window.add_controller(keys);
    }

    // Set the text after connecting `changed` so the initial preview is scheduled too.
    entry.set_text(&initial);
    window.present();
    entry.grab_focus();
}
