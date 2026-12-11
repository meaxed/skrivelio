//! Collapsible page-thumbnail sidebar with page-management actions.

use crate::canvas;
use crate::page_extension_dialog;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

const THUMB_WIDTH_PX: u32 = 140;

/// Page sidebar widget and its thumbnail cache.
pub struct PageSidebar {
    root: gtk4::Box,
    list: gtk4::ListBox,
    rows: RefCell<Vec<gtk4::ListBoxRow>>,
    signature: RefCell<String>,
    thumbnails: RefCell<HashMap<String, (u64, gtk4::gdk::Texture)>>,
    pending_pdf: RefCell<std::collections::HashSet<String>>,
    syncing: Cell<bool>,
    status: gtk4::Label,
}

impl PageSidebar {
    /// Build the sidebar and start its low-frequency refresh timer.
    pub fn new(state: &Rc<RefCell<canvas::Canvas>>, window: &gtk4::ApplicationWindow) -> Rc<Self> {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        root.add_css_class("sidebar");
        root.set_width_request(204);
        root.set_margin_top(4);
        root.set_margin_bottom(4);
        root.set_margin_start(4);
        root.set_margin_end(4);

        let heading = gtk4::Label::new(Some("Pages"));
        heading.set_xalign(0.0);
        heading.add_css_class("heading");
        root.append(&heading);

        let list = gtk4::ListBox::new();
        list.set_selection_mode(gtk4::SelectionMode::Single);
        let scroll = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&list)
            .build();
        root.append(&scroll);

        let actions = gtk4::Grid::new();
        actions.set_row_spacing(4);
        actions.set_column_spacing(4);
        actions.set_column_homogeneous(true);
        let add = gtk4::Button::with_label("+ Page");
        add.set_tooltip_text(Some("Add a blank page matching the active page"));
        let duplicate = gtk4::Button::with_label("Dup");
        duplicate.set_tooltip_text(Some("Duplicate the active page"));
        let delete = gtk4::Button::with_label("Del");
        delete.set_tooltip_text(Some("Delete the active page"));
        let up = gtk4::Button::with_label("↑");
        up.set_tooltip_text(Some("Move page up"));
        let down = gtk4::Button::with_label("↓");
        down.set_tooltip_text(Some("Move page down"));
        let extend = gtk4::Button::with_label("Extend…");
        extend.set_tooltip_text(Some("Add blank space right/below (FR-DOC-13)"));
        actions.attach(&add, 0, 0, 1, 1);
        actions.attach(&duplicate, 1, 0, 1, 1);
        actions.attach(&delete, 2, 0, 1, 1);
        actions.attach(&up, 0, 1, 1, 1);
        actions.attach(&down, 1, 1, 1, 1);
        actions.attach(&extend, 2, 1, 1, 1);
        root.append(&actions);

        let status = gtk4::Label::new(Some(""));
        status.set_xalign(0.0);
        status.add_css_class("dim-label");
        root.append(&status);

        let sidebar = Rc::new(Self {
            root,
            list,
            rows: RefCell::new(Vec::new()),
            signature: RefCell::new(String::new()),
            thumbnails: RefCell::new(HashMap::new()),
            pending_pdf: RefCell::new(std::collections::HashSet::new()),
            syncing: Cell::new(false),
            status,
        });

        {
            let weak = Rc::downgrade(&sidebar);
            let state = Rc::clone(state);
            sidebar.list.connect_row_selected(move |_list, row| {
                let Some(sidebar) = weak.upgrade() else {
                    return;
                };
                if sidebar.syncing.get() {
                    return;
                }
                if let Some(row) = row {
                    let index = row.index().max(0) as usize;
                    canvas::go_to_page(&state, index);
                    sidebar.refresh(&state);
                }
            });
        }
        {
            let state = Rc::clone(state);
            add.connect_clicked(move |_| {
                canvas::add_page_after_active(&state);
            });
        }
        {
            let state = Rc::clone(state);
            duplicate.connect_clicked(move |_| {
                canvas::duplicate_active_page(&state);
            });
        }
        {
            let state = Rc::clone(state);
            delete.connect_clicked(move |_| {
                canvas::delete_active_page(&state);
            });
        }
        {
            let state = Rc::clone(state);
            up.connect_clicked(move |_| {
                canvas::move_active_page(&state, -1);
            });
        }
        {
            let state = Rc::clone(state);
            down.connect_clicked(move |_| {
                canvas::move_active_page(&state, 1);
            });
        }
        {
            let state = Rc::clone(state);
            let window = window.clone();
            extend.connect_clicked(move |_| {
                page_extension_dialog::open(&window, &state);
            });
        }
        {
            let weak = Rc::downgrade(&sidebar);
            let state = Rc::clone(state);
            glib::timeout_add_local(Duration::from_millis(350), move || {
                if canvas::is_gesture_active(&state) {
                    return glib::ControlFlow::Continue;
                }
                if let Some(sidebar) = weak.upgrade() {
                    sidebar.refresh(&state);
                }
                glib::ControlFlow::Continue
            });
        }
        sidebar.refresh(state);
        sidebar
    }

    /// The sidebar root widget.
    #[must_use]
    pub fn widget(&self) -> &gtk4::Box {
        &self.root
    }

    /// Rebuild/list pages when their ids, sizes or revisions changed, and keep selection in sync.
    pub fn refresh(&self, state: &Rc<RefCell<canvas::Canvas>>) {
        self.syncing.set(true);
        let (summaries, active_index) = canvas::page_summaries(state);
        let signature = summaries
            .iter()
            .map(|page| {
                format!(
                    "{}:{}:{:.3}:{:.3}:{}",
                    page.id, page.revision, page.size_mm.0, page.size_mm.1, page.is_pdf
                )
            })
            .collect::<Vec<_>>()
            .join("|");
        let rebuild =
            *self.signature.borrow() != signature || !self.pending_pdf.borrow().is_empty();
        if rebuild {
            while let Some(child) = self.list.first_child() {
                self.list.remove(&child);
            }
            self.rows.borrow_mut().clear();
            for (index, page) in summaries.iter().enumerate() {
                let row = gtk4::ListBoxRow::new();
                let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                content.set_margin_top(4);
                content.set_margin_bottom(4);
                content.set_margin_start(4);
                content.set_margin_end(4);
                let texture = self.thumbnail(state, page);
                let image = gtk4::Image::new();
                image.set_size_request(THUMB_WIDTH_PX as i32, -1);
                if let Some(texture) = texture {
                    image.set_paintable(Some(&texture));
                }
                content.append(&image);
                let badge = if page.is_pdf { "  PDF" } else { "" };
                let label = gtk4::Label::new(Some(&format!(
                    "Page {}\n{:.0} × {:.0} mm{}",
                    index + 1,
                    page.size_mm.0,
                    page.size_mm.1,
                    badge
                )));
                label.set_xalign(0.0);
                label.set_wrap(true);
                content.append(&label);
                row.set_child(Some(&content));
                self.list.append(&row);
                self.rows.borrow_mut().push(row);
            }
            *self.signature.borrow_mut() = signature;
        }

        if let Some(row) = self.rows.borrow().get(active_index) {
            if self.list.selected_row().as_ref() != Some(row) {
                self.list.select_row(Some(row));
            }
        }
        self.syncing.set(false);
        self.status
            .set_text(&format!("{} page(s)", summaries.len()));
    }

    fn thumbnail(
        &self,
        state: &Rc<RefCell<canvas::Canvas>>,
        page: &canvas::PageSummary,
    ) -> Option<gtk4::gdk::Texture> {
        if let Some((revision, texture)) = self.thumbnails.borrow().get(&page.id) {
            if *revision == page.revision {
                return Some(texture.clone());
            }
        }
        let (png, pending) = canvas::thumbnail_png_status(state, &page.id, THUMB_WIDTH_PX)?;
        let texture = gtk4::gdk::Texture::from_bytes(&glib::Bytes::from_owned(png)).ok()?;
        if pending {
            self.pending_pdf.borrow_mut().insert(page.id.clone());
        } else {
            self.pending_pdf.borrow_mut().remove(&page.id);
            self.thumbnails
                .borrow_mut()
                .insert(page.id.clone(), (page.revision, texture.clone()));
        }
        Some(texture)
    }
}
