//! `skrivelio-core` — pure-Rust document model, geometry, serialization, undo and project archive.
//!
//! This crate intentionally has **zero GUI/rendering dependencies**. It mirrors the reference
//! `visual-editor/core/` Python package and preserves the v1 `.techdoc` JSON schema, while writing
//! Skrivelio's own `.skrivelio` archives.
//!
//! Every mutating user action is expected to produce exactly one [`commands::Command`]; UI and
//! tools never mutate a [`model::Document`] directly.

#![deny(missing_docs)]

pub mod commands;
pub mod equations;
pub mod geometry;
pub mod ids;
pub mod images;
pub mod model;
pub mod object_clipboard;
pub mod page_extension;
pub mod project;
pub mod selection;
pub mod serialize;
pub mod strokes;
pub mod text_clipboard;
pub mod text_model;
pub mod transform;
pub mod units;

pub use commands::{Command, CommandError, UndoStack};
pub use geometry::{PageTransform, Point, Rect};
pub use model::{Document, Object, Page, PageBackground};
pub use project::{Asset, Project, ProjectError};
pub use serialize::{SerializationError, CURRENT_SCHEMA_VERSION};
pub use text_model::{MathRun, Run, RunStyle, TextBlock, TextBoxContent, TextModelError, TextRun};

#[cfg(test)]
mod tests {
    #[test]
    fn crate_exports_are_available() {
        let document = crate::Document::with_blank_page((210.0, 297.0));
        assert_eq!(document.page_order.len(), 1);
    }
}
