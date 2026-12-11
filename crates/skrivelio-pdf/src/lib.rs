//! `skrivelio-pdf` — PDF inspection, PDFium rasterization, vector overlay generation and
//! non-rasterizing composition.
//!
//! This crate has zero GTK/Cairo/Pango dependencies so it can be used by headless export tools and
//! by the desktop application.

#![deny(missing_docs)]

pub mod compose;
pub mod document_export;
pub mod error;
pub mod export_objects;
pub mod info;
pub mod overlay;
pub mod render;

pub use compose::{compose_pdf_bytes, compose_pdf_file, overlay_transform, ComposeReport};
pub use document_export::{
    export_document_pdf, extract_pdf_page, merge_pdf_pages, write_pdf_atomic,
};
pub use error::PdfError;
pub use export_objects::export_page_overlay;
pub use info::{inspect_document, inspect_pdf, inspect_pdf_bytes, Box4, PdfInfo, PdfPageInfo};
pub use overlay::{Overlay, StrokeStyle};
pub use render::{resolve_pdfium_library, PdfRenderer, RenderedImage};
