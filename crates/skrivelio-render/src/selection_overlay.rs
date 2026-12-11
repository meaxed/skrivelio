//! Screen-space selection, marquee and live-draft overlays.
//!
//! Everything here paints onto a Cairo context in logical widget pixels. Handles keep a fixed
//! screen size at every zoom: 9 px resize/endpoint handles and a 16 px rotate grip above the
//! selection box. The module has no GTK dependency and is exercised headlessly in tests.

use crate::error::RenderError;
use crate::image_render::ImageCache;
use crate::object_painter::{paint_object, paint_objects, PaintContext};
use crate::viewport::ViewportTransform;
use skrivelio_core::geometry::{rotated_corners, Point, Rect};
use skrivelio_core::model::{Object, TextBoxObject};
use skrivelio_core::selection::{handle_points, selection_bounds};
use skrivelio_core::transform::rotated_handle_points;
use skrivelio_math::MathClient;
use std::collections::BTreeMap;

/// Fixed screen-space resize/endpoint handle size.
pub const HANDLE_SIZE_PX: f64 = 9.0;
/// Fixed screen-space rotate grip offset above the selection box.
pub const ROTATE_GRIP_OFFSET_PX: f64 = 16.0;
/// Extra page-point margin around a cached drag-selection surface.
pub const SELECTION_SURFACE_MARGIN_PT: f64 = 8.0;
/// Selection accent colour.
pub const SELECTION_COLOR: (f64, f64, f64) = (26.0 / 255.0, 115.0 / 255.0, 232.0 / 255.0);

fn is_line(obj: &Object) -> bool {
    matches!(obj, Object::Line(_) | Object::Arrow(_))
}

fn single_rotated_box(selected: &[Object]) -> Option<(Rect, f64)> {
    if selected.len() != 1 {
        return None;
    }
    let obj = &selected[0];
    let geometry = obj.box_geometry()?;
    if geometry.rotation.abs() <= 1e-9 {
        return None;
    }
    Some((geometry.rect, geometry.rotation))
}

/// Page-space overlay handles, including a `"rot"` grip when applicable.
#[must_use]
pub fn overlay_handles(
    selected: &[Object],
    active_bounds: Option<Rect>,
    zoom: f64,
) -> BTreeMap<String, Point> {
    let mut handles = BTreeMap::new();
    if selected.len() == 1 && is_line(&selected[0]) {
        match &selected[0] {
            Object::Line(line) | Object::Arrow(line) => {
                handles.insert("p1".to_string(), line.p1);
                handles.insert("p2".to_string(), line.p2);
            }
            _ => unreachable!(),
        }
        return handles;
    }
    let bounds = active_bounds.or_else(|| selection_bounds(selected));
    let Some(bounds) = bounds else {
        return handles;
    };
    let base: BTreeMap<&'static str, Point> =
        if let Some((rect, rotation)) = single_rotated_box(selected) {
            rotated_handle_points(&rect, rotation)
        } else {
            handle_points(&bounds)
        };
    for (name, point) in base {
        handles.insert(name.to_string(), point);
    }
    let is_box_single = selected.len() == 1 && !is_line(&selected[0]);
    if selected.len() > 1 || is_box_single {
        let offset = ROTATE_GRIP_OFFSET_PX / zoom.max(1e-6);
        handles.insert(
            "rot".to_string(),
            Point::new(bounds.center().x, bounds.top() - offset),
        );
    }
    handles
}

fn to_px(viewport: &ViewportTransform, page_origin: Point, point: Point) -> Point {
    viewport.page_to_px(page_origin, point)
}

fn outline_path(
    cr: &cairo::Context,
    viewport: &ViewportTransform,
    page_origin: Point,
    rect: &Rect,
) {
    let top_left = to_px(viewport, page_origin, Point::new(rect.left(), rect.top()));
    let zoom = viewport.zoom;
    cr.rectangle(top_left.x, top_left.y, rect.w * zoom, rect.h * zoom);
}

fn rotated_outline_path(
    cr: &cairo::Context,
    viewport: &ViewportTransform,
    page_origin: Point,
    rect: &Rect,
    rotation: f64,
) {
    let corners = rotated_corners(rect, rotation);
    for (index, corner) in corners.iter().enumerate() {
        let screen = to_px(viewport, page_origin, *corner);
        if index == 0 {
            cr.move_to(screen.x, screen.y);
        } else {
            cr.line_to(screen.x, screen.y);
        }
    }
    cr.close_path();
}

/// Paint selection outlines, resize handles, the rotate grip and line endpoints.
///
/// `active_bounds` overrides the computed bounds (for example while a transform preview is live).
pub fn paint_selection_overlay(
    cr: &cairo::Context,
    viewport: &ViewportTransform,
    page_origin: Point,
    selected_objects: &[Object],
    active_bounds: Option<Rect>,
) {
    if selected_objects.is_empty() && active_bounds.is_none() {
        return;
    }
    let zoom = viewport.zoom.max(1e-6);
    let bounds = active_bounds.or_else(|| selection_bounds(selected_objects));
    let _ = cr.save();
    let (red, green, blue) = SELECTION_COLOR;
    cr.set_source_rgb(red, green, blue);
    cr.set_line_width(1.0);
    cr.set_dash(&[4.0, 3.0], 0.0);
    if selected_objects.len() == 1 && is_line(&selected_objects[0]) {
        if let Object::Line(line) | Object::Arrow(line) = &selected_objects[0] {
            let p1 = to_px(viewport, page_origin, line.p1);
            let p2 = to_px(viewport, page_origin, line.p2);
            cr.move_to(p1.x, p1.y);
            cr.line_to(p2.x, p2.y);
            let _ = cr.stroke();
        }
    } else if let Some((rect, rotation)) = single_rotated_box(selected_objects) {
        rotated_outline_path(cr, viewport, page_origin, &rect, rotation);
        let _ = cr.stroke();
    } else if let Some(bounds) = bounds {
        outline_path(cr, viewport, page_origin, &bounds);
        let _ = cr.stroke();
    }
    cr.set_dash(&[], 0.0);

    let handles = overlay_handles(selected_objects, active_bounds, zoom);
    if let (Some(rot), Some(bounds)) = (handles.get("rot"), bounds) {
        let top_center = to_px(
            viewport,
            page_origin,
            Point::new(bounds.center().x, bounds.top()),
        );
        let grip = to_px(viewport, page_origin, *rot);
        cr.move_to(top_center.x, top_center.y);
        cr.line_to(grip.x, grip.y);
        let _ = cr.stroke();
        let half = HANDLE_SIZE_PX / 2.0;
        cr.arc(grip.x, grip.y, half, 0.0, std::f64::consts::TAU);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.fill_preserve();
        cr.set_source_rgb(red, green, blue);
        let _ = cr.stroke();
    }

    let half = HANDLE_SIZE_PX / 2.0;
    for (name, point) in &handles {
        if name == "rot" {
            continue;
        }
        let screen = to_px(viewport, page_origin, *point);
        cr.rectangle(
            screen.x - half,
            screen.y - half,
            HANDLE_SIZE_PX,
            HANDLE_SIZE_PX,
        );
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.fill_preserve();
        cr.set_source_rgb(red, green, blue);
        let _ = cr.stroke();
    }
    let _ = cr.restore();
}

/// Paint a translucent marquee rectangle in logical widget pixels.
pub fn paint_marquee(cr: &cairo::Context, rect_px: Rect) {
    if rect_px.w <= 0.0 || rect_px.h <= 0.0 {
        return;
    }
    let (red, green, blue) = SELECTION_COLOR;
    let _ = cr.save();
    cr.set_source_rgba(red, green, blue, 36.0 / 255.0);
    cr.rectangle(rect_px.x, rect_px.y, rect_px.w, rect_px.h);
    let _ = cr.fill();
    cr.set_source_rgb(red, green, blue);
    cr.set_line_width(1.0);
    cr.set_dash(&[4.0, 3.0], 0.0);
    cr.rectangle(
        rect_px.x + 0.5,
        rect_px.y + 0.5,
        rect_px.w - 1.0,
        rect_px.h - 1.0,
    );
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
    let _ = cr.restore();
}

/// Bounds covered by a cached drag-selection surface (selection bounds plus stroke/rotation margin).
#[must_use]
pub fn selection_surface_bounds(bounds_pt: Rect) -> Rect {
    bounds_pt.expanded(SELECTION_SURFACE_MARGIN_PT)
}

/// Render objects once into a tight page-point surface for fast drag blitting.
///
/// The surface covers `bounds_pt` expanded by [`SELECTION_SURFACE_MARGIN_PT`] and is rendered at
/// exactly `scale` device pixels per point. Callers blit [`selection_surface_bounds`] at the moved
/// origin on subsequent frames instead of repainting objects.
pub fn render_objects_surface(
    objects: &[Object],
    bounds_pt: Rect,
    scale: f64,
    math: &mut MathClient,
    images: &mut ImageCache,
) -> Result<cairo::ImageSurface, RenderError> {
    let scale = scale.max(1e-6);
    let bounds = selection_surface_bounds(bounds_pt);
    let width_px = (bounds.w * scale).ceil().max(1.0) as i32;
    let height_px = (bounds.h * scale).ceil().max(1.0) as i32;
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width_px, height_px)?;
    {
        let cr = cairo::Context::new(&surface)?;
        cr.scale(scale, scale);
        cr.translate(-bounds.x, -bounds.y);
        let mut context = PaintContext {
            math,
            images,
            image_filter_fast: true,
        };
        paint_objects(&cr, objects, scale, &mut context)?;
        surface.flush();
    }
    Ok(surface)
}

/// Paint a live draft object (pen/line/arrow/rect/ellipse) in widget space.
pub fn paint_draft_object(
    cr: &cairo::Context,
    viewport: &ViewportTransform,
    page_origin: Point,
    object: &Object,
    math: &mut MathClient,
    images: &mut ImageCache,
) -> Result<(), RenderError> {
    paint_draft_object_with_filter(cr, viewport, page_origin, object, math, images, false)
}

/// Paint a live draft object, optionally using fast image sampling during active gestures.
#[allow(clippy::too_many_arguments)]
pub fn paint_draft_object_with_filter(
    cr: &cairo::Context,
    viewport: &ViewportTransform,
    page_origin: Point,
    object: &Object,
    math: &mut MathClient,
    images: &mut ImageCache,
    image_filter_fast: bool,
) -> Result<(), RenderError> {
    let zoom = viewport.zoom.max(1e-6);
    let origin = viewport.page_to_px(page_origin, Point::default());
    let _ = cr.save();
    cr.translate(origin.x, origin.y);
    cr.scale(zoom, zoom);
    let mut context = PaintContext {
        math,
        images,
        image_filter_fast,
    };
    paint_object(cr, object, zoom * viewport.dpr, &mut context)?;
    let _ = cr.restore();
    Ok(())
}

/// Convenience: paint a text box preview with the real text layout engine.
pub fn paint_text_preview(
    cr: &cairo::Context,
    viewport: &ViewportTransform,
    page_origin: Point,
    object: &TextBoxObject,
    math: &mut MathClient,
    images: &mut ImageCache,
) -> Result<(), RenderError> {
    paint_draft_object(
        cr,
        viewport,
        page_origin,
        &Object::TextBox(object.clone()),
        math,
        images,
    )
}
