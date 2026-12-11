//! Image-object geometry helpers.
//!
//! The model stores crop fractions (left, top, right, bottom) in source space and the original
//! pixel size. These helpers map the crop into source pixels and fit imported images onto the page
//! without changing the aspect ratio.

use crate::geometry::{Point, Rect};

/// Crop fractions → source-pixel rectangle `(x, y, width, height)`.
#[must_use]
pub fn crop_source_rect(crop: [f64; 4], source_size_px: (i64, i64)) -> (f64, f64, f64, f64) {
    let [left, top, right, bottom] = crop;
    let (width, height) = (source_size_px.0 as f64, source_size_px.1 as f64);
    let x = (left * width).clamp(0.0, width);
    let y = (top * height).clamp(0.0, height);
    let right_px = (right * width).clamp(x, width);
    let bottom_px = (bottom * height).clamp(y, height);
    (x, y, right_px - x, bottom_px - y)
}

/// Largest aspect-preserving rectangle within the limits (at least 1×1 pt).
#[must_use]
pub fn fit_image_rect(
    source_size_px: (i64, i64),
    max_width_pt: f64,
    max_height_pt: f64,
    x: f64,
    y: f64,
) -> Rect {
    let (width_px, height_px) = source_size_px;
    if width_px <= 0 || height_px <= 0 {
        return Rect::new(x, y, 1.0, 1.0);
    }
    let max_width = max_width_pt.max(1.0);
    let max_height = max_height_pt.max(1.0);
    let scale = (max_width / width_px as f64).min(max_height / height_px as f64);
    Rect::new(
        x,
        y,
        (width_px as f64 * scale).max(1.0),
        (height_px as f64 * scale).max(1.0),
    )
}

/// Place an imported image centered on a page point, clamped to the page.
#[must_use]
pub fn centered_image_rect(
    source_size_px: (i64, i64),
    page_size_pt: (f64, f64),
    page_point: Point,
    max_width_pt: f64,
    max_height_pt: f64,
    margin_pt: f64,
) -> Rect {
    let (page_w, page_h) = page_size_pt;
    let rect = fit_image_rect(
        source_size_px,
        max_width_pt.min((page_w - 2.0 * margin_pt).max(1.0)),
        max_height_pt.min((page_h - 2.0 * margin_pt).max(1.0)),
        0.0,
        0.0,
    );
    let x = (page_point.x - rect.w / 2.0)
        .max(margin_pt)
        .min((page_w - rect.w - margin_pt).max(margin_pt));
    let y = (page_point.y - rect.h / 2.0)
        .max(margin_pt)
        .min((page_h - rect.h - margin_pt).max(margin_pt));
    Rect::new(x, y, rect.w, rect.h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) {
        for (x, y) in [a.0, a.1, a.2, a.3].into_iter().zip([b.0, b.1, b.2, b.3]) {
            assert!((x - y).abs() <= 1e-9, "{x} != {y}");
        }
    }

    #[test]
    fn crop_source_rect_full_and_partial() {
        assert_eq!(
            crop_source_rect([0.0, 0.0, 1.0, 1.0], (800, 600)),
            (0.0, 0.0, 800.0, 600.0)
        );
        approx(
            crop_source_rect([0.1, 0.2, 0.9, 0.8], (1000, 500)),
            (100.0, 100.0, 800.0, 300.0),
        );
    }

    #[test]
    fn fit_preserves_aspect() {
        let rect = fit_image_rect((800, 400), 300.0, 300.0, 10.0, 20.0);
        approx(rect.as_tuple(), (10.0, 20.0, 300.0, 150.0));
        approx(
            fit_image_rect((400, 800), 300.0, 300.0, 0.0, 0.0).as_tuple(),
            (0.0, 0.0, 150.0, 300.0),
        );
    }

    #[test]
    fn centered_image_is_clamped() {
        let rect = centered_image_rect(
            (800, 600),
            (595.0, 842.0),
            Point::new(590.0, 10.0),
            400.0,
            320.0,
            12.0,
        );
        assert!(rect.x >= 12.0);
        assert!(rect.y >= 12.0);
        assert!(rect.x + rect.w <= 595.0 - 12.0 + 1e-6);
        assert!(rect.y + rect.h <= 842.0 - 12.0 + 1e-6);
        assert!((rect.w / rect.h - 800.0 / 600.0).abs() < 1e-3);
    }

    #[test]
    fn invalid_source_size_is_safe() {
        assert_eq!(
            fit_image_rect((0, 10), 100.0, 100.0, 0.0, 0.0),
            Rect::new(0.0, 0.0, 1.0, 1.0)
        );
    }
}
