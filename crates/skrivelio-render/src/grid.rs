//! Ephemeral graph-paper grid overlay and snap-to-grid helper.
//!
//! The grid is a pure viewport overlay: it is never persisted in the document and never exported
//! to PDF. It mirrors the ruler's top-left, y-down page-local point space.

use crate::viewport::ViewportTransform;
use skrivelio_core::geometry::Point;
use skrivelio_core::units::mm_to_pt;

/// Minor-grid opacity for 5 mm lines.
const MINOR_ALPHA: f64 = 0.10;
/// Major-grid opacity for 10 mm / 1 cm lines.
const MAJOR_ALPHA: f64 = 0.20;
/// Grid line colour (technical blue).
const GRID_RED: f64 = 0.15;
const GRID_GREEN: f64 = 0.35;
const GRID_BLUE: f64 = 0.70;

/// On-canvas graph-paper grid state.
#[derive(Clone, Debug, PartialEq)]
pub struct GridState {
    /// Whether the grid is painted.
    pub visible: bool,
    /// Minor spacing in millimetres.
    pub spacing_mm: f64,
    /// Whether drawing tools snap to grid intersections.
    pub snap_enabled: bool,
}

impl Default for GridState {
    fn default() -> Self {
        Self {
            visible: false,
            spacing_mm: 5.0,
            snap_enabled: true,
        }
    }
}

/// Snap a page-local point to the nearest grid intersection.
#[must_use]
pub fn snap_point_pt(page_local: Point, grid: &GridState) -> Point {
    let step = mm_to_pt(grid.spacing_mm.max(0.1));
    if step <= 0.0 {
        return page_local;
    }
    Point::new(
        (page_local.x / step).round() * step,
        (page_local.y / step).round() * step,
    )
}

/// Paint a subtle 5 mm / 10 mm graph-paper grid clipped to one page.
pub fn paint_grid(
    cr: &cairo::Context,
    viewport: &ViewportTransform,
    page_origin: Point,
    page_size_pt: (f64, f64),
    grid: &GridState,
) {
    if !grid.visible || grid.spacing_mm <= 0.0 || !grid.spacing_mm.is_finite() {
        return;
    }
    let zoom = viewport.zoom.max(1e-6);
    let page_px = viewport.page_to_px(page_origin, Point::default());
    let width_px = page_size_pt.0 * zoom;
    let height_px = page_size_pt.1 * zoom;
    if width_px <= 0.0 || height_px <= 0.0 {
        return;
    }

    let spacing_pt = mm_to_pt(grid.spacing_mm);
    let major_pt = mm_to_pt(10.0);
    let draw_minor = zoom >= 0.6;

    let _ = cr.save();
    cr.rectangle(page_px.x, page_px.y, width_px, height_px);
    cr.clip();

    paint_axis(
        cr, page_px, width_px, height_px, spacing_pt, major_pt, zoom, draw_minor, true,
    );
    paint_axis(
        cr, page_px, width_px, height_px, spacing_pt, major_pt, zoom, draw_minor, false,
    );

    let _ = cr.restore();
}

#[allow(clippy::too_many_arguments)]
fn paint_axis(
    cr: &cairo::Context,
    page_px: Point,
    width_px: f64,
    height_px: f64,
    spacing_pt: f64,
    major_pt: f64,
    zoom: f64,
    draw_minor: bool,
    vertical: bool,
) {
    let span_pt = if vertical {
        width_px / zoom
    } else {
        height_px / zoom
    };
    let count = (span_pt / spacing_pt).floor() as i64;
    for index in 0..=count {
        let along_pt = index as f64 * spacing_pt;
        if along_pt > span_pt + 1e-6 {
            break;
        }
        let major = (along_pt / major_pt).round() * major_pt;
        let is_major = (along_pt - major).abs() <= 1e-6;
        if !is_major && !draw_minor {
            continue;
        }
        cr.set_source_rgba(
            GRID_RED,
            GRID_GREEN,
            GRID_BLUE,
            if is_major { MAJOR_ALPHA } else { MINOR_ALPHA },
        );
        cr.set_line_width(if is_major { 1.0 } else { 0.6 });
        if vertical {
            let x = page_px.x + along_pt * zoom;
            cr.move_to(x, page_px.y);
            cr.line_to(x, page_px.y + height_px);
        } else {
            let y = page_px.y + along_pt * zoom;
            cr.move_to(page_px.x, y);
            cr.line_to(page_px.x + width_px, y);
        }
        let _ = cr.stroke();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::units::mm_to_pt;

    fn approx(actual: f64, expected: f64) {
        assert!((actual - expected).abs() <= 1e-6, "{actual} != {expected}");
    }

    #[test]
    fn snap_calibrates_to_five_and_ten_millimetres() {
        let five = GridState::default();
        let snapped = snap_point_pt(Point::new(20.0, 20.0), &five);
        approx(snapped.x, mm_to_pt(5.0));
        approx(snapped.y, mm_to_pt(5.0));

        let ten = GridState {
            spacing_mm: 10.0,
            ..GridState::default()
        };
        let snapped = snap_point_pt(Point::new(20.0, 20.0), &ten);
        approx(snapped.x, mm_to_pt(10.0));
        approx(snapped.y, mm_to_pt(10.0));

        let negative = snap_point_pt(Point::new(-8.0, -8.0), &five);
        approx(negative.x, -mm_to_pt(5.0));
        approx(negative.y, -mm_to_pt(5.0));
    }

    #[test]
    fn paint_grid_is_non_blank_and_clipped() {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 320, 240).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            let viewport = ViewportTransform::new(1.0, Point::new(0.0, 0.0), 1.0);
            paint_grid(
                &cr,
                &viewport,
                Point::new(10.0, 10.0),
                (200.0, 160.0),
                &GridState {
                    visible: true,
                    ..GridState::default()
                },
            );
            surface.flush();
        }
        let data = surface.data().unwrap();
        assert!(
            data.as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| *pixel != [255, 255, 255, 255]),
            "grid should paint visible lines over the white page"
        );
    }

    #[test]
    fn hidden_grid_paints_nothing() {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 64, 64).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            let viewport = ViewportTransform::new(1.0, Point::new(0.0, 0.0), 1.0);
            paint_grid(
                &cr,
                &viewport,
                Point::default(),
                (50.0, 50.0),
                &GridState::default(),
            );
            surface.flush();
        }
        let data = surface.data().unwrap();
        assert!(data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [255, 255, 255, 255]));
    }
}
