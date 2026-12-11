//! Bounded math raster cache and device-pixel-aligned surface painting.
//!
//! MathJax SVGs are rasterized through `resvg` at the exact target device size, then painted with a
//! pattern matrix that cancels the current Cairo scale. This keeps math crisp at every zoom level
//! while text stays fully vector through Pango.

use crate::error::RenderError;
use skrivelio_math::MathExpression;
use std::cell::RefCell;
use std::collections::VecDeque;

const DEFAULT_MATH_BUDGET_BYTES: usize = 64 * 1024 * 1024;
const MAX_MATH_ENTRIES: usize = 512;

struct RasterEntry {
    key: (u32, u32, String),
    surface: cairo::ImageSurface,
    bytes: usize,
}

/// A small LRU cache of rasterized SVG surfaces.
pub(crate) struct MathRaster {
    entries: VecDeque<RasterEntry>,
    bytes: usize,
    budget: usize,
}

impl MathRaster {
    pub(crate) fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            budget: DEFAULT_MATH_BUDGET_BYTES,
        }
    }

    pub(crate) fn surface(
        &mut self,
        svg: &str,
        width_px: u32,
        height_px: u32,
    ) -> Result<cairo::ImageSurface, RenderError> {
        let width_px = width_px.max(1);
        let height_px = height_px.max(1);
        let key = (width_px, height_px, svg.to_string());
        if let Some(index) = self.entries.iter().position(|entry| entry.key == key) {
            let entry = self.entries.remove(index).expect("entry exists");
            let surface = entry.surface.clone();
            self.entries.push_back(entry);
            return Ok(surface);
        }
        let data = skrivelio_math::render_svg_bgra(svg, width_px, height_px)?;
        let stride = (width_px * 4) as i32;
        let image = cairo::ImageSurface::create_for_data(
            data,
            cairo::Format::ARgb32,
            width_px as i32,
            height_px as i32,
            stride,
        )?;
        let surface = image;
        let bytes = width_px as usize * height_px as usize * 4;
        self.entries.push_back(RasterEntry {
            key,
            surface: surface.clone(),
            bytes,
        });
        self.bytes += bytes;
        self.trim();
        Ok(surface)
    }

    fn trim(&mut self) {
        while self.entries.len() > MAX_MATH_ENTRIES
            || (self.entries.len() > 1 && self.bytes > self.budget)
        {
            let Some(entry) = self.entries.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(entry.bytes);
        }
    }
}

thread_local! {
    static RASTER: RefCell<MathRaster> = RefCell::new(MathRaster::new());
}

/// Paint a prepared surface at a point in the current (scaled) user space so that one source pixel
/// maps to exactly one device pixel.
pub(crate) fn paint_surface_aligned(
    cr: &cairo::Context,
    surface: &cairo::Surface,
    x_pt: f64,
    y_pt: f64,
    device_scale: f64,
) -> Result<(), RenderError> {
    if device_scale <= 0.0 {
        return Ok(());
    }
    let _ = cr.save();
    cr.set_source_surface(surface, x_pt, y_pt)?;
    // One source pixel must map to one device pixel. The current CTM already scales user points by
    // `device_scale`, so the pattern matrix uses that same factor (and cancels the user offset).
    let pattern = cr.source();
    pattern.set_matrix(cairo::Matrix::new(
        device_scale,
        0.0,
        0.0,
        device_scale,
        -device_scale * x_pt,
        -device_scale * y_pt,
    ));
    cr.paint()?;
    let _ = cr.restore();
    Ok(())
}

/// Rasterize a math expression at its device size and paint it baseline-aligned.
///
/// `x_pt` and `baseline_pt` are in the current user space (page points); `device_scale` is the
/// total user-space → device-pixel scale (zoom × DPR).
pub(crate) fn paint_expression_at_baseline(
    cr: &cairo::Context,
    expr: &MathExpression,
    x_pt: f64,
    baseline_pt: f64,
    em_pt: f64,
    color: &str,
    device_scale: f64,
) -> Result<(), RenderError> {
    if device_scale <= 0.0 || em_pt <= 0.0 {
        return Ok(());
    }
    let metrics = &expr.metrics;
    let width_pt = metrics.width_at(em_pt);
    let ascent_pt = metrics.ascent_at(em_pt);
    let height_pt = metrics.height_at(em_pt);
    if width_pt <= 0.0 || height_pt <= 0.0 {
        return Ok(());
    }
    let width_px = (width_pt * device_scale).ceil().max(1.0) as u32;
    let height_px = (height_pt * device_scale).ceil().max(1.0) as u32;
    let svg = expr.colored(color);
    let surface = RASTER.with(|cell| cell.borrow_mut().surface(&svg, width_px, height_px))?;
    paint_surface_aligned(
        cr,
        surface.as_ref(),
        x_pt,
        baseline_pt - ascent_pt,
        device_scale,
    )
}
