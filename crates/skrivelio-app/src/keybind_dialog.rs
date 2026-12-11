//! Modal editor for the customisable action shortcuts.

use crate::keybinds::{ActionId, Category, KeyBinding, KeybindMap};
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Open the keybind editor.
///
/// `on_changed` is invoked after any assignment so the host window can refresh toolbar tooltips
/// immediately, without restarting the application.
pub fn open(
    parent: &gtk4::ApplicationWindow,
    keybinds: Rc<RefCell<KeybindMap>>,
    on_changed: Rc<dyn Fn()>,
) {
    let window = gtk4::Window::builder()
        .title("Keybinds")
        .transient_for(parent)
        .modal(true)
        .default_width(540)
        .default_height(560)
        .resizable(true)
        .build();
    window.set_size_request(420, 360);

    let banner = gtk4::Label::new(None);
    banner.set_xalign(0.0);
    banner.set_wrap(true);
    banner.add_css_class("dim-label");
    banner.set_visible(false);

    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    list.set_margin_top(8);
    list.set_margin_bottom(8);
    list.set_margin_start(12);
    list.set_margin_end(12);

    let buttons: Rc<RefCell<BTreeMap<ActionId, gtk4::Button>>> =
        Rc::new(RefCell::new(BTreeMap::new()));
    let capture: Rc<RefCell<Option<ActionId>>> = Rc::new(RefCell::new(None));

    let update_buttons: Rc<dyn Fn()> = {
        let keybinds = Rc::clone(&keybinds);
        let buttons = Rc::clone(&buttons);
        Rc::new(move || {
            let map = keybinds.borrow();
            for (action, button) in buttons.borrow().iter() {
                button.set_label(&map.label_for(*action));
            }
        })
    };

    for category in Category::all() {
        let header = gtk4::Label::new(Some(category.label()));
        header.set_xalign(0.0);
        header.add_css_class("heading");
        header.set_margin_top(8);
        list.append(&header);

        for action in ActionId::all()
            .iter()
            .copied()
            .filter(|action| action.category() == category)
        {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.set_margin_top(1);
            row.set_margin_bottom(1);
            let label = gtk4::Label::new(Some(action.label()));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            let shortcut = gtk4::Button::with_label(&keybinds.borrow().label_for(action));
            shortcut.set_tooltip_text(Some("Click, then press the new shortcut"));
            let clear = gtk4::Button::with_label("×");
            clear.set_tooltip_text(Some("Clear shortcut"));
            clear.add_css_class("flat");
            row.append(&label);
            row.append(&shortcut);
            row.append(&clear);
            list.append(&row);

            buttons.borrow_mut().insert(action, shortcut.clone());

            {
                let capture = Rc::clone(&capture);
                let buttons = Rc::clone(&buttons);
                let banner = banner.clone();
                shortcut.connect_clicked(move |_| {
                    *capture.borrow_mut() = Some(action);
                    if let Some(button) = buttons.borrow().get(&action) {
                        button.set_label("Press new key…");
                    }
                    banner.set_text("Press the new shortcut. Escape cancels.");
                    banner.set_visible(true);
                });
            }
            {
                let keybinds = Rc::clone(&keybinds);
                let capture = Rc::clone(&capture);
                let update_buttons = Rc::clone(&update_buttons);
                let banner = banner.clone();
                let on_changed = Rc::clone(&on_changed);
                clear.connect_clicked(move |_| {
                    *capture.borrow_mut() = None;
                    keybinds.borrow_mut().set_binding(action, None);
                    let error = keybinds.borrow().save().err();
                    update_buttons();
                    if let Some(error) = error {
                        banner.set_text(&format!("Could not save keybinds: {error}"));
                        banner.set_visible(true);
                    } else {
                        banner.set_visible(false);
                    }
                    on_changed();
                });
            }
        }
    }

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .vexpand(true)
        .child(&list)
        .build();

    let reset = gtk4::Button::with_label("Reset Defaults");
    let close = gtk4::Button::with_label("Close");
    let bottom = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    bottom.set_halign(gtk4::Align::End);
    bottom.set_margin_top(8);
    bottom.set_margin_bottom(12);
    bottom.set_margin_start(12);
    bottom.set_margin_end(12);
    bottom.append(&reset);
    bottom.append(&close);

    let layout = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    layout.append(&banner);
    layout.append(&scroller);
    layout.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    layout.append(&bottom);
    window.set_child(Some(&layout));

    {
        let keybinds = Rc::clone(&keybinds);
        let capture = Rc::clone(&capture);
        let update_buttons = Rc::clone(&update_buttons);
        let banner = banner.clone();
        let on_changed = Rc::clone(&on_changed);
        reset.connect_clicked(move |_| {
            *capture.borrow_mut() = None;
            keybinds.borrow_mut().reset_defaults();
            let error = keybinds.borrow().save().err();
            update_buttons();
            if let Some(error) = error {
                banner.set_text(&format!("Could not save keybinds: {error}"));
            } else {
                banner.set_text("Defaults restored");
            }
            banner.set_visible(true);
            on_changed();
        });
    }
    {
        let window = window.clone();
        close.connect_clicked(move |_| window.close());
    }

    let key_controller = gtk4::EventControllerKey::new();
    key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    {
        let keybinds = Rc::clone(&keybinds);
        let capture = Rc::clone(&capture);
        let update_buttons = Rc::clone(&update_buttons);
        let banner = banner.clone();
        let on_changed = Rc::clone(&on_changed);
        key_controller.connect_key_pressed(move |_controller, key, _keycode, modifiers| {
            let Some(action) = *capture.borrow() else {
                return glib::Propagation::Proceed;
            };
            if is_bare_modifier(key) {
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Escape {
                *capture.borrow_mut() = None;
                update_buttons();
                banner.set_visible(false);
                return glib::Propagation::Stop;
            }
            let name = key.name().map(|name| name.to_string()).unwrap_or_default();
            if name.is_empty() {
                return glib::Propagation::Stop;
            }
            let binding = KeyBinding::new(
                name,
                modifiers.contains(gdk::ModifierType::CONTROL_MASK),
                modifiers.contains(gdk::ModifierType::SHIFT_MASK),
                modifiers.contains(gdk::ModifierType::ALT_MASK),
            );
            let conflict = keybinds.borrow_mut().set_binding(action, Some(binding));
            let error = keybinds.borrow().save().err();
            *capture.borrow_mut() = None;
            update_buttons();
            match (error, conflict) {
                (Some(error), _) => {
                    banner.set_text(&format!("Could not save keybinds: {error}"));
                    banner.set_visible(true);
                }
                (None, Some(displaced)) => {
                    banner.set_text(&format!("Reassigned from {}", displaced.label()));
                    banner.set_visible(true);
                }
                (None, None) => banner.set_visible(false),
            }
            on_changed();
            glib::Propagation::Stop
        });
    }
    window.add_controller(key_controller);

    window.present();
}

fn is_bare_modifier(key: gdk::Key) -> bool {
    matches!(
        key,
        gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Meta_L
            | gdk::Key::Meta_R
    )
}
