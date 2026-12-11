//! Collapsible right Properties panel and headless geometry/opacity commands.

use crate::canvas;
use crate::crop_dialog;
use crate::page_extension_dialog;
use gtk4::glib;
use gtk4::prelude::*;
use skrivelio_core::commands::{self, Command};
use skrivelio_core::model::{Document, Object};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// Build one `edit_object` command changing box geometry (x/y/w/h/rotation in points/degrees).
pub fn geometry_command(
    document: &Document,
    object_id: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rotation: f64,
) -> Result<Command, String> {
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || w <= 0.0
        || h <= 0.0
        || !rotation.is_finite()
    {
        return Err("geometry must be finite with positive width/height".to_string());
    }
    let (_, object, _) = document
        .find_object(object_id)
        .ok_or_else(|| format!("unknown object {object_id}"))?;
    let Some(mut geometry) = object.box_geometry() else {
        return Err("the selected object has no box geometry".to_string());
    };
    geometry.rect.x = x;
    geometry.rect.y = y;
    geometry.rect.w = w;
    geometry.rect.h = h;
    geometry.rotation = rotation;
    let mut updated = object.clone();
    updated.set_box_geometry(geometry);
    updated.validate().map_err(|error| error.to_string())?;
    commands::edit_object(document, object_id, updated).map_err(|error| error.to_string())
}

/// Build one `edit_object` command setting a line/arrow's exact length and angle.
pub fn line_geometry_command(
    document: &Document,
    object_id: &str,
    length_cm: f64,
    angle_deg: f64,
) -> Result<Command, String> {
    if !length_cm.is_finite() || length_cm <= 0.0 || !angle_deg.is_finite() {
        return Err("length must be positive and angle finite".to_string());
    }
    let (_, object, _) = document
        .find_object(object_id)
        .ok_or_else(|| format!("unknown object {object_id}"))?;
    let mut updated = object.clone();
    let line = match &mut updated {
        Object::Line(line) | Object::Arrow(line) => line,
        _ => return Err("selected object is not a line/arrow".to_string()),
    };
    let length_pt = skrivelio_core::units::mm_to_pt(length_cm * 10.0);
    let radians = angle_deg.to_radians();
    line.p2 = skrivelio_core::geometry::Point::new(
        line.p1.x + radians.cos() * length_pt,
        line.p1.y - radians.sin() * length_pt,
    );
    updated.validate().map_err(|error| error.to_string())?;
    commands::edit_object(document, object_id, updated).map_err(|error| error.to_string())
}

/// Build one `edit_object` command changing object opacity (`0..=1`).
pub fn opacity_command(
    document: &Document,
    object_id: &str,
    opacity: f64,
) -> Result<Command, String> {
    if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
        return Err("opacity must be within 0..=1".to_string());
    }
    let (_, object, _) = document
        .find_object(object_id)
        .ok_or_else(|| format!("unknown object {object_id}"))?;
    let mut updated = object.clone();
    updated.set_opacity(opacity);
    updated.validate().map_err(|error| error.to_string())?;
    commands::edit_object(document, object_id, updated).map_err(|error| error.to_string())
}

/// Right-hand properties sidebar.
pub struct PropertiesPanel {
    root: gtk4::Box,
    type_label: gtk4::Label,
    info_label: gtk4::Label,
    x: gtk4::SpinButton,
    y: gtk4::SpinButton,
    w: gtk4::SpinButton,
    h: gtk4::SpinButton,
    rotation: gtk4::SpinButton,
    opacity: gtk4::SpinButton,
    line_box: gtk4::Box,
    line_length: gtk4::SpinButton,
    line_angle: gtk4::SpinButton,
    lock_button: gtk4::Button,
    send_back: gtk4::Button,
    bring_front: gtk4::Button,
    unlock_all: gtk4::Button,
    syncing: Cell<bool>,
    signature: RefCell<String>,
    selected_id: RefCell<Option<String>>,
}

fn selection_signature(snapshot: &canvas::PropertiesSnapshot) -> String {
    let geometry = snapshot.selected.first().map(|object| {
        let bounds = object.bounds();
        (
            bounds.x.to_bits(),
            bounds.y.to_bits(),
            bounds.w.to_bits(),
            bounds.h.to_bits(),
            object
                .box_geometry()
                .map(|geometry| geometry.rotation.to_bits()),
        )
    });
    let line_endpoints = snapshot.selected.first().and_then(|object| match object {
        Object::Line(line) | Object::Arrow(line) => Some((
            line.p1.x.to_bits(),
            line.p1.y.to_bits(),
            line.p2.x.to_bits(),
            line.p2.y.to_bits(),
        )),
        _ => None,
    });
    format!(
        "{}:{:?}:{}:{:?}:{geometry:?}:{line_endpoints:?}:{}:{}",
        snapshot.active_page_index,
        snapshot
            .selected
            .iter()
            .map(|object| object.id())
            .collect::<Vec<_>>(),
        snapshot.page_count,
        snapshot
            .selected
            .first()
            .map(|object| object.opacity().to_bits()),
        snapshot.locked_count,
        snapshot.selection_locked
    )
}

impl PropertiesPanel {
    /// Build the panel and start its sync timer.
    pub fn new(state: &Rc<RefCell<canvas::Canvas>>, window: &gtk4::ApplicationWindow) -> Rc<Self> {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        root.add_css_class("properties-panel");
        root.set_width_request(220);
        root.set_margin_top(6);
        root.set_margin_bottom(6);
        root.set_margin_start(6);
        root.set_margin_end(6);
        let heading = gtk4::Label::new(Some("Properties"));
        heading.set_xalign(0.0);
        heading.add_css_class("heading");
        root.append(&heading);
        let type_label = gtk4::Label::new(Some("No selection"));
        type_label.set_xalign(0.0);
        type_label.set_wrap(true);
        root.append(&type_label);
        let info_label = gtk4::Label::new(None);
        info_label.set_xalign(0.0);
        info_label.set_wrap(true);
        info_label.add_css_class("dim-label");
        root.append(&info_label);

        let grid = gtk4::Grid::new();
        grid.set_row_spacing(5);
        grid.set_column_spacing(6);
        let mut spins = Vec::new();
        for (row, label) in [
            "X (pt)",
            "Y (pt)",
            "W (pt)",
            "H (pt)",
            "Rotation°",
            "Opacity %",
        ]
        .into_iter()
        .enumerate()
        {
            grid.attach(&gtk4::Label::new(Some(label)), 0, row as i32, 1, 1);
            let spin = if row == 4 {
                gtk4::SpinButton::with_range(-360000.0, 360000.0, 1.0)
            } else if row == 5 {
                gtk4::SpinButton::with_range(0.0, 100.0, 1.0)
            } else {
                gtk4::SpinButton::with_range(-100000.0, 100000.0, 0.5)
            };
            spin.set_digits(2);
            spin.set_sensitive(false);
            grid.attach(&spin, 1, row as i32, 1, 1);
            spins.push(spin);
        }
        root.append(&grid);
        let line_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let line_length = gtk4::SpinButton::with_range(0.01, 10000.0, 0.1);
        line_length.set_digits(2);
        let line_angle = gtk4::SpinButton::with_range(-360.0, 360.0, 1.0);
        line_angle.set_digits(1);
        let length_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        length_row.append(&gtk4::Label::new(Some("Length (cm)")));
        length_row.append(&line_length);
        let angle_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        angle_row.append(&gtk4::Label::new(Some("Angle (°)")));
        angle_row.append(&line_angle);
        line_box.append(&length_row);
        line_box.append(&angle_row);
        line_box.set_visible(false);
        root.append(&line_box);
        let lock_button = gtk4::Button::with_label("Lock");
        lock_button.set_tooltip_text(Some("Pin the selection (Ctrl+Shift+L)"));
        let send_back = gtk4::Button::with_label("Send to Back");
        send_back.set_tooltip_text(Some("Move the selection behind everything else"));
        let bring_front = gtk4::Button::with_label("Bring to Front");
        bring_front.set_tooltip_text(Some("Move the selection in front of everything else"));
        let unlock_all = gtk4::Button::with_label("Unlock All (0)");
        unlock_all.set_tooltip_text(Some("Remove every object lock"));
        unlock_all.set_visible(false);
        root.append(&lock_button);
        root.append(&send_back);
        root.append(&bring_front);
        root.append(&unlock_all);
        let extend = gtk4::Button::with_label("Extend Page…");
        let crop = gtk4::Button::with_label("Crop Image…");
        root.append(&extend);
        root.append(&crop);

        let panel = Rc::new(Self {
            root,
            type_label,
            info_label,
            x: spins[0].clone(),
            y: spins[1].clone(),
            w: spins[2].clone(),
            h: spins[3].clone(),
            rotation: spins[4].clone(),
            opacity: spins[5].clone(),
            line_box,
            line_length,
            line_angle,
            lock_button,
            send_back,
            bring_front,
            unlock_all,
            syncing: Cell::new(false),
            signature: RefCell::new(String::new()),
            selected_id: RefCell::new(None),
        });

        {
            let panel_weak = Rc::downgrade(&panel);
            let state = Rc::clone(state);
            let apply = move || {
                let Some(panel) = panel_weak.upgrade() else {
                    return;
                };
                if panel.syncing.get() {
                    return;
                }
                let id = panel.selected_id.borrow().clone();
                if let Some(id) = id {
                    let _ = canvas::apply_object_geometry(
                        &state,
                        &id,
                        panel.x.value(),
                        panel.y.value(),
                        panel.w.value(),
                        panel.h.value(),
                        panel.rotation.value(),
                    );
                }
            };
            panel.x.connect_value_changed(move |_| apply());
        }
        {
            let panel = Rc::clone(&panel);
            let state = Rc::clone(state);
            let spin = panel.y.clone();
            spin.connect_value_changed(move |_| {
                if !panel.syncing.get() {
                    if let Some(id) = panel.selected_id.borrow().clone() {
                        let _ = canvas::apply_object_geometry(
                            &state,
                            &id,
                            panel.x.value(),
                            panel.y.value(),
                            panel.w.value(),
                            panel.h.value(),
                            panel.rotation.value(),
                        );
                    }
                }
            });
        }
        {
            let panel = Rc::clone(&panel);
            let state = Rc::clone(state);
            let spin = panel.w.clone();
            spin.connect_value_changed(move |_| {
                if !panel.syncing.get() {
                    if let Some(id) = panel.selected_id.borrow().clone() {
                        let _ = canvas::apply_object_geometry(
                            &state,
                            &id,
                            panel.x.value(),
                            panel.y.value(),
                            panel.w.value(),
                            panel.h.value(),
                            panel.rotation.value(),
                        );
                    }
                }
            });
        }
        {
            let panel = Rc::clone(&panel);
            let state = Rc::clone(state);
            let spin = panel.h.clone();
            spin.connect_value_changed(move |_| {
                if !panel.syncing.get() {
                    if let Some(id) = panel.selected_id.borrow().clone() {
                        let _ = canvas::apply_object_geometry(
                            &state,
                            &id,
                            panel.x.value(),
                            panel.y.value(),
                            panel.w.value(),
                            panel.h.value(),
                            panel.rotation.value(),
                        );
                    }
                }
            });
        }
        {
            let panel = Rc::clone(&panel);
            let state = Rc::clone(state);
            let spin = panel.rotation.clone();
            spin.connect_value_changed(move |_| {
                if !panel.syncing.get() {
                    if let Some(id) = panel.selected_id.borrow().clone() {
                        let _ = canvas::apply_object_geometry(
                            &state,
                            &id,
                            panel.x.value(),
                            panel.y.value(),
                            panel.w.value(),
                            panel.h.value(),
                            panel.rotation.value(),
                        );
                    }
                }
            });
        }
        {
            let panel = Rc::clone(&panel);
            let state = Rc::clone(state);
            let spin = panel.opacity.clone();
            spin.connect_value_changed(move |_| {
                if !panel.syncing.get() {
                    if let Some(id) = panel.selected_id.borrow().clone() {
                        let _ = canvas::apply_object_opacity(
                            &state,
                            &id,
                            panel.opacity.value() / 100.0,
                        );
                    }
                }
            });
        }
        {
            let panel = Rc::clone(&panel);
            let state = Rc::clone(state);
            let spin = panel.line_length.clone();
            spin.connect_value_changed(move |_| {
                if !panel.syncing.get() {
                    let _ = canvas::apply_selected_line_geometry(
                        &state,
                        panel.line_length.value(),
                        panel.line_angle.value(),
                    );
                }
            });
        }
        {
            let panel = Rc::clone(&panel);
            let state = Rc::clone(state);
            let spin = panel.line_angle.clone();
            spin.connect_value_changed(move |_| {
                if !panel.syncing.get() {
                    let _ = canvas::apply_selected_line_geometry(
                        &state,
                        panel.line_length.value(),
                        panel.line_angle.value(),
                    );
                }
            });
        }
        {
            let state = Rc::clone(state);
            panel.lock_button.connect_clicked(move |_| {
                canvas::toggle_lock_selection(&state);
            });
        }
        {
            let state = Rc::clone(state);
            panel.send_back.connect_clicked(move |_| {
                canvas::send_selection_to_back(&state);
            });
        }
        {
            let state = Rc::clone(state);
            panel.bring_front.connect_clicked(move |_| {
                canvas::bring_selection_to_front(&state);
            });
        }
        {
            let state = Rc::clone(state);
            panel.unlock_all.connect_clicked(move |_| {
                canvas::unlock_all_locked(&state);
            });
        }
        {
            let state = Rc::clone(state);
            let window = window.clone();
            extend.connect_clicked(move |_| page_extension_dialog::open(&window, &state));
        }
        {
            let state = Rc::clone(state);
            let window = window.clone();
            crop.connect_clicked(move |_| {
                if let Some(image) = canvas::selected_image(&state) {
                    crop_dialog::open(&window, &state, image);
                }
            });
        }
        {
            let weak = Rc::downgrade(&panel);
            let state = Rc::clone(state);
            glib::timeout_add_local(Duration::from_millis(250), move || {
                if canvas::is_gesture_active(&state) {
                    return glib::ControlFlow::Continue;
                }
                if let Some(panel) = weak.upgrade() {
                    panel.refresh(&state);
                }
                glib::ControlFlow::Continue
            });
        }
        panel.refresh(state);
        panel
    }

    /// The panel root widget.
    #[must_use]
    pub fn widget(&self) -> &gtk4::Box {
        &self.root
    }

    /// Synchronise controls with the current selection/page without feedback loops.
    pub fn refresh(&self, state: &Rc<RefCell<canvas::Canvas>>) {
        let snapshot = canvas::properties_snapshot(state);
        let signature = selection_signature(&snapshot);
        let changed = *self.signature.borrow() != signature;
        if changed {
            *self.signature.borrow_mut() = signature;
            self.syncing.set(true);
            if snapshot.selected.len() == 1 {
                let object = &snapshot.selected[0];
                self.type_label
                    .set_text(&format!("{} · {}", object.object_type(), object.id()));
                self.info_label.set_text(&format!(
                    "Page {} / {}",
                    snapshot.active_page_index + 1,
                    snapshot.page_count.max(1)
                ));
                let has_geometry = object.box_geometry().is_some();
                if let Some(geometry) = object.box_geometry() {
                    self.x.set_value(geometry.rect.x);
                    self.y.set_value(geometry.rect.y);
                    self.w.set_value(geometry.rect.w);
                    self.h.set_value(geometry.rect.h);
                    self.rotation.set_value(geometry.rotation);
                }
                self.opacity.set_value(object.opacity() * 100.0);
                *self.selected_id.borrow_mut() = Some(object.id().to_string());
                for spin in [&self.x, &self.y, &self.w, &self.h, &self.rotation] {
                    spin.set_sensitive(has_geometry);
                }
                self.opacity.set_sensitive(true);
                if let Object::Line(line) | Object::Arrow(line) = object {
                    let (length_cm, angle) = canvas::line_length_angle(line);
                    self.line_length.set_value(length_cm);
                    self.line_angle.set_value(angle);
                    self.line_box.set_visible(true);
                } else {
                    self.line_box.set_visible(false);
                }
            } else {
                self.type_label.set_text(if snapshot.selected.is_empty() {
                    "No selection"
                } else {
                    "Multiple selection"
                });
                self.info_label.set_text(&format!(
                    "Page {} / {} · {:.1} × {:.1} mm{}",
                    snapshot.active_page_index + 1,
                    snapshot.page_count.max(1),
                    snapshot.page_size_mm.0,
                    snapshot.page_size_mm.1,
                    if snapshot.page_is_pdf {
                        " · PDF"
                    } else {
                        " · Blank"
                    }
                ));
                *self.selected_id.borrow_mut() = None;
                self.line_box.set_visible(false);
                for spin in [
                    &self.x,
                    &self.y,
                    &self.w,
                    &self.h,
                    &self.rotation,
                    &self.opacity,
                ] {
                    spin.set_sensitive(false);
                }
            }
            self.lock_button.set_label(if snapshot.selection_locked {
                "Unlock"
            } else {
                "Lock"
            });
            self.lock_button
                .set_sensitive(!snapshot.selected.is_empty());
            self.send_back.set_sensitive(!snapshot.selected.is_empty());
            self.bring_front
                .set_sensitive(!snapshot.selected.is_empty());
            self.unlock_all
                .set_label(&format!("Unlock All ({})", snapshot.locked_count));
            self.unlock_all.set_visible(snapshot.locked_count > 0);
            self.syncing.set(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::commands::UndoStack;
    use skrivelio_core::geometry::Rect;
    use skrivelio_core::model::{Object, Page};

    fn document() -> Document {
        let mut document = Document::default();
        let mut page = Page::with_id("p", (210.0, 297.0));
        page.objects
            .push(Object::rect("r", Rect::new(10.0, 20.0, 30.0, 40.0)));
        document.insert_page(page, None).unwrap();
        document
    }

    #[test]
    fn geometry_command_updates_and_undoes() {
        let mut document = document();
        let command = geometry_command(&document, "r", 11.0, 22.0, 33.0, 44.0, 12.0).unwrap();
        let mut undo = UndoStack::default();
        assert!(undo.do_command(command, &mut document, None, None).unwrap());
        let (_, object, _) = document.find_object("r").unwrap();
        let geometry = object.box_geometry().unwrap();
        assert_eq!(geometry.rect, Rect::new(11.0, 22.0, 33.0, 44.0));
        assert!((geometry.rotation - 12.0).abs() < 1e-9);
        document.validate(None).unwrap();
        assert!(undo.undo(&mut document).unwrap());
        let (_, object, _) = document.find_object("r").unwrap();
        assert_eq!(
            object.box_geometry().unwrap().rect,
            Rect::new(10.0, 20.0, 30.0, 40.0)
        );
    }

    #[test]
    fn line_geometry_command_is_exact_and_undoes() {
        let mut document = document();
        let line = Object::Line(skrivelio_core::model::LineObject::new_line(
            "l",
            skrivelio_core::geometry::Point::new(10.0, 20.0),
            skrivelio_core::geometry::Point::new(20.0, 20.0),
        ));
        document
            .pages
            .get_mut("p")
            .unwrap()
            .objects
            .push(line.clone());
        let command = line_geometry_command(&document, "l", 5.0, 30.0).unwrap();
        let mut undo = UndoStack::default();
        assert!(undo.do_command(command, &mut document, None, None).unwrap());
        let (_, object, _) = document.find_object("l").unwrap();
        match object {
            Object::Line(line) => {
                let length = skrivelio_core::units::mm_to_pt(50.0);
                let radians = 30.0_f64.to_radians();
                assert!((line.p1.x - 10.0).abs() < 1e-9);
                assert!((line.p1.y - 20.0).abs() < 1e-9);
                assert!((line.p2.x - (10.0 + radians.cos() * length)).abs() < 1e-4);
                assert!((line.p2.y - (20.0 - radians.sin() * length)).abs() < 1e-4);
            }
            _ => panic!("expected line"),
        }
        assert!(undo.undo(&mut document).unwrap());
        assert_eq!(document.find_object("l").unwrap().1, &line);
    }

    #[test]
    fn selection_signature_tracks_line_endpoint_direction() {
        let line = |p1: (f64, f64), p2: (f64, f64)| {
            Object::Line(skrivelio_core::model::LineObject::new_line(
                "l",
                skrivelio_core::geometry::Point::new(p1.0, p1.1),
                skrivelio_core::geometry::Point::new(p2.0, p2.1),
            ))
        };
        let snapshot = |object: Object| canvas::PropertiesSnapshot {
            selected: vec![object],
            active_page_index: 0,
            page_count: 1,
            page_size_mm: (210.0, 297.0),
            page_is_pdf: false,
            locked_count: 0,
            selection_locked: false,
        };
        let forward = selection_signature(&snapshot(line((10.0, 10.0), (50.0, 50.0))));
        let reverse = selection_signature(&snapshot(line((50.0, 50.0), (10.0, 10.0))));
        assert_ne!(
            forward, reverse,
            "flipping a diagonal line 180 degrees keeps bounds but must refresh the panel"
        );
    }

    #[test]
    fn opacity_command_updates_and_undoes() {
        let mut document = document();
        let command = opacity_command(&document, "r", 0.35).unwrap();
        let mut undo = UndoStack::default();
        assert!(undo.do_command(command, &mut document, None, None).unwrap());
        assert!((document.find_object("r").unwrap().1.opacity() - 0.35).abs() < 1e-9);
        assert!(undo.undo(&mut document).unwrap());
        assert!((document.find_object("r").unwrap().1.opacity() - 1.0).abs() < 1e-9);
    }
}
