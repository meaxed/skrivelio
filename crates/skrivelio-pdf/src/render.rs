//! PDFium background rasterization.
//!
//! PDFium is loaded from `SKRIVELIO_PDFIUM_PATH`, `<workspace>/lib/libpdfium.so`,
//! `$HOME/.local/lib/libpdfium.so`, or the system library search path (in that order).

use crate::error::PdfError;
use pdfium_render::prelude::{PdfDocument, PdfRenderConfig, Pdfium, PdfiumLibraryBindings};
use std::path::{Path, PathBuf};

/// RGBA pixels rendered from a PDF page.
#[derive(Clone, Debug)]
pub struct RenderedImage {
    /// Pixel width.
    pub width_px: u32,
    /// Pixel height.
    pub height_px: u32,
    /// Row-major RGBA bytes.
    pub rgba: Vec<u8>,
}

impl RenderedImage {
    /// Number of pixels that are not fully transparent or near-white.
    #[must_use]
    pub fn non_white_pixels(&self) -> usize {
        self.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] > 8 && !(pixel[0] > 245 && pixel[1] > 245 && pixel[2] > 245))
            .count()
    }

    /// True when the render contains only transparent or near-white pixels.
    #[must_use]
    pub fn is_blank(&self) -> bool {
        self.non_white_pixels() == 0
    }
}

/// Resolve the PDFium dynamic library path.
///
/// Returns `None` when no explicit file/directory override exists; the caller then tries the
/// system loader.
pub fn resolve_pdfium_library() -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut searched = Vec::new();
    if let Ok(value) = std::env::var("SKRIVELIO_PDFIUM_PATH") {
        let path = PathBuf::from(value);
        if path.is_file() {
            return (Some(path), searched);
        }
        if path.is_dir() {
            let candidate = path.join("libpdfium.so");
            searched.push(candidate.clone());
            if candidate.is_file() {
                return (Some(candidate), searched);
            }
        } else {
            searched.push(path);
        }
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let workspace_candidate = workspace.join("lib").join("libpdfium.so");
    searched.push(workspace_candidate.clone());
    if workspace_candidate.is_file() {
        return (Some(workspace_candidate), searched);
    }
    if let Ok(home) = std::env::var("HOME") {
        let home_candidate = PathBuf::from(home)
            .join(".local")
            .join("lib")
            .join("libpdfium.so");
        searched.push(home_candidate.clone());
        if home_candidate.is_file() {
            return (Some(home_candidate), searched);
        }
    }
    (None, searched)
}

/// A PDFium instance used to render background pages.
pub struct PdfRenderer {
    pdfium: Pdfium,
    /// Path used to load PDFium (`None` when using the system loader).
    pub library_path: Option<PathBuf>,
}

impl PdfRenderer {
    /// Load PDFium from the first available candidate or the system loader.
    pub fn new() -> Result<Self, PdfError> {
        let (candidate, searched) = resolve_pdfium_library();
        if let Some(path) = candidate {
            let bindings: Box<dyn PdfiumLibraryBindings> = Pdfium::bind_to_library(&path)?;
            return Ok(Self {
                pdfium: Pdfium::new(bindings),
                library_path: Some(path),
            });
        }
        match Pdfium::bind_to_system_library() {
            Ok(bindings) => Ok(Self {
                pdfium: Pdfium::new(bindings),
                library_path: None,
            }),
            Err(_) => Err(PdfError::LibraryNotFound { searched }),
        }
    }

    /// Render one page from a PDF file to RGBA pixels.
    pub fn render_file(
        &self,
        path: &Path,
        page_index: usize,
        width_px: u32,
        height_px: u32,
        render_annotations: bool,
    ) -> Result<RenderedImage, PdfError> {
        let document = self.pdfium.load_pdf_from_file(path, None)?;
        render_document(
            &document,
            page_index,
            width_px,
            height_px,
            render_annotations,
        )
    }

    /// Render one page from PDF bytes to RGBA pixels.
    pub fn render_bytes(
        &self,
        bytes: &[u8],
        page_index: usize,
        width_px: u32,
        height_px: u32,
        render_annotations: bool,
    ) -> Result<RenderedImage, PdfError> {
        let document = self.pdfium.load_pdf_from_byte_slice(bytes, None)?;
        render_document(
            &document,
            page_index,
            width_px,
            height_px,
            render_annotations,
        )
    }
}

fn render_document(
    document: &PdfDocument<'_>,
    page_index: usize,
    width_px: u32,
    height_px: u32,
    render_annotations: bool,
) -> Result<RenderedImage, PdfError> {
    let count = document.pages().len() as usize;
    if page_index >= count {
        return Err(PdfError::PageOutOfRange {
            page: page_index,
            count,
        });
    }
    let page = document.pages().get(page_index as i32)?;
    let config = PdfRenderConfig::new()
        .set_target_size(width_px as i32, height_px as i32)
        .render_annotations(render_annotations);
    let bitmap = page.render_with_config(&config)?;
    Ok(RenderedImage {
        width_px: bitmap.width() as u32,
        height_px: bitmap.height() as u32,
        rgba: bitmap.as_rgba_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_workspace_library() {
        let (candidate, _searched) = resolve_pdfium_library();
        assert!(
            candidate.is_some(),
            "workspace libpdfium.so should be present"
        );
    }
}
