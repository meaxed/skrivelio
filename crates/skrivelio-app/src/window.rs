//! Main GTK4 window, toolbar, style controls, status bar, dialogs and keyboard shortcuts.

use crate::canvas::{self, Canvas, Chrome};
use crate::crop_dialog;
use crate::editor_state::ToolKind;
use crate::export_dialog;
use crate::file_ops;
use crate::keybind_dialog;
use crate::keybinds::{ActionId, KeybindMap};
use crate::page_sidebar::PageSidebar;
use crate::properties_panel::PropertiesPanel;
use crate::recent::RecentFiles;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use skrivelio_core::Project;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// Launch the interactive desktop application.
pub fn run(initial: Option<PathBuf>) -> anyhow::Result<()> {
    let application = gtk4::Application::builder()
        .application_id("dev.skrivelio.App")
        .build();
    let initial = Rc::new(RefCell::new(initial));
    application.connect_activate(move |app| {
        let path = initial.borrow_mut().take();
        build_ui(app, path);
    });
    // The document path is handled by this app; do not let GApplication treat it as a file-open
    // request (there is no `open` signal handler).
    let status = application.run_with_args::<&str>(&[]);
    if status == glib::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err(anyhow::anyhow!("GTK application exited with {status:?}"))
    }
}

fn build_ui(app: &gtk4::Application, initial: Option<PathBuf>) {
    let keybinds = Rc::new(RefCell::new(KeybindMap::load_or_default()));
    let recent = Rc::new(RefCell::new(RecentFiles::load()));
    if let Some(display) = gdk::Display::default() {
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(include_str!("style.css"));
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    let window = gtk4::ApplicationWindow::builder()
        .application(app)
        .title("Skrivelio — Untitled")
        .default_width(1280)
        .default_height(820)
        .build();
    window.set_size_request(720, 480);

    let new_button = gtk4::Button::with_label("New (Ctrl+N)");
    new_button.set_tooltip_text(Some("New document (Ctrl+N)"));
    let open_button = gtk4::Button::with_label("Open… (Ctrl+O)");
    open_button.set_tooltip_text(Some("Open a .skrivelio or .techdoc document (Ctrl+O)"));
    let save_button = gtk4::Button::with_label("Save (Ctrl+S)");
    save_button.set_tooltip_text(Some("Save (Ctrl+S)"));
    let save_as_button = gtk4::Button::with_label("Save As… (Ctrl+Shift+S)");
    save_as_button.set_tooltip_text(Some("Save As (Ctrl+Shift+S)"));
    let image_button = gtk4::Button::with_label("Image… (Ctrl+Shift+I)");
    image_button.set_tooltip_text(Some("Import an image (Ctrl+Shift+I)"));
    let import_pdf_button = gtk4::Button::with_label("Import PDF…");
    import_pdf_button.set_tooltip_text(Some("Import every page of a PDF as a background"));
    let crop_button = gtk4::Button::with_label("Crop Selected Image…");
    crop_button.set_tooltip_text(Some("Crop the selected image"));
    let export_button = gtk4::Button::with_label("Export PDF… (Ctrl+E)");
    export_button.set_tooltip_text(Some("Export vector PDF (Ctrl+E)"));
    let properties_button = gtk4::ToggleButton::with_label("Props");
    properties_button.set_tooltip_text(Some("Show or hide the Properties panel (F10)"));
    properties_button.set_active(false);
    let pages_button = gtk4::ToggleButton::with_label("Pages");
    pages_button.set_tooltip_text(Some("Show or hide the page sidebar (F9)"));
    pages_button.set_active(true);
    let undo_button = gtk4::Button::from_icon_name("edit-undo-symbolic");
    undo_button.set_tooltip_text(Some("Undo (Ctrl+Z)"));
    undo_button.set_sensitive(false);
    let redo_button = gtk4::Button::from_icon_name("edit-redo-symbolic");
    redo_button.set_tooltip_text(Some("Redo (Ctrl+Shift+Z)"));
    redo_button.set_sensitive(false);
    let zoom_out = gtk4::Button::with_label("−");
    zoom_out.set_tooltip_text(Some("Zoom out (Ctrl+-)"));
    let zoom_button = gtk4::Button::with_label("100%");
    zoom_button.set_tooltip_text(Some("Reset zoom to 100% (Ctrl+0)"));
    let zoom_in = gtk4::Button::with_label("+");
    zoom_in.set_tooltip_text(Some("Zoom in (Ctrl++)"));
    let fit_button = gtk4::Button::with_label("Fit");
    fit_button.set_tooltip_text(Some("Fit the document width into the window"));
    let ruler_button = gtk4::ToggleButton::with_label("Ruler");
    ruler_button.set_tooltip_text(Some(
        "Toggle precision set square (G) — Ctrl+G places it once; drag a knob to rotate and resize",
    ));
    let grid_button = gtk4::ToggleButton::with_label("Grid");
    grid_button.set_tooltip_text(Some("Toggle 5 mm graph-paper grid (Shift+G)"));

    let mut tool_buttons = Vec::new();
    let mut first_tool: Option<gtk4::ToggleButton> = None;
    for tool in ToolKind::all() {
        let button = gtk4::ToggleButton::new();
        let icon = crate::tool_icons::icon(tool);
        button.set_child(Some(&icon));
        button.set_tooltip_text(Some(tool.label()));
        button.update_property(&[gtk4::accessible::Property::Label(tool.label())]);
        button.connect_toggled(move |_| icon.queue_draw());
        if let Some(first) = &first_tool {
            button.set_group(Some(first));
        } else {
            first_tool = Some(button.clone());
            button.set_active(true);
        }
        tool_buttons.push((tool, button));
    }

    let refresh_tooltips: Rc<dyn Fn()> = {
        let keybinds = Rc::clone(&keybinds);
        let tool_buttons = tool_buttons.clone();
        Rc::new(move || {
            let map = keybinds.borrow();
            for (tool, button) in &tool_buttons {
                if let Some(action) = action_for_tool(*tool) {
                    button.set_tooltip_text(Some(&format!(
                        "{} ({})",
                        action.label(),
                        map.label_for(action)
                    )));
                }
            }
        })
    };
    refresh_tooltips();

    let keybinds_button = gtk4::Button::with_label("Keybinds…");
    keybinds_button.set_tooltip_text(Some("Customise keyboard shortcuts"));

    let file_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    file_box.set_margin_top(6);
    file_box.set_margin_bottom(6);
    file_box.set_margin_start(6);
    file_box.set_margin_end(6);
    file_box.append(&new_button);
    file_box.append(&open_button);
    file_box.append(&save_button);
    file_box.append(&save_as_button);
    file_box.append(&keybinds_button);
    file_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let recent_section = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    file_box.append(&recent_section);
    file_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    file_box.append(&import_pdf_button);
    file_box.append(&export_button);
    let file_menu = gtk4::MenuButton::new();
    file_menu.set_label("File");
    let file_popover = gtk4::Popover::new();
    file_popover.set_child(Some(&file_box));
    file_menu.set_popover(Some(&file_popover));

    let insert_equation = gtk4::Button::with_label("Equation Table (Q)");
    insert_equation.set_tooltip_text(Some("Create an equation table (Q)"));
    let insert_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    insert_box.set_margin_top(6);
    insert_box.set_margin_bottom(6);
    insert_box.set_margin_start(6);
    insert_box.set_margin_end(6);
    insert_box.append(&image_button);
    insert_box.append(&insert_equation);
    insert_box.append(&crop_button);
    let insert_menu = gtk4::MenuButton::new();
    insert_menu.set_label("Insert");
    let insert_popover = gtk4::Popover::new();
    insert_popover.set_child(Some(&insert_box));
    insert_menu.set_popover(Some(&insert_popover));

    let tool_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    tool_strip.add_css_class("linked");
    tool_strip.add_css_class("tool-strip");
    for (tool, button) in &tool_buttons {
        if *tool != ToolKind::Equation {
            tool_strip.append(button);
        }
    }

    let center = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    center.append(&tool_strip);
    center.append(&ruler_button);
    center.append(&grid_button);
    center.append(&insert_menu);

    let zoom_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    zoom_box.add_css_class("linked");
    zoom_box.append(&zoom_out);
    zoom_box.append(&zoom_button);
    zoom_box.append(&zoom_in);
    zoom_box.append(&fit_button);

    let header = gtk4::HeaderBar::new();
    header.pack_start(&file_menu);
    header.pack_start(&undo_button);
    header.pack_start(&redo_button);
    header.set_title_widget(Some(&center));
    header.pack_end(&properties_button);
    header.pack_end(&pages_button);
    header.pack_end(&zoom_box);
    window.set_titlebar(Some(&header));

    let style = canvas::default_draw_style();
    let stroke_drop = gtk4::DropDown::from_strings(&["Black", "Red", "Blue", "Green", "Orange"]);
    let fill_drop =
        gtk4::DropDown::from_strings(&["None", "Black", "Red", "Blue", "Green", "Yellow"]);
    let dash_drop = gtk4::DropDown::from_strings(&["Solid", "Dash", "Dot"]);
    let width_scale = gtk4::Scale::with_range(
        gtk4::Orientation::Horizontal,
        0.0,
        1.0,
        canvas::STROKE_WIDTH_SLIDER_STEP,
    );
    width_scale.set_value(canvas::stroke_width_to_slider(style.width_pt));
    width_scale.set_increments(canvas::STROKE_WIDTH_SLIDER_STEP, 0.1);
    width_scale.set_format_value_func(|_, position| {
        format!("{:.1} pt", canvas::stroke_width_from_slider(position))
    });
    width_scale.set_draw_value(true);
    width_scale.set_value_pos(gtk4::PositionType::Right);
    width_scale.set_width_request(150);
    width_scale.set_tooltip_text(Some(
        "Line width in points, 0.1–10 pt with finer control below 1.5 pt \
         (pen, line, arrow, rect and ellipse)",
    ));

    let style_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    style_bar.append(&gtk4::Label::new(Some("Stroke")));
    style_bar.append(&stroke_drop);
    style_bar.append(&gtk4::Label::new(Some("Fill")));
    style_bar.append(&fill_drop);
    style_bar.append(&gtk4::Label::new(Some("Line width")));
    style_bar.append(&width_scale);
    style_bar.append(&gtk4::Label::new(Some("Dash")));
    style_bar.append(&dash_drop);
    let line_length = gtk4::SpinButton::with_range(0.01, 10000.0, 0.1);
    line_length.set_digits(2);
    line_length.set_tooltip_text(Some("Exact line length in centimetres"));
    let line_angle = gtk4::SpinButton::with_range(-360.0, 360.0, 1.0);
    line_angle.set_digits(1);
    line_angle.set_tooltip_text(Some("Exact line angle in degrees"));
    let line_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    line_box.append(&gtk4::Label::new(Some("Length (cm)")));
    line_box.append(&line_length);
    line_box.append(&gtk4::Label::new(Some("Angle (°)")));
    line_box.append(&line_angle);
    line_box.set_visible(false);
    style_bar.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
    style_bar.append(&line_box);

    let bold_button = gtk4::Button::with_label("B");
    bold_button.set_tooltip_text(Some("Bold (Ctrl+B)"));
    let italic_button = gtk4::Button::with_label("I");
    italic_button.set_tooltip_text(Some("Italic (Ctrl+I)"));
    let underline_button = gtk4::Button::with_label("U");
    underline_button.set_tooltip_text(Some("Underline (Ctrl+U)"));
    let sub_button = gtk4::Button::with_label("x₂");
    sub_button.set_tooltip_text(Some("Subscript"));
    let sup_button = gtk4::Button::with_label("x²");
    sup_button.set_tooltip_text(Some("Superscript"));
    let text_font_drop =
        gtk4::DropDown::from_strings(&["DejaVu Serif", "DejaVu Sans", "DejaVu Sans Mono"]);
    let text_size_spin = gtk4::SpinButton::with_range(4.0, 72.0, 1.0);
    text_size_spin.set_value(12.0);
    let text_color_drop = gtk4::DropDown::from_strings(&["Black", "Red", "Blue", "Green"]);
    let text_align_drop = gtk4::DropDown::from_strings(&["L", "C", "R", "J"]);
    let math_button = gtk4::Button::with_label("∑ Math");
    math_button.set_tooltip_text(Some("Insert inline math (Ctrl+M)"));
    let format_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    format_bar.append(&bold_button);
    format_bar.append(&italic_button);
    format_bar.append(&underline_button);
    format_bar.append(&sub_button);
    format_bar.append(&sup_button);
    format_bar.append(&gtk4::Label::new(Some("Font")));
    format_bar.append(&text_font_drop);
    format_bar.append(&gtk4::Label::new(Some("Size")));
    format_bar.append(&text_size_spin);
    format_bar.append(&gtk4::Label::new(Some("Color")));
    format_bar.append(&text_color_drop);
    format_bar.append(&gtk4::Label::new(Some("Align")));
    format_bar.append(&text_align_drop);
    format_bar.append(&math_button);
    format_bar.set_visible(false);

    let ruler_angle = gtk4::SpinButton::with_range(-360.0, 360.0, 1.0);
    ruler_angle.set_digits(1);
    ruler_angle.set_tooltip_text(Some("Set-square angle in degrees"));
    let ruler_snap = gtk4::ToggleButton::with_label("Snap");
    ruler_snap.set_active(true);
    ruler_snap.set_tooltip_text(Some("Snap drawing/endpoints to the set-square hypotenuse"));
    let ruler_hide = gtk4::Button::with_label("Hide");
    let ruler_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    ruler_bar.append(&gtk4::Label::new(Some("Set-square angle (°)")));
    ruler_bar.append(&ruler_angle);
    for (label, value) in [
        ("0°", 0.0),
        ("30°", 30.0),
        ("45°", 45.0),
        ("60°", 60.0),
        ("90°", 90.0),
    ] {
        let quick = gtk4::Button::with_label(label);
        let angle_spin = ruler_angle.clone();
        quick.connect_clicked(move |_| angle_spin.set_value(value));
        ruler_bar.append(&quick);
    }
    ruler_bar.append(&ruler_snap);
    ruler_bar.append(&ruler_hide);
    ruler_bar.set_visible(false);

    let area = crate::canvas_widget::CanvasWidget::new();
    area.set_cursor_from_name(Some("default"));

    let page_status = gtk4::Label::new(Some("Page 0 / 0"));
    page_status.set_xalign(0.0);
    let zoom_status = gtk4::Label::new(Some("Zoom 100%"));
    let pdf_status = gtk4::Label::new(None);
    pdf_status.set_xalign(0.0);
    pdf_status.set_hexpand(true);
    pdf_status.set_ellipsize(pango::EllipsizeMode::End);
    pdf_status.add_css_class("warning");
    let cursor_status = gtk4::Label::new(Some("0.0, 0.0 pt"));
    cursor_status.set_xalign(0.0);
    cursor_status.set_width_chars(28);
    cursor_status.add_css_class("monospace");
    let status_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    status_bar.add_css_class("status-bar");
    status_bar.append(&page_status);
    status_bar.append(&pdf_status);
    status_bar.append(&zoom_status);
    status_bar.append(&cursor_status);

    let subbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    subbar.add_css_class("subbar");
    subbar.append(&style_bar);
    subbar.append(&format_bar);
    subbar.append(&ruler_bar);
    let subbar_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_height(36)
        .propagate_natural_height(false)
        .child(&subbar)
        .build();
    subbar_scroll.set_vexpand(false);

    let paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
    paned.set_position(204);
    paned.set_resize_start_child(false);
    paned.set_shrink_start_child(false);
    paned.set_wide_handle(false);
    let canvas_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    canvas_row.set_hexpand(true);
    canvas_row.append(&area);
    paned.set_end_child(Some(&canvas_row));

    let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    layout.append(&subbar_scroll);
    layout.append(&paned);
    layout.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    layout.append(&status_bar);
    window.set_child(Some(&layout));

    let state = Canvas::new(
        &area,
        &window,
        Chrome {
            zoom_button: zoom_button.clone(),
            undo_button: undo_button.clone(),
            redo_button: redo_button.clone(),
            page_status,
            zoom_status,
            cursor_status,
            pdf_status,
            format_bar: format_bar.clone(),
            style_bar: style_bar.clone(),
            ruler_bar: ruler_bar.clone(),
            ruler_toggle: ruler_button.clone(),
            grid_toggle: grid_button.clone(),
            ruler_angle: ruler_angle.clone(),
            ruler_snap: ruler_snap.clone(),
            line_length: line_length.clone(),
            line_angle: line_angle.clone(),
            line_box: line_box.clone(),
            tool_buttons: tool_buttons.clone(),
        },
        Rc::clone(&recent),
    );
    {
        let window = window.clone();
        let handler_state = Rc::clone(&state);
        canvas::set_project_open_handler(
            &state,
            Rc::new(move |path: &Path| {
                let path = path.to_path_buf();
                let window_open = window.clone();
                let state_open = Rc::clone(&handler_state);
                let continuation: Rc<dyn Fn()> = Rc::new(move || {
                    open_path_now(&window_open, &state_open, &path);
                });
                prompt_unsaved(&window, &handler_state, continuation);
            }),
        );
    }

    let sidebar = PageSidebar::new(&state, &window);
    paned.set_start_child(Some(sidebar.widget()));
    let properties = PropertiesPanel::new(&state, &window);
    properties.widget().set_visible(false);
    canvas_row.append(properties.widget());
    {
        let sidebar = Rc::clone(&sidebar);
        pages_button.connect_toggled(move |button| {
            sidebar.widget().set_visible(button.is_active());
        });
    }
    {
        let properties = Rc::clone(&properties);
        properties_button.connect_toggled(move |button| {
            properties.widget().set_visible(button.is_active());
        });
    }

    let refresh_recent: Rc<dyn Fn()> = {
        let recent = Rc::clone(&recent);
        let window = window.clone();
        let state = Rc::clone(&state);
        let section = recent_section.clone();
        let popover = file_popover.clone();
        Rc::new(move || {
            populate_recent_section(&section, &recent, &window, &state, &popover);
        })
    };
    refresh_recent();
    {
        let refresh_recent = Rc::clone(&refresh_recent);
        file_menu.connect_active_notify(move |menu| {
            if menu.is_active() {
                refresh_recent();
            }
        });
    }

    if let Some(path) = initial {
        open_path_now(&window, &state, &path);
    } else {
        let window_recover = window.clone();
        let state_recover = Rc::clone(&state);
        glib::idle_add_local_once(move || {
            offer_untitled_recovery(&window_recover, &state_recover);
        });
    }

    {
        let state = Rc::clone(&state);
        let window = window.clone();
        new_button.connect_clicked(move |_| new_document_flow(&window, &state));
    }
    {
        let state = Rc::clone(&state);
        let window = window.clone();
        open_button.connect_clicked(move |_| open_dialog(&window, &state));
    }
    {
        let state = Rc::clone(&state);
        let window = window.clone();
        save_button.connect_clicked(move |_| save_flow(&window, &state, false, None));
    }
    {
        let state = Rc::clone(&state);
        let window = window.clone();
        save_as_button.connect_clicked(move |_| save_flow(&window, &state, true, None));
    }
    {
        let keybinds = Rc::clone(&keybinds);
        let refresh_tooltips = Rc::clone(&refresh_tooltips);
        let window = window.clone();
        keybinds_button.connect_clicked(move |_| {
            keybind_dialog::open(&window, Rc::clone(&keybinds), Rc::clone(&refresh_tooltips));
        });
    }
    {
        let state = Rc::clone(&state);
        let window = window.clone();
        image_button.connect_clicked(move |_| image_dialog(&window, &state));
    }
    {
        let state = Rc::clone(&state);
        let window = window.clone();
        import_pdf_button.connect_clicked(move |_| pdf_dialog(&window, &state));
    }
    {
        let state = Rc::clone(&state);
        let window = window.clone();
        crop_button.connect_clicked(move |_| crop_selected(&window, &state));
    }
    {
        let state = Rc::clone(&state);
        let window = window.clone();
        export_button.connect_clicked(move |_| export_dialog::open(&window, &state));
    }
    {
        let state = Rc::clone(&state);
        insert_equation.connect_clicked(move |_| canvas::set_tool(&state, ToolKind::Equation));
    }
    {
        let state = Rc::clone(&state);
        ruler_button.connect_toggled(move |button| {
            if !canvas::tools_syncing(&state) {
                canvas::set_ruler_visible(&state, button.is_active());
            }
        });
    }
    {
        let state = Rc::clone(&state);
        grid_button.connect_toggled(move |button| {
            if !canvas::tools_syncing(&state) {
                canvas::set_grid_visible(&state, button.is_active());
            }
        });
    }
    {
        let state = Rc::clone(&state);
        ruler_angle.connect_value_changed(move |spin| {
            if !canvas::tools_syncing(&state) {
                canvas::set_ruler_angle(&state, spin.value());
            }
        });
    }
    {
        let state = Rc::clone(&state);
        ruler_snap.connect_toggled(move |button| {
            if !canvas::tools_syncing(&state) {
                canvas::set_ruler_snap(&state, button.is_active());
            }
        });
    }
    {
        let ruler_button = ruler_button.clone();
        ruler_hide.connect_clicked(move |_| ruler_button.set_active(false));
    }
    {
        let state = Rc::clone(&state);
        line_length.connect_value_changed(move |spin| {
            if !canvas::tools_syncing(&state) {
                let angle = canvas::selected_line_angle(&state).unwrap_or(0.0);
                let _ = canvas::apply_selected_line_geometry(&state, spin.value(), angle);
            }
        });
    }
    {
        let state = Rc::clone(&state);
        line_angle.connect_value_changed(move |spin| {
            if !canvas::tools_syncing(&state) {
                let length = canvas::selected_line_length_cm(&state).unwrap_or(1.0);
                let _ = canvas::apply_selected_line_geometry(&state, length, spin.value());
            }
        });
    }
    {
        let state = Rc::clone(&state);
        undo_button.connect_clicked(move |_| canvas::undo(&state));
    }
    {
        let state = Rc::clone(&state);
        redo_button.connect_clicked(move |_| canvas::redo(&state));
    }
    {
        let state = Rc::clone(&state);
        zoom_out.connect_clicked(move |_| canvas::zoom_by(&state, 1.0 / 1.25));
    }
    {
        let state = Rc::clone(&state);
        zoom_in.connect_clicked(move |_| canvas::zoom_by(&state, 1.25));
    }
    {
        let state = Rc::clone(&state);
        zoom_button.connect_clicked(move |_| canvas::reset_zoom(&state));
    }
    {
        let state = Rc::clone(&state);
        fit_button.connect_clicked(move |_| canvas::fit_width(&state));
    }
    for (tool, button) in &tool_buttons {
        let state = Rc::clone(&state);
        let tool = *tool;
        button.connect_toggled(move |button| {
            if button.is_active() && !canvas::tools_syncing(&state) {
                canvas::set_tool(&state, tool);
            }
        });
    }

    {
        let state = Rc::clone(&state);
        stroke_drop.connect_selected_notify(move |drop| {
            let color = match drop.selected() {
                1 => "#ff0000",
                2 => "#0000ff",
                3 => "#00a000",
                4 => "#ff8800",
                _ => "#000000",
            };
            canvas::set_stroke_color(&state, color);
        });
    }
    {
        let state = Rc::clone(&state);
        fill_drop.connect_selected_notify(move |drop| {
            let color = match drop.selected() {
                1 => Some("#000000"),
                2 => Some("#ff0000"),
                3 => Some("#0000ff"),
                4 => Some("#00a000"),
                5 => Some("#ffe000"),
                _ => None,
            };
            canvas::set_fill_color(&state, color);
        });
    }
    {
        let state = Rc::clone(&state);
        width_scale.connect_value_changed(move |scale| {
            canvas::set_stroke_width(&state, canvas::stroke_width_from_slider(scale.value()));
        });
    }
    {
        let state = Rc::clone(&state);
        dash_drop.connect_selected_notify(move |drop| {
            let dash = match drop.selected() {
                1 => "dash",
                2 => "dot",
                _ => "solid",
            };
            canvas::set_dash(&state, dash);
        });
    }

    {
        let state = Rc::clone(&state);
        bold_button.connect_clicked(move |_| canvas::text_toggle_bold(&state));
    }
    {
        let state = Rc::clone(&state);
        italic_button.connect_clicked(move |_| canvas::text_toggle_italic(&state));
    }
    {
        let state = Rc::clone(&state);
        underline_button.connect_clicked(move |_| canvas::text_toggle_underline(&state));
    }
    {
        let state = Rc::clone(&state);
        sub_button.connect_clicked(move |_| canvas::text_set_baseline(&state, "sub"));
    }
    {
        let state = Rc::clone(&state);
        sup_button.connect_clicked(move |_| canvas::text_set_baseline(&state, "sup"));
    }
    {
        let state = Rc::clone(&state);
        text_font_drop.connect_selected_notify(move |drop| {
            let family = match drop.selected() {
                1 => "DejaVu Sans",
                2 => "DejaVu Sans Mono",
                _ => "DejaVu Serif",
            };
            canvas::text_set_font_family(&state, family);
        });
    }
    {
        let state = Rc::clone(&state);
        text_size_spin.connect_value_changed(move |spin| {
            canvas::text_set_font_size(&state, spin.value());
        });
    }
    {
        let state = Rc::clone(&state);
        text_color_drop.connect_selected_notify(move |drop| {
            let color = match drop.selected() {
                1 => "#ff0000",
                2 => "#0000ff",
                3 => "#00a000",
                _ => "#000000",
            };
            canvas::text_set_color(&state, color);
        });
    }
    {
        let state = Rc::clone(&state);
        text_align_drop.connect_selected_notify(move |drop| {
            let align = match drop.selected() {
                1 => "center",
                2 => "right",
                3 => "justify",
                _ => "left",
            };
            canvas::text_set_align(&state, align);
        });
    }
    {
        let state = Rc::clone(&state);
        math_button.connect_clicked(move |_| canvas::text_open_math(&state));
    }

    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    let keys_for_filter = keys.clone();
    {
        let state = Rc::clone(&state);
        let window = window.clone();
        let area = area.clone();
        keys.connect_key_pressed(move |_controller, key, _keycode, modifiers| {
            let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
            let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            let alt = modifiers.contains(gdk::ModifierType::ALT_MASK);
            let text_editing = canvas::text_session_active(&state);
            if !text_editing && focus_is_editable_widget(&window) {
                if key == gdk::Key::Escape {
                    area.grab_focus();
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            if text_editing {
                // Direct editing/navigation commands must win over IM interception of Return/etc.
                if canvas::text_key(&state, key, modifiers) {
                    canvas::reset_text_im(&state);
                    return glib::Propagation::Stop;
                }
                if let Some(event) = keys_for_filter.current_event() {
                    if canvas::filter_text_keypress(&state, &event) {
                        return glib::Propagation::Stop;
                    }
                }
                if !control && !alt {
                    if let Some(ch) = key.to_unicode() {
                        if !ch.is_control() {
                            canvas::text_insert(&state, &ch.to_string());
                            return glib::Propagation::Stop;
                        }
                    }
                }
            }

            let key_name = key.name().map(|name| name.to_string()).unwrap_or_default();
            let action =
                keybinds
                    .borrow()
                    .match_action(&key_name, control, shift, alt, text_editing);
            if let Some(action) = action {
                if text_editing && !allowed_during_text_editing(action) {
                    // Never let document-level commands run behind an active text session.
                    return glib::Propagation::Stop;
                }
                match action {
                    ActionId::ToolSelect => canvas::set_tool(&state, ToolKind::Select),
                    ActionId::ToolBoxSelect => canvas::set_tool(&state, ToolKind::BoxSelect),
                    ActionId::ToolText => canvas::set_tool(&state, ToolKind::Text),
                    ActionId::ToolMath => canvas::set_tool(&state, ToolKind::Math),
                    ActionId::ToolPen => canvas::set_tool(&state, ToolKind::Pen),
                    ActionId::ToolLine => canvas::set_tool(&state, ToolKind::Line),
                    ActionId::ToolArrow => canvas::set_tool(&state, ToolKind::Arrow),
                    ActionId::ToolRect => canvas::set_tool(&state, ToolKind::Rect),
                    ActionId::ToolEllipse => canvas::set_tool(&state, ToolKind::Ellipse),
                    ActionId::ToolEqTable => canvas::set_tool(&state, ToolKind::Equation),
                    ActionId::ToggleRuler => {
                        let visible = canvas::toggle_ruler(&state);
                        if ruler_button.is_active() != visible {
                            ruler_button.set_active(visible);
                        }
                    }
                    ActionId::RulerDraw => canvas::arm_ruler_draw(&state),
                    ActionId::FileNew => new_document_flow(&window, &state),
                    ActionId::FileOpen => open_dialog(&window, &state),
                    ActionId::FileSave => save_flow(&window, &state, shift, None),
                    ActionId::FileSaveAs => save_flow(&window, &state, true, None),
                    ActionId::FileExportPdf => export_dialog::open(&window, &state),
                    ActionId::InsertImage => image_dialog(&window, &state),
                    ActionId::AppQuit => {
                        // Route Ctrl+Q through the window close request so the unsaved-changes
                        // prompt and text-session commit run exactly like the title-bar ×.
                        window.close();
                    }
                    ActionId::Undo => {
                        canvas::undo(&state);
                    }
                    ActionId::Redo => {
                        canvas::redo(&state);
                    }
                    ActionId::Copy => canvas::copy_selection(&state),
                    ActionId::Cut => canvas::cut_selection(&state),
                    ActionId::Paste => canvas::paste_clipboard(&state),
                    ActionId::Duplicate => {
                        canvas::duplicate_selection(&state);
                    }
                    ActionId::Delete => {
                        canvas::delete_selection(&state);
                    }
                    ActionId::BringForward => {
                        canvas::reorder_selection(&state, 1, false);
                    }
                    ActionId::SendBackward => {
                        canvas::reorder_selection(&state, -1, false);
                    }
                    ActionId::SendToBack => {
                        canvas::send_selection_to_back(&state);
                    }
                    ActionId::BringToFront => {
                        canvas::bring_selection_to_front(&state);
                    }
                    ActionId::ToggleLock => {
                        canvas::toggle_lock_selection(&state);
                    }
                    ActionId::InsertInlineMath => canvas::text_open_math(&state),
                    ActionId::ToggleGrid => {
                        let visible = canvas::toggle_grid(&state);
                        if grid_button.is_active() != visible {
                            grid_button.set_active(visible);
                        }
                    }
                    ActionId::ZoomIn => canvas::zoom_by(&state, 1.25),
                    ActionId::ZoomOut => canvas::zoom_by(&state, 1.0 / 1.25),
                    ActionId::ZoomReset => canvas::reset_zoom(&state),
                    ActionId::TogglePages => {
                        pages_button.set_active(!pages_button.is_active());
                    }
                    ActionId::ToggleProperties => {
                        properties_button.set_active(!properties_button.is_active());
                    }
                }
                return glib::Propagation::Stop;
            }

            // Keep the non-configurable redo alias and direct-editing navigation keys.
            if control {
                if matches!(key, gdk::Key::y | gdk::Key::Y) {
                    canvas::redo(&state);
                    return glib::Propagation::Stop;
                }
                return glib::Propagation::Proceed;
            }
            match key {
                gdk::Key::Delete | gdk::Key::BackSpace => {
                    if canvas::delete_selection(&state) {
                        return glib::Propagation::Stop;
                    }
                }
                gdk::Key::Escape => {
                    canvas::escape(&state);
                    return glib::Propagation::Stop;
                }
                gdk::Key::Left | gdk::Key::Right | gdk::Key::Up | gdk::Key::Down => {
                    let step = if shift { 10.0 } else { 1.0 };
                    let (dx, dy) = match key {
                        gdk::Key::Left => (-step, 0.0),
                        gdk::Key::Right => (step, 0.0),
                        gdk::Key::Up => (0.0, -step),
                        _ => (0.0, step),
                    };
                    if canvas::nudge_selection(&state, dx, dy) {
                        return glib::Propagation::Stop;
                    }
                }
                gdk::Key::space => {
                    canvas::set_space_down(&state, true);
                    return glib::Propagation::Proceed;
                }
                _ => {}
            }
            glib::Propagation::Proceed
        });
    }
    {
        let state = Rc::clone(&state);
        keys.connect_key_released(move |_controller, key, _keycode, _modifiers| {
            if key == gdk::Key::space {
                canvas::set_space_down(&state, false);
            }
        });
    }
    window.add_controller(keys);

    {
        let state = Rc::clone(&state);
        glib::timeout_add_local(Duration::from_secs(30), move || {
            canvas::autosave_now(&state);
            glib::ControlFlow::Continue
        });
    }
    {
        let state = Rc::clone(&state);
        let window_for_close = window.clone();
        let allow_close = Rc::new(Cell::new(false));
        window.connect_close_request(move |_window| {
            canvas::commit_text_edit(&state);
            if allow_close.get() || !canvas::is_dirty(&state) {
                return glib::Propagation::Proceed;
            }
            let allow = Rc::clone(&allow_close);
            let target = window_for_close.clone();
            let continuation: Rc<dyn Fn()> = Rc::new(move || {
                allow.set(true);
                target.close();
            });
            prompt_unsaved(&window_for_close, &state, continuation);
            glib::Propagation::Stop
        });
    }

    window.present();
    area.grab_focus();
}

fn allowed_during_text_editing(action: ActionId) -> bool {
    matches!(
        action,
        ActionId::FileSave
            | ActionId::FileSaveAs
            | ActionId::InsertInlineMath
            | ActionId::ZoomIn
            | ActionId::ZoomOut
            | ActionId::ZoomReset
            | ActionId::TogglePages
            | ActionId::ToggleProperties
            | ActionId::AppQuit
    )
}

fn action_for_tool(tool: ToolKind) -> Option<ActionId> {
    match tool {
        ToolKind::Select => Some(ActionId::ToolSelect),
        ToolKind::BoxSelect => Some(ActionId::ToolBoxSelect),
        ToolKind::Text => Some(ActionId::ToolText),
        ToolKind::Math => Some(ActionId::ToolMath),
        ToolKind::Pen => Some(ActionId::ToolPen),
        ToolKind::Line => Some(ActionId::ToolLine),
        ToolKind::Arrow => Some(ActionId::ToolArrow),
        ToolKind::Rect => Some(ActionId::ToolRect),
        ToolKind::Ellipse => Some(ActionId::ToolEllipse),
        ToolKind::Equation => Some(ActionId::ToolEqTable),
    }
}

fn populate_recent_section(
    section: &gtk4::Box,
    recent: &Rc<RefCell<RecentFiles>>,
    window: &gtk4::ApplicationWindow,
    state: &Rc<RefCell<Canvas>>,
    popover: &gtk4::Popover,
) {
    while let Some(child) = section.first_child() {
        child.unparent();
    }
    let heading = gtk4::Label::new(Some("Recent"));
    heading.set_xalign(0.0);
    heading.add_css_class("dim-label");
    section.append(&heading);

    let entries = recent.borrow().existing_entries();
    if entries.is_empty() {
        let empty = gtk4::Label::new(Some("No recent documents"));
        empty.set_xalign(0.0);
        empty.add_css_class("dim-label");
        section.append(&empty);
        return;
    }

    for path in entries {
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let button = gtk4::Button::with_label(&name);
        button.add_css_class("flat");
        button.set_tooltip_text(Some(&path.display().to_string()));
        {
            let path = path.clone();
            let window = window.clone();
            let state = Rc::clone(state);
            let popover = popover.clone();
            button.connect_clicked(move |_| {
                popover.popdown();
                let target = path.clone();
                let window_open = window.clone();
                let state_open = Rc::clone(&state);
                let continuation: Rc<dyn Fn()> = Rc::new(move || {
                    open_path_now(&window_open, &state_open, &target);
                });
                prompt_unsaved(&window, &state, continuation);
            });
        }
        section.append(&button);
    }

    let clear = gtk4::Button::with_label("Clear Recent");
    clear.add_css_class("flat");
    {
        let recent = Rc::clone(recent);
        let section = section.clone();
        let window = window.clone();
        let state = Rc::clone(state);
        let popover = popover.clone();
        clear.connect_clicked(move |_| {
            {
                let mut recent = recent.borrow_mut();
                recent.clear();
                if let Err(error) = recent.save() {
                    eprintln!("cannot save recent documents: {error}");
                }
            }
            populate_recent_section(&section, &recent, &window, &state, &popover);
        });
    }
    section.append(&clear);
}

fn open_dialog(window: &gtk4::ApplicationWindow, state: &Rc<RefCell<Canvas>>) {
    let dialog = gtk4::FileDialog::builder()
        .title("Open document")
        .modal(true)
        .build();
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("Skrivelio and TechDoc documents"));
    filter.add_pattern("*.skrivelio");
    filter.add_pattern("*.techdoc");
    filter.add_pattern("*.techdoc.bak");
    filter.add_pattern("*.bak");
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));

    let state = Rc::clone(state);
    let callback_window = window.clone();
    dialog.open(Some(window), gio::Cancellable::NONE, move |result| {
        let Ok(file) = result else {
            return;
        };
        let Some(path) = file.path() else {
            return;
        };
        let path_for_open = path.clone();
        let window_for_open = callback_window.clone();
        let state_for_open = Rc::clone(&state);
        let continuation: Rc<dyn Fn()> = Rc::new(move || {
            open_path_now(&window_for_open, &state_for_open, &path_for_open);
        });
        prompt_unsaved(&callback_window, &state, continuation);
    });
}

fn new_document_flow(window: &gtk4::ApplicationWindow, state: &Rc<RefCell<Canvas>>) {
    let state_for_new = Rc::clone(state);
    let continuation: Rc<dyn Fn()> = Rc::new(move || {
        canvas::new_project(&state_for_new);
    });
    prompt_unsaved(window, state, continuation);
}

fn prompt_unsaved(
    window: &gtk4::ApplicationWindow,
    state: &Rc<RefCell<Canvas>>,
    continuation: Rc<dyn Fn()>,
) {
    canvas::commit_text_edit(state);
    if !canvas::is_dirty(state) {
        continuation();
        return;
    }
    let dialog = gtk4::AlertDialog::builder()
        .message("Unsaved changes")
        .detail("This document has unsaved changes. Save before continuing?")
        .buttons(["Cancel", "Discard", "Save"])
        .cancel_button(0)
        .default_button(2)
        .build();
    let parent = window.clone();
    let window = window.clone();
    let state = Rc::clone(state);
    dialog.choose(
        Some(&parent),
        gio::Cancellable::NONE,
        move |result| match result {
            Ok(1) => {
                if let Some(path) = canvas::project_path(&state) {
                    file_ops::clear_autosave(Some(&path));
                } else {
                    file_ops::clear_autosave(None);
                }
                continuation();
            }
            Ok(2) => {
                save_flow(&window, &state, false, Some(continuation));
            }
            _ => {}
        },
    );
}

fn offer_untitled_recovery(window: &gtk4::ApplicationWindow, state: &Rc<RefCell<Canvas>>) {
    let Some(sidecar) = file_ops::has_untitled_autosave() else {
        return;
    };
    let dialog = gtk4::AlertDialog::builder()
        .message("Recover untitled autosave?")
        .detail("An autosave for an unsaved document was found after the last session.")
        .buttons(["Discard", "Recover Untitled Autosave"])
        .cancel_button(0)
        .default_button(1)
        .build();
    let window_callback = window.clone();
    let state_callback = Rc::clone(state);
    dialog.choose(
        Some(window),
        gio::Cancellable::NONE,
        move |result| match result {
            Ok(1) => match Project::load(&sidecar) {
                Ok(mut project) => {
                    project.path = None;
                    if let Err(error) =
                        canvas::set_project(&state_callback, project, "Recovered Untitled".into())
                    {
                        show_error(&window_callback, &error);
                    } else {
                        canvas::set_dirty(&state_callback, true);
                    }
                }
                Err(error) => show_error(&window_callback, &error.to_string()),
            },
            Ok(0) => {
                let _ = std::fs::remove_file(&sidecar);
            }
            _ => {}
        },
    );
}

fn open_path_now(window: &gtk4::ApplicationWindow, state: &Rc<RefCell<Canvas>>, path: &Path) {
    if let Some(_sidecar) = file_ops::has_newer_autosave(path) {
        let dialog = gtk4::AlertDialog::builder()
            .message("Recover unsaved changes?")
            .detail(format!(
                "An autosave newer than {} was found.",
                path.file_name()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
            ))
            .buttons(["Open Original", "Recover Autosave"])
            .cancel_button(0)
            .default_button(1)
            .build();
        let window_callback = window.clone();
        let state_callback = Rc::clone(state);
        let path = path.to_path_buf();
        dialog.choose(
            Some(window),
            gio::Cancellable::NONE,
            move |result| match result {
                Ok(1) => match Project::recover(&path, None) {
                    Ok(mut project) => {
                        let extension = path
                            .extension()
                            .and_then(|value| value.to_str())
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                        if extension == "bak" {
                            project.path = None;
                        }
                        let name = path.file_name().map_or_else(
                            || "Untitled".to_string(),
                            |name| name.to_string_lossy().into_owned(),
                        );
                        if let Err(error) = canvas::set_project(&state_callback, project, name) {
                            show_error(&window_callback, &error);
                        }
                    }
                    Err(error) => show_error(&window_callback, &error.to_string()),
                },
                _ => {
                    file_ops::clear_autosave(Some(&path));
                    if let Err(error) = canvas::load_path(&state_callback, &path) {
                        show_error(&window_callback, &error);
                    }
                }
            },
        );
        return;
    }
    if let Err(error) = canvas::load_path(state, path) {
        show_error(window, &error);
    }
}

fn save_flow(
    window: &gtk4::ApplicationWindow,
    state: &Rc<RefCell<Canvas>>,
    force_as: bool,
    after_save: Option<Rc<dyn Fn()>>,
) {
    canvas::commit_text_edit(state);
    let has_path = canvas::project_path(state).is_some();
    if force_as || !has_path {
        save_as_dialog(window, state, after_save);
        return;
    }
    match canvas::save_project(state, None) {
        Ok(_) => {
            if let Some(callback) = after_save {
                callback();
            }
        }
        Err(error) => show_error(window, &error),
    }
}

fn save_as_dialog(
    window: &gtk4::ApplicationWindow,
    state: &Rc<RefCell<Canvas>>,
    after_save: Option<Rc<dyn Fn()>>,
) {
    let display = canvas::display_name(state);
    let stem = Path::new(&display).file_stem().map_or_else(
        || "Untitled".to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let dialog = gtk4::FileDialog::builder()
        .title("Save project as")
        .modal(true)
        .initial_name(format!("{stem}.skrivelio"))
        .build();
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("Skrivelio project"));
    filter.add_pattern("*.skrivelio");
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));

    let state = Rc::clone(state);
    let window_callback = window.clone();
    dialog.save(Some(window), gio::Cancellable::NONE, move |result| {
        let Ok(file) = result else {
            return;
        };
        let Some(mut path) = file.path() else {
            return;
        };
        if path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.eq_ignore_ascii_case("skrivelio"))
            != Some(true)
        {
            path.set_extension("skrivelio");
        }
        match canvas::save_project(&state, Some(&path)) {
            Ok(_) => {
                if let Some(callback) = after_save {
                    callback();
                }
            }
            Err(error) => show_error(&window_callback, &error),
        }
    });
}

fn image_dialog(window: &gtk4::ApplicationWindow, state: &Rc<RefCell<Canvas>>) {
    let dialog = gtk4::FileDialog::builder()
        .title("Import image")
        .modal(true)
        .build();
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("Images"));
    for pattern in ["*.png", "*.jpg", "*.jpeg", "*.webp", "*.bmp", "*.gif"] {
        filter.add_pattern(pattern);
    }
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));
    let state = Rc::clone(state);
    let window_callback = window.clone();
    dialog.open(Some(window), gio::Cancellable::NONE, move |result| {
        let Ok(file) = result else {
            return;
        };
        let Some(path) = file.path() else {
            return;
        };
        if let Err(error) = canvas::import_image_path(&state, &path, None) {
            show_error(&window_callback, &error);
        }
    });
}

fn pdf_dialog(window: &gtk4::ApplicationWindow, state: &Rc<RefCell<Canvas>>) {
    let dialog = gtk4::FileDialog::builder()
        .title("Import PDF")
        .modal(true)
        .build();
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("PDF documents"));
    filter.add_pattern("*.pdf");
    let filters = gio::ListStore::new::<gtk4::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));
    let state = Rc::clone(state);
    let window_callback = window.clone();
    dialog.open(Some(window), gio::Cancellable::NONE, move |result| {
        let Ok(file) = result else {
            return;
        };
        let Some(path) = file.path() else {
            return;
        };
        if let Err(error) = canvas::import_pdf_path(&state, &path) {
            show_error(&window_callback, &error);
        }
    });
}

fn crop_selected(window: &gtk4::ApplicationWindow, state: &Rc<RefCell<Canvas>>) {
    if let Some(image) = canvas::selected_image(state) {
        crop_dialog::open(window, state, image);
    } else {
        let dialog = gtk4::AlertDialog::builder()
            .message("Crop image")
            .detail("Select exactly one image first.")
            .build();
        dialog.show(Some(window));
    }
}

fn show_error(window: &gtk4::ApplicationWindow, message: &str) {
    let dialog = gtk4::AlertDialog::builder()
        .message("Skrivelio error")
        .detail(message)
        .build();
    dialog.show(Some(window));
}

/// True when keyboard focus is inside a GTK text/number input widget (e.g. a SpinButton or Entry).
fn focus_is_editable_widget(window: &gtk4::ApplicationWindow) -> bool {
    let Some(widget) = GtkWindowExt::focus(window) else {
        return false;
    };
    widget.is::<gtk4::Editable>()
        || widget.is::<gtk4::Text>()
        || widget.is::<gtk4::SpinButton>()
        || widget.is::<gtk4::Entry>()
        || widget.is::<gtk4::TextView>()
        || widget.ancestor(gtk4::SpinButton::static_type()).is_some()
        || widget.ancestor(gtk4::Entry::static_type()).is_some()
}
