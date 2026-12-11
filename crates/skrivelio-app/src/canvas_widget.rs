//! Minimal GPU-composited canvas widget.
//!
//! GTK snapshots the canvas directly on the GPU: the callback installed with
//! [`CanvasWidget::set_snapshot_func`] appends cached page textures and tight Cairo overlays to a
//! [`gtk4::Snapshot`] instead of uploading a full-viewport CPU surface every frame.

use gtk4::glib;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use std::cell::RefCell;

type SnapshotFunc = Box<dyn Fn(&CanvasWidget, &gtk4::Snapshot, f32, f32)>;

mod imp {
    use super::*;

    pub struct CanvasWidget {
        pub snapshot_func: RefCell<Option<SnapshotFunc>>,
    }

    impl Default for CanvasWidget {
        fn default() -> Self {
            Self {
                snapshot_func: RefCell::new(None),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CanvasWidget {
        const NAME: &'static str = "SkrivelioCanvasWidget";
        type Type = super::CanvasWidget;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for CanvasWidget {}

    impl WidgetImpl for CanvasWidget {
        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let widget = self.obj();
            let width = widget.width() as f32;
            let height = widget.height() as f32;
            if let Some(func) = self.snapshot_func.borrow().as_ref() {
                func(&widget, snapshot, width, height);
            }
        }
    }
}

glib::wrapper! {
    /// GPU-composited drawing canvas.
    pub struct CanvasWidget(ObjectSubclass<imp::CanvasWidget>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl Default for CanvasWidget {
    fn default() -> Self {
        Self::new()
    }
}

impl CanvasWidget {
    /// Create an expanding, focusable canvas widget.
    #[must_use]
    pub fn new() -> Self {
        let widget: Self = glib::Object::builder().build();
        widget.set_focusable(true);
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        widget.set_overflow(gtk4::Overflow::Hidden);
        widget
    }

    /// Install the snapshot callback invoked for every GPU frame.
    pub fn set_snapshot_func(
        &self,
        func: impl Fn(&CanvasWidget, &gtk4::Snapshot, f32, f32) + 'static,
    ) {
        *self.imp().snapshot_func.borrow_mut() = Some(Box::new(func));
    }
}
