//! Errors produced by the MathJax client, parser and rasterizer.

use thiserror::Error;

/// Errors produced by `skrivelio-math`.
#[derive(Debug, Error)]
pub enum MathError {
    /// The configured `mathsvc.mjs` script does not exist.
    #[error("math service script not found: {0}")]
    ScriptNotFound(String),
    /// `mathjax-full` is not installed next to the service script.
    #[error("mathjax-full is not installed; run `npm ci` in mathsvc/")]
    MathjaxNotInstalled,
    /// The Node process did not emit its startup line in time.
    #[error("math service did not become ready in time")]
    NotReady,
    /// A request did not receive a response in time.
    #[error("math service request timed out")]
    Timeout,
    /// The Node process is not running after repeated restarts.
    #[error("math service is not running{0}")]
    NotRunning(String),
    /// Writing the request line failed.
    #[error("math service write failed: {0}")]
    Write(String),
    /// Reading/starting the child process failed.
    #[error("math service I/O error: {0}")]
    Io(String),
    /// Empty LaTeX source is rejected before contacting the service.
    #[error("empty math source")]
    EmptySource,
    /// The SVG had no `viewBox` attribute.
    #[error("MathJax SVG has no viewBox")]
    MissingViewBox,
    /// The `viewBox` was malformed or had non-positive width/height.
    #[error("invalid viewBox: {0}")]
    InvalidViewBox(String),
    /// The MathJax output did not contain an `<svg>` element.
    #[error("MathJax output contains no <svg> element")]
    NoSvgElement,
    /// The service returned malformed output.
    #[error("invalid math service response: {0}")]
    Protocol(String),
    /// MathJax itself reported an error for the source.
    #[error("MathJax error: {0}")]
    Mathjax(String),
    /// Parsing or rasterizing the SVG failed.
    #[error("SVG error: {0}")]
    Svg(String),
    /// Encoding a PNG failed.
    #[error("PNG encode failed: {0}")]
    Png(String),
}

impl From<std::io::Error> for MathError {
    fn from(error: std::io::Error) -> Self {
        MathError::Io(error.to_string())
    }
}
