//! Rendering errors shared by the canvas painter, page cache and background worker.

use thiserror::Error;

/// Errors produced by `skrivelio-render`.
#[derive(Debug, Error)]
pub enum RenderError {
    /// Cairo failed to allocate or paint a surface.
    #[error("cairo error: {0}")]
    Cairo(#[from] cairo::Error),
    /// Filesystem failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// A math expression could not be resolved.
    #[error("math error: {0}")]
    Math(#[from] skrivelio_math::MathError),
    /// PDFium, lopdf or PDF composition failed.
    #[error("PDF error: {0}")]
    Pdf(#[from] skrivelio_pdf::PdfError),
    /// An image asset could not be decoded.
    #[error("image error: {0}")]
    Image(String),
    /// A background worker request could not be queued.
    #[error("PDF background worker error: {0}")]
    Worker(String),
    /// The document or geometry is not renderable.
    #[error("invalid render input: {0}")]
    Invalid(String),
}
