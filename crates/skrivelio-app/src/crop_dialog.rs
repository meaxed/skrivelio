//! Image crop dialog (fractional left/top/right/bottom).

use crate::canvas;
use gtk4::prelude::*;
use skrivelio_core::model::ImageObject;
use std::cell::RefCell;
use std::rc::Rc;

/// Open the crop dialog for one selected image object.
pub fn open(
    parent: &gtk4::ApplicationWindow,
    state: &Rc<RefCell<canvas::Canvas>>,
    image: ImageObject,
) {
    let window = gtk4::Window::builder()
        .title("Crop image")
        .transient_for(parent)
        .modal(true)
        .default_width(380)
        .default_height(260)
        .build();

    let fields = [
        ("Left", image.crop[0]),
        ("Top", image.crop[1]),
        ("Right", image.crop[2]),
        ("Bottom", image.crop[3]),
    ];
    let grid = gtk4::Grid::new();
    grid.set_row_spacing(6);
    grid.set_column_spacing(8);
    let mut spins = Vec::new();
    for (row, (label, value)) in fields.into_iter().enumerate() {
        grid.attach(&gtk4::Label::new(Some(label)), 0, row as i32, 1, 1);
        let spin = gtk4::SpinButton::with_range(0.0, 1.0, 0.01);
        spin.set_digits(2);
        spin.set_value(value);
        grid.attach(&spin, 1, row as i32, 1, 1);
        spins.push(spin);
    }
    let hint = gtk4::Label::new(Some(
        "Fractions of the source image: left/top trim from the start, right/bottom keep the remainder.",
    ));
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    let error = gtk4::Label::new(None);
    error.set_xalign(0.0);
    error.add_css_class("error");

    let reset = gtk4::Button::with_label("Reset Crop");
    let cancel = gtk4::Button::with_label("Cancel");
    let ok = gtk4::Button::with_label("OK");
    let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    buttons.set_halign(gtk4::Align::End);
    buttons.append(&reset);
    buttons.append(&cancel);
    buttons.append(&ok);

    let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    layout.set_margin_top(12);
    layout.set_margin_bottom(12);
    layout.set_margin_start(12);
    layout.set_margin_end(12);
    layout.append(&grid);
    layout.append(&hint);
    layout.append(&error);
    layout.append(&buttons);
    window.set_child(Some(&layout));

    {
        let spins = spins.clone();
        reset.connect_clicked(move |_| {
            for (spin, value) in spins.iter().zip([0.0, 0.0, 1.0, 1.0]) {
                spin.set_value(value);
            }
        });
    }
    {
        let window = window.clone();
        cancel.connect_clicked(move |_| window.close());
    }
    {
        let state = Rc::clone(state);
        let window = window.clone();
        let object_id = image.id.clone();
        let error = error.clone();
        ok.connect_clicked(move |_| {
            let crop = [
                spins[0].value(),
                spins[1].value(),
                spins[2].value(),
                spins[3].value(),
            ];
            match canvas::apply_image_crop(&state, &object_id, crop) {
                Ok(_) => window.close(),
                Err(message) => error.set_text(&message),
            }
        });
    }
    window.present();
}
