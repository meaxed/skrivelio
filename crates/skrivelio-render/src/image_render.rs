//! Decoded image cache and cropped painting.
//!
//! Assets are content-addressed bytes stored in the project archive. Decoded images are converted
//! once into premultiplied Cairo ARGB32 surfaces and kept in a bounded LRU keyed by asset hash.

use crate::error::RenderError;
use skrivelio_core::images::crop_source_rect;
use skrivelio_core::model::ImageObject;
use std::collections::VecDeque;
use std::sync::Arc;

/// Default image cache budget in bytes.
pub const DEFAULT_IMAGE_BUDGET_BYTES: usize = 256 * 1024 * 1024;

/// Resolve asset bytes by SHA-256.
pub type AssetProvider = Box<dyn Fn(&str) -> Option<Arc<Vec<u8>>>>;

struct ImageEntry {
    asset: String,
    surface: cairo::ImageSurface,
    bytes: usize,
}

/// Bounded LRU cache of decoded image surfaces.
pub struct ImageCache {
    provider: Option<AssetProvider>,
    entries: VecDeque<ImageEntry>,
    failures: std::collections::HashSet<String>,
    bytes: usize,
    budget: usize,
}

impl Default for ImageCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageCache {
    /// Create an empty cache with the default budget.
    #[must_use]
    pub fn new() -> Self {
        Self::with_budget(DEFAULT_IMAGE_BUDGET_BYTES)
    }

    /// Create an empty cache with an explicit byte budget.
    #[must_use]
    pub fn with_budget(budget: usize) -> Self {
        Self {
            provider: None,
            entries: VecDeque::new(),
            failures: std::collections::HashSet::new(),
            bytes: 0,
            budget,
        }
    }

    /// Set the asset-byte provider. Changing the provider clears the cache.
    pub fn set_provider(&mut self, provider: AssetProvider) {
        self.provider = Some(provider);
        self.clear();
    }

    /// Drop all decoded images and remembered failures.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.failures.clear();
        self.bytes = 0;
    }

    /// Decode (or return a cached) asset surface.
    pub fn image(&mut self, asset: &str) -> Option<cairo::ImageSurface> {
        if let Some(index) = self.entries.iter().position(|entry| entry.asset == asset) {
            let entry = self.entries.remove(index).expect("entry exists");
            let surface = entry.surface.clone();
            self.entries.push_back(entry);
            return Some(surface);
        }
        if self.failures.contains(asset) {
            return None;
        }
        let Some(provider) = &self.provider else {
            return None;
        };
        let Some(data) = provider(asset) else {
            self.failures.insert(asset.to_string());
            return None;
        };
        let decoded = image::load_from_memory(data.as_slice()).ok()?;
        let rgba = decoded.to_rgba8();
        let (width, height) = rgba.dimensions();
        let premultiplied = rgba_to_premultiplied_bgra(rgba.as_raw());
        let stride = (width * 4) as i32;
        let surface = match cairo::ImageSurface::create_for_data(
            premultiplied,
            cairo::Format::ARgb32,
            width as i32,
            height as i32,
            stride,
        ) {
            Ok(surface) => surface,
            Err(_) => {
                self.failures.insert(asset.to_string());
                return None;
            }
        };
        let bytes = width as usize * height as usize * 4;
        self.entries.push_back(ImageEntry {
            asset: asset.to_string(),
            surface: surface.clone(),
            bytes,
        });
        self.bytes += bytes;
        self.trim();
        Some(surface)
    }

    fn trim(&mut self) {
        while self.entries.len() > 1 && self.bytes > self.budget {
            let Some(entry) = self.entries.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(entry.bytes);
        }
    }

    /// Number of decoded images currently cached.
    #[must_use]
    pub fn cache_size(&self) -> usize {
        self.entries.len()
    }

    /// Bytes currently held by decoded images.
    #[must_use]
    pub fn bytes_used(&self) -> usize {
        self.bytes
    }
}

/// Convert straight RGBA bytes into premultiplied BGRA, Cairo's native ARGB32 layout on little
/// endian machines.
#[must_use]
pub fn rgba_to_premultiplied_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for pixel in rgba.as_chunks::<4>().0 {
        let alpha = u32::from(pixel[3]);
        let red = (u32::from(pixel[0]) * alpha + 127) / 255;
        let green = (u32::from(pixel[1]) * alpha + 127) / 255;
        let blue = (u32::from(pixel[2]) * alpha + 127) / 255;
        out.push(blue as u8);
        out.push(green as u8);
        out.push(red as u8);
        out.push(alpha as u8);
    }
    out
}

/// Paint an image object into the current page-point space. Rotation and opacity are handled by
/// the object painter.
pub fn paint_image(
    cr: &cairo::Context,
    obj: &ImageObject,
    surface: &cairo::ImageSurface,
) -> Result<(), RenderError> {
    paint_image_with_filter(cr, obj, surface, cairo::Filter::Good)
}

/// Paint an image with an explicit Cairo sampling filter (`Fast` for live gestures).
pub fn paint_image_with_filter(
    cr: &cairo::Context,
    obj: &ImageObject,
    surface: &cairo::ImageSurface,
    filter: cairo::Filter,
) -> Result<(), RenderError> {
    let rect = obj.geometry.rect;
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return Ok(());
    }
    let (src_x, src_y, src_w, src_h) = crop_source_rect(obj.crop, obj.source_size_px);
    if src_w <= 0.0 || src_h <= 0.0 {
        return Ok(());
    }
    let surface_w = f64::from(surface.width());
    let surface_h = f64::from(surface.height());
    if surface_w <= 0.0 || surface_h <= 0.0 {
        return Ok(());
    }
    let model_w = obj.source_size_px.0 as f64;
    let model_h = obj.source_size_px.1 as f64;
    let scale_x = surface_w / model_w.max(1.0);
    let scale_y = surface_h / model_h.max(1.0);
    let src_x = src_x * scale_x;
    let src_y = src_y * scale_y;
    let src_w = src_w * scale_x;
    let src_h = src_h * scale_y;
    if src_w <= 0.0 || src_h <= 0.0 {
        return Ok(());
    }
    let _ = cr.save();
    cr.rectangle(rect.x, rect.y, rect.w, rect.h);
    cr.clip();
    cr.translate(rect.x, rect.y);
    cr.scale(rect.w / src_w, rect.h / src_h);
    cr.set_source_surface(surface, -src_x, -src_y)?;
    let pattern = cr.source();
    pattern.set_filter(filter);
    cr.paint()?;
    let _ = cr.restore();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply_order_is_bgra() {
        let out = rgba_to_premultiplied_bgra(&[255, 0, 0, 255, 0, 255, 0, 128]);
        assert_eq!(&out[0..4], &[0, 0, 255, 255]);
        assert_eq!(&out[4..8], &[0, 128, 0, 128]);
    }

    #[test]
    fn missing_provider_is_graceful() {
        let mut cache = ImageCache::new();
        assert!(cache.image("abc").is_none());
        cache.set_provider(Box::new(|_| None));
        assert!(cache.image("abc").is_none());
        assert!(cache.image("abc").is_none());
    }

    #[test]
    fn decodes_png_asset() {
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 4, 4).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 0.0, 0.0);
            cr.paint().unwrap();
            surface.flush();
        }
        let mut png = Vec::new();
        surface.write_to_png(&mut png).unwrap();
        let png = Arc::new(png);
        let mut cache = ImageCache::new();
        cache.set_provider(Box::new(move |_| Some(Arc::clone(&png))));
        let decoded = cache.image("red").unwrap();
        assert_eq!(decoded.width(), 4);
        assert_eq!(decoded.height(), 4);
        assert_eq!(cache.cache_size(), 1);
    }
}
