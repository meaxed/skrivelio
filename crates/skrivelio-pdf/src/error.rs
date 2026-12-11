//! Errors produced by `skrivelio-pdf`.

use std::path::PathBuf;
use thiserror::Error;

/// Errors produced by PDF inspection, rendering, overlay generation or composition.
#[derive(Debug, Error)]
pub enum PdfError {
    /// Filesystem failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// `lopdf` failed to read or write a PDF.
    #[error("PDF error: {0}")]
    Lopdf(#[from] lopdf::Error),
    /// PDFium failed to load or render.
    #[error("PDFium error: {0}")]
    Pdfium(#[from] pdfium_render::prelude::PdfiumError),
    /// `krilla` failed to generate the overlay.
    #[error("vector PDF generation failed: {0}")]
    Krilla(String),
    /// The export was cancelled by the caller.
    #[error("export cancelled")]
    Cancelled,
    /// The PDF structure is malformed or unsupported.
    #[error("invalid PDF: {0}")]
    Invalid(String),
    /// A specific page does not exist.
    #[error("page {page} is out of range (document has {count} pages)")]
    PageOutOfRange {
        /// Requested zero-based page index.
        page: usize,
        /// Number of pages in the document.
        count: usize,
    },
    /// `/Rotate` was not a multiple of 90.
    #[error("unsupported /Rotate value {0}")]
    UnsupportedRotation(i64),
    /// The requested export page is smaller than the source's visual size.
    #[error(
        "requested page size {requested:?} is smaller than source visual size {source_size:?}"
    )]
    PageTooSmall {
        /// Requested visual size in points.
        requested: (f64, f64),
        /// Source visual size in points.
        source_size: (f64, f64),
    },
    /// Page extension geometry was invalid.
    #[error("page extension failed: {0}")]
    PageExtension(#[from] skrivelio_core::page_extension::PageExtensionError),
    /// An SVG could not be parsed or painted as vectors.
    #[error("SVG error: {0}")]
    Svg(String),
    /// No usable font was found for embedded text.
    #[error("font error: {0}")]
    Font(String),
    /// An image could not be embedded.
    #[error("image error: {0}")]
    Image(String),
    /// `libpdfium.so` could not be found.
    #[error(
        "libpdfium.so not found. Run ./scripts/fetch-pdfium.sh or place a build from \
         bblanchon/pdfium-binaries at ./lib/libpdfium.so or $HOME/.local/lib/libpdfium.so, \
         or set SKRIVELIO_PDFIUM_PATH. Searched: {searched:?}"
    )]
    LibraryNotFound {
        /// Paths that were checked before falling back to the system loader.
        searched: Vec<PathBuf>,
    },
}
