//! Page extension dialog (`FR-DOC-13`) and its headless command helper.

use crate::canvas;
use gtk4::glib;
use gtk4::prelude::*;
use skrivelio_core::commands::{self, Command};
use skrivelio_core::model::Document;
use std::cell::RefCell;
use std::rc::Rc;

/// Maximum extra width/height accepted by the dialog.
pub const MAX_EXTRA_MM: f64 = 2000.0;

/// Build one `edit_page` command adding blank space right/below a page.
///
/// PDF backgrounds and existing objects keep their coordinates; the core background rectangle
/// helper keeps the imported content anchored at the top-left.
pub fn extend_page_command(
    document: &Document,
    page_id: &str,
    extra_width_mm: f64,
    extra_height_mm: f64,
) -> Result<Command, String> {
    let extra_width = extra_width_mm.max(0.0);
    let extra_height = extra_height_mm.max(0.0);
    if extra_width <= 0.0 && extra_height <= 0.0 {
        return Err("enter a non-zero extra width or height".to_string());
    }
    let mut updated = document
        .page(page_id)
        .map_err(|error| error.to_string())?
        .clone();
    updated.size_mm = (
        updated.size_mm.0 + extra_width,
        updated.size_mm.1 + extra_height,
    );
    commands::edit_page(document, page_id, updated).map_err(|error| error.to_string())
}

/// Open the page-extension dialog for the active page.
pub fn open(parent: &gtk4::ApplicationWindow, state: &Rc<RefCell<canvas::Canvas>>) {
    let Some((page_id, size_mm, source_size)) = canvas::active_page_extension_info(state) else {
        return;
    };
    let window = gtk4::Window::builder()
        .title("Extend page")
        .transient_for(parent)
        .modal(true)
        .default_width(400)
        .default_height(230)
        .build();

    let info = gtk4::Label::new(Some(&format!(
        "Current page: {:.1} × {:.1} mm{}",
        size_mm.0,
        size_mm.1,
        source_size.map_or_else(String::new, |(w, h)| format!(
            "\nImported PDF content: {w:.1} × {h:.1} mm"
        ))
    )));
    info.set_wrap(true);
    info.set_xalign(0.0);

    let width_spin = gtk4::SpinButton::with_range(0.0, MAX_EXTRA_MM, 10.0);
    width_spin.set_digits(1);
    width_spin.set_value(0.0);
    let height_spin = gtk4::SpinButton::with_range(0.0, MAX_EXTRA_MM, 10.0);
    height_spin.set_digits(1);
    height_spin.set_value(0.0);

    let form = gtk4::Grid::new();
    form.set_row_spacing(8);
    form.set_column_spacing(8);
    form.attach(&gtk4::Label::new(Some("Extra width (mm)")), 0, 0, 1, 1);
    form.attach(&width_spin, 1, 0, 1, 1);
    form.attach(&gtk4::Label::new(Some("Extra height (mm)")), 0, 1, 1, 1);
    form.attach(&height_spin, 1, 1, 1, 1);

    let hint = gtk4::Label::new(Some(
        "Blank space is added to the right and/or below. Imported PDF content and existing objects keep their position.",
    ));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");

    let cancel = gtk4::Button::with_label("Cancel");
    let ok = gtk4::Button::with_label("OK");
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    buttons.set_halign(gtk4::Align::End);
    buttons.append(&cancel);
    buttons.append(&ok);

    let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    layout.set_margin_top(12);
    layout.set_margin_bottom(12);
    layout.set_margin_start(12);
    layout.set_margin_end(12);
    layout.append(&info);
    layout.append(&form);
    layout.append(&hint);
    layout.append(&buttons);
    window.set_child(Some(&layout));

    {
        let state = Rc::clone(state);
        let window = window.clone();
        let width_spin = width_spin.clone();
        let height_spin = height_spin.clone();
        ok.connect_clicked(move |_| {
            let extra = (width_spin.value(), height_spin.value());
            canvas::extend_page(&state, &page_id, extra.0, extra.1);
            window.close();
        });
    }
    {
        let window = window.clone();
        cancel.connect_clicked(move |_| window.close());
    }
    let keys = gtk4::EventControllerKey::new();
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    {
        let window = window.clone();
        keys.connect_key_pressed(move |_controller, key, _code, _mods| {
            if key == gtk4::gdk::Key::Escape {
                window.close();
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
    }
    window.add_controller(keys);
    window.present();
    width_spin.grab_focus();
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::commands::UndoStack;
    use skrivelio_core::model::PageBackground;
    use skrivelio_core::Project;

    #[test]
    fn pdf_page_extension_preserves_background_and_undoes() {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        let mut page = project.document.pages[&page_id].clone();
        page.background = PageBackground {
            kind: "pdf".to_string(),
            asset: Some("a".repeat(64)),
            source_page: 2,
            page_rotation: 90,
        };
        project
            .document
            .replace_page(&page_id, page.clone())
            .unwrap();
        let command = extend_page_command(&project.document, &page_id, 50.0, 40.0).unwrap();
        let mut undo = UndoStack::default();
        undo.do_command(command, &mut project.document, None, None)
            .unwrap();
        let extended = &project.document.pages[&page_id];
        assert!((extended.size_mm.0 - (page.size_mm.0 + 50.0)).abs() < 1e-9);
        assert!((extended.size_mm.1 - (page.size_mm.1 + 40.0)).abs() < 1e-9);
        assert_eq!(extended.background, page.background);
        project.document.validate(None).unwrap();
        assert!(undo.undo(&mut project.document).unwrap());
        assert_eq!(project.document.pages[&page_id], page);
    }
}
