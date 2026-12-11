//! Page thumbnails for the page sidebar (M6).
//!
//! Thumbnails share the real page composite path (text, math, images, PDF background) instead of a
//! separate renderer, so what the sidebar shows is exactly what the canvas shows.

use crate::error::RenderError;
use crate::page_cache::{BackgroundLayer, PageCache, PageRender};
use skrivelio_core::model::Page;

/// Default thumbnail width in pixels.
pub const DEFAULT_THUMB_WIDTH_PX: u32 = 160;

/// Render a page thumbnail at a target width, returning the device-resolution surface.
pub fn render_thumbnail(
    cache: &mut PageCache,
    page: &Page,
    revision: u64,
    target_width_px: u32,
    background: Option<&BackgroundLayer<'_>>,
) -> Result<PageRender, RenderError> {
    cache.render_thumbnail(page, revision, target_width_px, background)
}
