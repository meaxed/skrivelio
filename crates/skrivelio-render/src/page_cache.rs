//! Page composite cache with an LRU byte budget and PDF background composition.
//!
//! Pages are rendered into device-resolution Cairo surfaces. During a zoom gesture callers pass a
//! zoom bucket (never smaller than the requested zoom), so cached rasters are downscaled rather than
//! upscaled. PDF backgrounds are always anchored at the page's top-left and clipped to the page;
//! they are never stretched over an extended page.

use crate::error::RenderError;
use crate::image_render::{rgba_to_premultiplied_bgra, ImageCache};
use crate::math_raster::paint_surface_aligned;
use crate::object_painter::{paint_objects, PaintContext};
use crate::pdf_worker::PdfRenderKey;
use skrivelio_core::model::Page;
use skrivelio_core::page_extension::background_rect;
use skrivelio_math::MathClient;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

/// Default page-surface cache budget in bytes.
pub const DEFAULT_PAGE_BUDGET_BYTES: usize = 128 * 1024 * 1024;
/// Maximum number of cached PDF rasters (multiple sizes are kept for zoom transitions).
const MAX_PDF_ENTRIES: usize = 16;
/// PDF raster cache budget in bytes.
const PDF_BUDGET_BYTES: usize = 96 * 1024 * 1024;

/// Cache identity of one rendered page surface.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageCacheKey {
    /// Persistent page id.
    pub page_id: String,
    /// Document revision (invalidated on edits).
    pub revision: u64,
    /// Zoom rounded to 1/10000.
    pub zoom_key: i64,
    /// DPR rounded to 1/1000.
    pub dpr_key: i64,
}

impl PageCacheKey {
    /// Build a key from a page id, revision, zoom and DPR.
    #[must_use]
    pub fn new(page_id: impl Into<String>, revision: u64, zoom: f64, dpr: f64) -> Self {
        Self {
            page_id: page_id.into(),
            revision,
            zoom_key: (zoom * 10_000.0).round() as i64,
            dpr_key: (dpr * 1_000.0).round() as i64,
        }
    }
}

/// Description of the PDF background layer of a page.
#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundLayer<'a> {
    /// Asset SHA-256.
    pub asset_sha: &'a str,
    /// Zero-based source page index.
    pub source_page: usize,
    /// Visual source page size in points (rotation applied).
    pub source_size_pt: (f64, f64),
    /// Whether annotations should be visible.
    pub render_annotations: bool,
}

impl BackgroundLayer<'_> {
    /// Cache key for this background.
    #[must_use]
    pub fn key(&self) -> PdfRenderKey {
        PdfRenderKey::new(self.asset_sha, self.source_page)
    }

    /// Device-pixel target size for a given zoom and DPR.
    #[must_use]
    pub fn target_size(&self, zoom: f64, dpr: f64) -> (u32, u32) {
        let scale = (zoom * dpr).max(1e-6);
        (
            (self.source_size_pt.0 * scale).ceil().max(1.0) as u32,
            (self.source_size_pt.1 * scale).ceil().max(1.0) as u32,
        )
    }
}

/// Result of a page composite request.
#[derive(Clone, Debug)]
pub struct PageRender {
    /// Device-resolution page surface.
    pub surface: cairo::ImageSurface,
    /// Monotonic identity of the underlying surface (stable across cache hits).
    pub surface_id: u64,
    /// Surface width in device pixels.
    pub width_px: u32,
    /// Surface height in device pixels.
    pub height_px: u32,
    /// True when the PDF background is still being rasterized.
    pub pending_pdf: bool,
    /// True when the surface came from the cache.
    pub cache_hit: bool,
}

struct PageEntry {
    key: PageCacheKey,
    surface: cairo::ImageSurface,
    surface_id: u64,
    bytes: usize,
}

struct PdfEntry {
    key: PdfRenderKey,
    width_px: u32,
    height_px: u32,
    surface: cairo::ImageSurface,
    bytes: usize,
}

/// Single-slot cache for a page rendered while omitting dragged objects.
struct ExcludedBaseEntry {
    page_id: String,
    revision: u64,
    zoom_key: u32,
    dpr_key: u32,
    excluded_ids: Vec<String>,
    pdf_ready: bool,
    surface: Rc<cairo::ImageSurface>,
    surface_id: u64,
    width_px: u32,
    height_px: u32,
}

/// LRU cache of page composites plus the decoded image and PDF raster caches used to build them.
pub struct PageCache {
    entries: VecDeque<PageEntry>,
    bytes: usize,
    budget: usize,
    pdf_entries: VecDeque<PdfEntry>,
    pdf_bytes: usize,
    math: MathClient,
    images: ImageCache,
    excluded_base: Option<ExcludedBaseEntry>,
    next_surface_id: u64,
}

impl PageCache {
    /// Create a cache with the default budget.
    #[must_use]
    pub fn new(math: MathClient) -> Self {
        Self::with_budget(math, DEFAULT_PAGE_BUDGET_BYTES)
    }

    /// Create a cache with an explicit byte budget.
    #[must_use]
    pub fn with_budget(math: MathClient, budget: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            budget,
            pdf_entries: VecDeque::new(),
            pdf_bytes: 0,
            math,
            images: ImageCache::new(),
            excluded_base: None,
            next_surface_id: 0,
        }
    }

    fn allocate_surface_id(&mut self) -> u64 {
        self.next_surface_id = self.next_surface_id.wrapping_add(1);
        self.next_surface_id
    }

    /// Mutable access to the math client (for warm-up and diagnostics).
    #[must_use]
    pub fn math_mut(&mut self) -> &mut MathClient {
        &mut self.math
    }

    /// Mutable access to the decoded image cache (set the asset provider here).
    #[must_use]
    pub fn images_mut(&mut self) -> &mut ImageCache {
        &mut self.images
    }

    /// Mutable math and image caches together, for live preview painting.
    #[must_use]
    pub fn parts_mut(&mut self) -> (&mut MathClient, &mut ImageCache) {
        (&mut self.math, &mut self.images)
    }

    /// Drop all page composites and the single-slot drag base.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
        self.excluded_base = None;
    }

    /// Drop the cached excluded-object base (call when a drag/text gesture ends).
    pub fn clear_excluded_base(&mut self) {
        self.excluded_base = None;
    }

    /// Invalidate every composite of one page.
    pub fn invalidate_page(&mut self, page_id: &str) {
        let mut removed = 0;
        self.entries.retain(|entry| {
            if entry.key.page_id == page_id {
                removed += entry.bytes;
                false
            } else {
                true
            }
        });
        self.bytes = self.bytes.saturating_sub(removed);
        if self
            .excluded_base
            .as_ref()
            .is_some_and(|entry| entry.page_id == page_id)
        {
            self.excluded_base = None;
        }
    }

    /// Look up an existing composite.
    pub fn get(&mut self, key: &PageCacheKey) -> Option<cairo::ImageSurface> {
        self.get_with_id(key).map(|(surface, _)| surface)
    }

    /// Look up an existing composite together with its stable surface identity.
    fn get_with_id(&mut self, key: &PageCacheKey) -> Option<(cairo::ImageSurface, u64)> {
        let index = self.entries.iter().position(|entry| &entry.key == key)?;
        let entry = self.entries.remove(index).expect("entry exists");
        let surface = entry.surface.clone();
        let surface_id = entry.surface_id;
        self.entries.push_back(entry);
        Some((surface, surface_id))
    }

    /// Bytes currently held by page composites.
    #[must_use]
    pub fn bytes_used(&self) -> usize {
        self.bytes
    }

    /// Number of cached page composites.
    #[must_use]
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Insert a completed PDF raster from the background worker.
    pub fn insert_pdf_result(
        &mut self,
        key: &PdfRenderKey,
        width_px: u32,
        height_px: u32,
        rgba: &[u8],
    ) -> Result<(), RenderError> {
        if width_px == 0 || height_px == 0 {
            return Err(RenderError::Invalid(
                "PDF raster has a zero dimension".to_string(),
            ));
        }
        let data = rgba_to_premultiplied_bgra(rgba);
        let stride = (width_px * 4) as i32;
        let image = cairo::ImageSurface::create_for_data(
            data,
            cairo::Format::ARgb32,
            width_px as i32,
            height_px as i32,
            stride,
        )?;
        let surface = image;
        self.pdf_entries.retain(|entry| {
            !(entry.key == *key && entry.width_px == width_px && entry.height_px == height_px)
        });
        let bytes = width_px as usize * height_px as usize * 4;
        self.pdf_entries.push_back(PdfEntry {
            key: key.clone(),
            width_px,
            height_px,
            surface,
            bytes,
        });
        self.pdf_bytes = self.pdf_entries.iter().map(|entry| entry.bytes).sum();
        while self.pdf_entries.len() > MAX_PDF_ENTRIES
            || (self.pdf_entries.len() > 1 && self.pdf_bytes > PDF_BUDGET_BYTES)
        {
            let Some(entry) = self.pdf_entries.pop_front() else {
                break;
            };
            self.pdf_bytes = self.pdf_bytes.saturating_sub(entry.bytes);
        }
        // Page composites built before the raster arrived need to be rebuilt.
        self.clear();
        Ok(())
    }

    /// True when an exact-size PDF raster is available.
    #[must_use]
    pub fn has_pdf_raster(&self, background: &BackgroundLayer<'_>, zoom: f64, dpr: f64) -> bool {
        let (width_px, height_px) = background.target_size(zoom, dpr);
        self.pdf_entries.iter().any(|entry| {
            entry.key == background.key()
                && entry.width_px == width_px
                && entry.height_px == height_px
        })
    }

    fn pdf_raster(
        &mut self,
        background: &BackgroundLayer<'_>,
        width_px: u32,
        height_px: u32,
    ) -> Option<cairo::ImageSurface> {
        let key = background.key();
        let index = self.pdf_entries.iter().position(|entry| {
            entry.key == key && entry.width_px == width_px && entry.height_px == height_px
        })?;
        let entry = self.pdf_entries.remove(index).expect("entry exists");
        let surface = entry.surface.clone();
        self.pdf_entries.push_back(entry);
        Some(surface)
    }

    fn any_pdf_raster(&mut self, background: &BackgroundLayer<'_>) -> Option<cairo::ImageSurface> {
        let key = background.key();
        let index = self
            .pdf_entries
            .iter()
            .rposition(|entry| entry.key == key)?;
        let entry = self.pdf_entries.remove(index).expect("entry exists");
        let surface = entry.surface.clone();
        self.pdf_entries.push_back(entry);
        Some(surface)
    }

    /// Render (or return a cached) composite for a page at `zoom × dpr`.
    pub fn page_surface(
        &mut self,
        page: &Page,
        revision: u64,
        zoom: f64,
        dpr: f64,
        background: Option<&BackgroundLayer<'_>>,
    ) -> Result<PageRender, RenderError> {
        let key = PageCacheKey::new(&page.id, revision, zoom, dpr);
        if let Some((surface, surface_id)) = self.get_with_id(&key) {
            return Ok(PageRender {
                width_px: surface.width() as u32,
                height_px: surface.height() as u32,
                surface,
                surface_id,
                pending_pdf: false,
                cache_hit: true,
            });
        }
        self.render_page(page, zoom, dpr, background, &HashSet::new(), Some(key))
    }

    /// Render a page while omitting objects being shown by a live drag preview.
    ///
    /// A single-slot cache keyed by `(page, revision, zoom, dpr, excluded ids)` makes repeated
    /// mouse-move frames O(1) after the first render. A fallback/placeholder PDF base is reused
    /// until the exact PDF raster arrives, then transparently upgraded.
    pub fn page_surface_excluding(
        &mut self,
        page: &Page,
        revision: u64,
        zoom: f64,
        dpr: f64,
        background: Option<&BackgroundLayer<'_>>,
        exclude: &HashSet<String>,
    ) -> Result<PageRender, RenderError> {
        let mut excluded_ids: Vec<String> = exclude.iter().cloned().collect();
        excluded_ids.sort();
        let zoom_key = (zoom * 10_000.0).round() as u32;
        let dpr_key = (dpr * 1_000.0).round() as u32;
        let exact_pdf_available =
            background.is_some_and(|background| self.has_pdf_raster(background, zoom, dpr));
        if let Some(entry) = &self.excluded_base {
            let matching = entry.page_id == page.id
                && entry.revision == revision
                && entry.zoom_key == zoom_key
                && entry.dpr_key == dpr_key
                && entry.excluded_ids == excluded_ids;
            let pdf_reusable = background.is_none() || entry.pdf_ready || !exact_pdf_available;
            if matching && pdf_reusable {
                return Ok(PageRender {
                    surface: (*entry.surface).clone(),
                    surface_id: entry.surface_id,
                    width_px: entry.width_px,
                    height_px: entry.height_px,
                    pending_pdf: !entry.pdf_ready,
                    cache_hit: true,
                });
            }
        }
        let rendered = self.render_page(page, zoom, dpr, background, exclude, None)?;
        self.excluded_base = Some(ExcludedBaseEntry {
            page_id: page.id.clone(),
            revision,
            zoom_key,
            dpr_key,
            excluded_ids,
            pdf_ready: !rendered.pending_pdf,
            surface: Rc::new(rendered.surface.clone()),
            surface_id: rendered.surface_id,
            width_px: rendered.width_px,
            height_px: rendered.height_px,
        });
        Ok(rendered)
    }

    fn render_page(
        &mut self,
        page: &Page,
        zoom: f64,
        dpr: f64,
        background: Option<&BackgroundLayer<'_>>,
        exclude: &HashSet<String>,
        cache_key: Option<PageCacheKey>,
    ) -> Result<PageRender, RenderError> {
        let scale = (zoom * dpr).max(1e-6);
        let (page_w, page_h) = page.size_pt();
        let width_px = (page_w * scale).round().max(1.0) as u32;
        let height_px = (page_h * scale).round().max(1.0) as u32;
        let surface =
            cairo::ImageSurface::create(cairo::Format::ARgb32, width_px as i32, height_px as i32)?;
        let pending_pdf;
        {
            let cr = cairo::Context::new(&surface)?;
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint()?;
            let _ = cr.save();
            cr.scale(scale, scale);
            cr.rectangle(0.0, 0.0, page_w, page_h);
            cr.clip();
            pending_pdf = if let Some(background) = background {
                paint_background(&cr, self, background, scale)
            } else {
                false
            };
            {
                let objects: Vec<skrivelio_core::model::Object> = page
                    .objects
                    .iter()
                    .filter(|obj| !exclude.contains(obj.id()))
                    .cloned()
                    .collect();
                let mut ctx = PaintContext {
                    math: &mut self.math,
                    images: &mut self.images,
                    image_filter_fast: false,
                };
                paint_objects(&cr, &objects, scale, &mut ctx)?;
            }
            let _ = cr.restore();
            surface.flush();
        }
        let page_surface = surface;
        let surface_id = self.allocate_surface_id();
        let bytes = width_px as usize * height_px as usize * 4;
        if !pending_pdf {
            if let Some(key) = cache_key {
                self.entries.push_back(PageEntry {
                    key,
                    surface: page_surface.clone(),
                    surface_id,
                    bytes,
                });
                self.bytes += bytes;
                self.trim();
            }
        }
        Ok(PageRender {
            surface: page_surface,
            surface_id,
            width_px,
            height_px,
            pending_pdf,
            cache_hit: false,
        })
    }

    /// Render a page at a target thumbnail width.
    pub fn render_thumbnail(
        &mut self,
        page: &Page,
        revision: u64,
        target_width_px: u32,
        background: Option<&BackgroundLayer<'_>>,
    ) -> Result<PageRender, RenderError> {
        let (page_w, _) = page.size_pt();
        let zoom = f64::from(target_width_px.max(1)) / page_w.max(1.0);
        self.page_surface(page, revision, zoom, 1.0, background)
    }

    fn trim(&mut self) {
        while self.entries.len() > 1 && self.bytes > self.budget {
            let Some(entry) = self.entries.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(entry.bytes);
        }
    }
}

fn paint_background(
    cr: &cairo::Context,
    cache: &mut PageCache,
    background: &BackgroundLayer<'_>,
    scale: f64,
) -> bool {
    let source = background_rect((0.0, 0.0), background.source_size_pt);
    let (width_px, height_px) = background.target_size(scale, 1.0);
    if let Some(surface) = cache.pdf_raster(background, width_px, height_px) {
        let _ = paint_surface_aligned(cr, surface.as_ref(), 0.0, 0.0, scale);
        return false;
    }
    if let Some(surface) = cache.any_pdf_raster(background) {
        let _ = paint_pdf_scaled(cr, &surface, width_px, height_px, scale);
        return true;
    }
    // Subtle placeholder while the worker rasterizes.
    cr.set_source_rgb(0.953, 0.957, 0.965);
    cr.rectangle(0.0, 0.0, source.0, source.1);
    let _ = cr.fill();
    cr.set_source_rgba(0.72, 0.74, 0.78, 0.6);
    cr.set_line_width(1.0 / scale.max(1e-6));
    cr.rectangle(
        0.5 / scale.max(1e-6),
        0.5 / scale.max(1e-6),
        source.0,
        source.1,
    );
    let _ = cr.stroke();
    true
}

fn paint_pdf_scaled(
    cr: &cairo::Context,
    surface: &cairo::ImageSurface,
    target_w_px: u32,
    target_h_px: u32,
    scale: f64,
) -> Result<(), RenderError> {
    let surface_w = surface.width().max(1) as f64;
    let surface_h = surface.height().max(1) as f64;
    let sx = (f64::from(target_w_px) / surface_w) / scale;
    let sy = (f64::from(target_h_px) / surface_h) / scale;
    let _ = cr.save();
    cr.set_source_surface(surface, 0.0, 0.0)?;
    let pattern = cr.source();
    pattern.set_matrix(cairo::Matrix::new(sx, 0.0, 0.0, sy, 0.0, 0.0));
    pattern.set_filter(cairo::Filter::Good);
    cr.paint()?;
    let _ = cr.restore();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::geometry::Rect;
    use skrivelio_core::model::{Object, Page};

    fn page(id: &str, width: f64, height: f64) -> Page {
        let mut page = Page::with_id(
            id,
            (
                skrivelio_core::units::pt_to_mm(width),
                skrivelio_core::units::pt_to_mm(height),
            ),
        );
        page.objects.push(Object::rect(
            "r",
            Rect::new(10.0, 10.0, width / 2.0, height / 2.0),
        ));
        page
    }

    fn offscreen_math() -> MathClient {
        MathClient::new().with_script("/nonexistent")
    }

    #[test]
    fn renders_and_caches_page() {
        let mut cache = PageCache::new(offscreen_math());
        let page = page("p", 595.0, 842.0);
        let first = cache.page_surface(&page, 1, 1.0, 2.0, None).unwrap();
        assert!(!first.cache_hit);
        assert!(!first.pending_pdf);
        assert_eq!(first.width_px, 1190);
        assert_eq!(first.height_px, 1684);
        let second = cache.page_surface(&page, 1, 1.0, 2.0, None).unwrap();
        assert!(second.cache_hit);
        assert_eq!(cache.entry_count(), 1);
        assert_eq!(
            first.surface_id, second.surface_id,
            "cache hits keep the same surface identity"
        );

        cache.invalidate_page("p");
        let third = cache.page_surface(&page, 1, 1.0, 2.0, None).unwrap();
        assert!(!third.cache_hit);
        assert_ne!(
            second.surface_id, third.surface_id,
            "re-rendering allocates a fresh surface identity"
        );
    }

    #[test]
    fn lru_respects_byte_budget() {
        let mut cache = PageCache::with_budget(offscreen_math(), 64 * 1024);
        for index in 0..8 {
            let page = page(&format!("p{index}"), 200.0, 200.0);
            cache.page_surface(&page, 1, 1.0, 2.0, None).unwrap();
        }
        assert!(cache.entry_count() <= 2, "entries={}", cache.entry_count());
        assert!(cache.bytes_used() > 0);
    }

    #[test]
    fn invalidation_drops_only_one_page() {
        let mut cache = PageCache::new(offscreen_math());
        let a = page("a", 200.0, 200.0);
        let b = page("b", 200.0, 200.0);
        cache.page_surface(&a, 1, 1.0, 1.0, None).unwrap();
        cache.page_surface(&b, 1, 1.0, 1.0, None).unwrap();
        assert_eq!(cache.entry_count(), 2);
        cache.invalidate_page("a");
        assert_eq!(cache.entry_count(), 1);
        assert!(cache.get(&PageCacheKey::new("b", 1, 1.0, 1.0)).is_some());
        assert!(cache.get(&PageCacheKey::new("a", 1, 1.0, 1.0)).is_none());
    }

    #[test]
    fn excluding_objects_hides_originals_without_caching() {
        let mut cache = PageCache::new(offscreen_math());
        let page = page("exclude", 200.0, 200.0);
        let normal = cache.page_surface(&page, 1, 1.0, 1.0, None).unwrap();
        let mut normal_png = Vec::new();
        normal.surface.write_to_png(&mut normal_png).unwrap();
        let normal_pixels = image::load_from_memory(&normal_png).unwrap().to_rgba8();
        let normal_dark = normal_pixels
            .pixels()
            .filter(|pixel| pixel[0] < 200)
            .count();

        let exclude = std::collections::HashSet::from(["r".to_string()]);
        let without = cache
            .page_surface_excluding(&page, 1, 1.0, 1.0, None, &exclude)
            .unwrap();
        assert!(!without.cache_hit);
        let mut without_png = Vec::new();
        without.surface.write_to_png(&mut without_png).unwrap();
        let without_pixels = image::load_from_memory(&without_png).unwrap().to_rgba8();
        let without_dark = without_pixels
            .pixels()
            .filter(|pixel| pixel[0] < 200)
            .count();
        assert!(without_dark < normal_dark);
        assert_eq!(cache.entry_count(), 1, "preview render must not be cached");
    }

    #[test]
    fn thumbnails_scale_to_target_width() {
        let mut cache = PageCache::new(offscreen_math());
        let page = page("p", 595.0, 842.0);
        let thumb = cache.render_thumbnail(&page, 1, 160, None).unwrap();
        assert_eq!(thumb.width_px, 160);
        assert!(thumb.height_px > 200);
    }

    #[test]
    fn pdf_placeholder_marks_pending_then_raster_composes() {
        let mut cache = PageCache::new(offscreen_math());
        let mut page = page("pdfpage", 200.0, 200.0);
        page.objects.clear();
        let source = (100.0, 100.0);
        let sha = "c".repeat(64);
        let background = BackgroundLayer {
            asset_sha: &sha,
            source_page: 0,
            source_size_pt: source,
            render_annotations: true,
        };
        let first = cache
            .page_surface(&page, 1, 1.0, 1.0, Some(&background))
            .unwrap();
        assert!(first.pending_pdf);
        assert_eq!(cache.entry_count(), 0);

        let rgba = vec![255u8; 100 * 100 * 4];
        cache
            .insert_pdf_result(&background.key(), 100, 100, &rgba)
            .unwrap();
        assert!(cache.has_pdf_raster(&background, 1.0, 1.0));
        let second = cache
            .page_surface(&page, 1, 1.0, 1.0, Some(&background))
            .unwrap();
        assert!(!second.pending_pdf);
        assert_eq!(cache.entry_count(), 1);
    }
}
