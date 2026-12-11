//! Geometry transforms for editing objects.
//!
//! All functions are pure: they return new objects and never mutate the input. Group resizing maps
//! object geometry from the old selection bounds to the new bounds, which keeps anchors stable for
//! the common case (unrotated boxes, lines, strokes). Rotated boxes are scaled in page axes through
//! their bounds.

use crate::geometry::{rotate_point, Point, Rect};
use crate::ids::new_id;
use crate::model::{BoxGeometry, LineObject, Object};
use crate::selection::handle_points;
use crate::text_model::{Run, RunStyle, TextBlock, TextBoxContent};
use thiserror::Error;

/// Minimum object size in points.
pub const MIN_SIZE_PT: f64 = 2.0;
/// Minimum style scale factor.
pub const MIN_STYLE_SCALE: f64 = 0.05;
/// Maximum style scale factor.
pub const MAX_STYLE_SCALE: f64 = 20.0;
/// Default text size in points.
pub const DEFAULT_TEXT_SIZE_PT: f64 = 12.0;
/// Rotation snap step in degrees.
pub const ROTATION_SNAP_DEGREES: f64 = 15.0;

/// Errors raised by transform helpers.
#[derive(Debug, Error, Clone, PartialEq)]
#[error("{0}")]
pub struct TransformError(pub String);

impl TransformError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Translate an object.
#[must_use]
pub fn translate_object(obj: &Object, dx: f64, dy: f64) -> Object {
    let mut result = obj.clone();
    match &mut result {
        Object::TextBox(o) => o.geometry.rect = o.geometry.rect.translated(dx, dy),
        Object::EquationBlock(o) => o.geometry.rect = o.geometry.rect.translated(dx, dy),
        Object::Image(o) => o.geometry.rect = o.geometry.rect.translated(dx, dy),
        Object::Rect(o) | Object::Ellipse(o) => {
            o.geometry.rect = o.geometry.rect.translated(dx, dy);
        }
        Object::Line(o) | Object::Arrow(o) => {
            o.p1 = Point::new(o.p1.x + dx, o.p1.y + dy);
            o.p2 = Point::new(o.p2.x + dx, o.p2.y + dy);
        }
        Object::Stroke(o) => {
            for point in &mut o.points {
                *point = Point::new(point.x + dx, point.y + dy);
            }
        }
    }
    result
}

/// Translate many objects.
#[must_use]
pub fn translate_objects(objects: &[Object], dx: f64, dy: f64) -> Vec<Object> {
    objects
        .iter()
        .map(|obj| translate_object(obj, dx, dy))
        .collect()
}

/// Clone an object with a new identifier (or the explicitly supplied one).
#[must_use]
pub fn duplicate_object(obj: &Object, new_identifier: Option<&str>) -> Object {
    let mut clone = obj.clone();
    let identifier = new_identifier
        .filter(|value| !value.is_empty())
        .map_or_else(new_id, ToString::to_string);
    clone.set_id(identifier);
    clone
}

/// Duplicate objects and offset them diagonally.
#[must_use]
pub fn duplicate_objects(objects: &[Object], offset: f64) -> Vec<Object> {
    objects
        .iter()
        .map(|obj| translate_object(&duplicate_object(obj, None), offset, offset))
        .collect()
}

/// Resize a bounds rectangle from one handle.
#[must_use]
pub fn resize_bounds(bounds: &Rect, handle: &str, dx: f64, dy: f64, min_size: f64) -> Rect {
    let mut left = bounds.left();
    let mut top = bounds.top();
    let mut right = bounds.right();
    let mut bottom = bounds.bottom();
    if handle.contains('w') {
        left = (left + dx).min(right - min_size);
    }
    if handle.contains('e') {
        right = (right + dx).max(left + min_size);
    }
    if handle.contains('n') {
        top = (top + dy).min(bottom - min_size);
    }
    if handle.contains('s') {
        bottom = (bottom + dy).max(top + min_size);
    }
    Rect::new(left, top, right - left, bottom - top)
}

/// Resize with a locked aspect ratio (Shift while resizing images).
#[must_use]
pub fn resize_bounds_aspect(bounds: &Rect, handle: &str, dx: f64, dy: f64, min_size: f64) -> Rect {
    let resized = resize_bounds(bounds, handle, dx, dy, min_size);
    if bounds.w <= 1e-9 || bounds.h <= 1e-9 {
        return resized;
    }
    let horizontal = handle.contains('e') || handle.contains('w');
    let vertical = handle.contains('n') || handle.contains('s');
    let scale = if horizontal && vertical {
        let width_change = (resized.w / bounds.w - 1.0).abs();
        let height_change = (resized.h / bounds.h - 1.0).abs();
        if width_change >= height_change {
            resized.w / bounds.w
        } else {
            resized.h / bounds.h
        }
    } else if horizontal {
        resized.w / bounds.w
    } else {
        resized.h / bounds.h
    };
    let width = (bounds.w * scale).max(min_size);
    let height = (bounds.h * scale).max(min_size);
    let x = if handle.contains('w') {
        bounds.right() - width
    } else if handle.contains('e') {
        bounds.x
    } else {
        bounds.center().x - width / 2.0
    };
    let y = if handle.contains('n') {
        bounds.bottom() - height
    } else if handle.contains('s') {
        bounds.y
    } else {
        bounds.center().y - height / 2.0
    };
    Rect::new(x, y, width, height)
}

/// Proportional factor for fonts/stroke widths; edge drags use the geometric mean.
#[must_use]
pub fn style_scale_factor(scale_x: f64, scale_y: f64) -> f64 {
    let factor = (scale_x * scale_y).abs().sqrt();
    factor.clamp(MIN_STYLE_SCALE, MAX_STYLE_SCALE)
}

fn scale_run_style(style: &RunStyle, factor: f64) -> RunStyle {
    let mut scaled = style.clone();
    scaled.size_pt = style.size_pt.map(|size| size * factor);
    scaled
}

fn scale_default_style(style: &RunStyle, factor: f64) -> RunStyle {
    let mut scaled = style.clone();
    scaled.size_pt = Some(match style.size_pt {
        None => DEFAULT_TEXT_SIZE_PT * factor,
        Some(size) => size * factor,
    });
    scaled
}

fn scale_text_content(content: &TextBoxContent, factor: f64) -> TextBoxContent {
    let blocks = content
        .blocks
        .iter()
        .map(|block| TextBlock {
            runs: block
                .runs
                .iter()
                .map(|run| match run {
                    Run::Text(text) => {
                        let mut text = text.clone();
                        text.style = scale_run_style(&text.style, factor);
                        Run::Text(text)
                    }
                    Run::Math(math) => {
                        let mut math = math.clone();
                        math.style = scale_run_style(&math.style, factor);
                        Run::Math(math)
                    }
                })
                .collect(),
            align: block.align.clone(),
            line_spacing: block.line_spacing,
        })
        .collect();
    TextBoxContent {
        blocks,
        default_style: scale_default_style(&content.default_style, factor),
        padding_pt: content.padding_pt * factor,
    }
}

fn scale_style_properties(obj: &Object, factor: f64) -> Object {
    let mut result = obj.clone();
    match &mut result {
        Object::TextBox(o) => o.content = scale_text_content(&o.content, factor),
        Object::EquationBlock(o) => o.font_size_pt *= factor,
        Object::Rect(o) | Object::Ellipse(o) => o.stroke_width_pt *= factor,
        Object::Line(o) | Object::Arrow(o) => o.width_pt *= factor,
        Object::Stroke(o) => o.width_pt *= factor,
        Object::Image(_) => {}
    }
    result
}

/// Scale an object from old selection bounds to new selection bounds.
#[must_use]
pub fn scale_object(
    obj: &Object,
    old_bounds: &Rect,
    new_bounds: &Rect,
    scale_style: bool,
) -> Object {
    if old_bounds.w <= 1e-9 || old_bounds.h <= 1e-9 {
        return obj.clone();
    }
    let scale_x = new_bounds.w / old_bounds.w;
    let scale_y = new_bounds.h / old_bounds.h;
    let map_point = |point: Point| {
        Point::new(
            new_bounds.x + (point.x - old_bounds.x) * scale_x,
            new_bounds.y + (point.y - old_bounds.y) * scale_y,
        )
    };
    let mut result = obj.clone();
    match &mut result {
        Object::TextBox(o) => {
            o.geometry.rect = scaled_box_rect(o.geometry, scale_x, scale_y, map_point)
        }
        Object::EquationBlock(o) => {
            o.geometry.rect = scaled_box_rect(o.geometry, scale_x, scale_y, map_point)
        }
        Object::Image(o) => {
            o.geometry.rect = scaled_box_rect(o.geometry, scale_x, scale_y, map_point)
        }
        Object::Rect(o) | Object::Ellipse(o) => {
            o.geometry.rect = scaled_box_rect(o.geometry, scale_x, scale_y, map_point)
        }
        Object::Line(o) | Object::Arrow(o) => {
            o.p1 = map_point(o.p1);
            o.p2 = map_point(o.p2);
        }
        Object::Stroke(o) => {
            for point in &mut o.points {
                *point = map_point(*point);
            }
        }
    }
    if scale_style {
        scale_style_properties(&result, style_scale_factor(scale_x, scale_y))
    } else {
        result
    }
}

fn scaled_box_rect(
    geometry: BoxGeometry,
    scale_x: f64,
    scale_y: f64,
    map_point: impl Fn(Point) -> Point,
) -> Rect {
    let corner = map_point(Point::new(geometry.rect.x, geometry.rect.y));
    Rect::new(
        corner.x,
        corner.y,
        geometry.rect.w * scale_x,
        geometry.rect.h * scale_y,
    )
}

/// Scale many objects.
#[must_use]
pub fn scale_objects(
    objects: &[Object],
    old_bounds: &Rect,
    new_bounds: &Rect,
    scale_style: bool,
) -> Vec<Object> {
    objects
        .iter()
        .map(|obj| scale_object(obj, old_bounds, new_bounds, scale_style))
        .collect()
}

/// Move one line endpoint; `width_factor` optionally scales the stroke width.
pub fn move_line_endpoint(
    obj: &LineObject,
    endpoint: &str,
    dx: f64,
    dy: f64,
    width_factor: f64,
) -> Result<LineObject, TransformError> {
    let mut moved = obj.clone();
    match endpoint {
        "p1" => moved.p1 = Point::new(moved.p1.x + dx, moved.p1.y + dy),
        "p2" => moved.p2 = Point::new(moved.p2.x + dx, moved.p2.y + dy),
        _ => {
            return Err(TransformError::new(format!(
                "unknown endpoint {endpoint:?}"
            )))
        }
    }
    if width_factor == 1.0 {
        return Ok(moved);
    }
    moved.width_pt = (moved.width_pt * width_factor).max(0.01);
    Ok(moved)
}

/// Nudge an object by a small offset.
#[must_use]
pub fn nudge_object(obj: &Object, dx: f64, dy: f64) -> Object {
    translate_object(obj, dx, dy)
}

/// Normalise an angle into `(-180, 180]`.
#[must_use]
pub fn normalize_degrees(degrees: f64) -> f64 {
    let value = degrees.rem_euclid(360.0);
    if value > 180.0 {
        value - 360.0
    } else {
        value
    }
}

/// Snap an angle to the nearest `step` degrees.
#[must_use]
pub fn snap_degrees(degrees: f64, step: f64) -> f64 {
    (degrees / step).round_ties_even() * step
}

/// Angle in degrees from `center` to `point`.
#[must_use]
pub fn angle_degrees(center: Point, point: Point) -> f64 {
    (point.y - center.y).atan2(point.x - center.x).to_degrees()
}

fn rotate_about(point: Point, center: Point, degrees: f64) -> Point {
    let radians = degrees.to_radians();
    let (sin_a, cos_a) = radians.sin_cos();
    let dx = point.x - center.x;
    let dy = point.y - center.y;
    Point::new(
        center.x + dx * cos_a - dy * sin_a,
        center.y + dx * sin_a + dy * cos_a,
    )
}

/// Rotate an object about a page point; box types store degrees, lines/strokes rotate their points.
#[must_use]
pub fn rotate_object(obj: &Object, center: Point, degrees: f64) -> Object {
    if degrees.abs() <= 1e-12 {
        return obj.clone();
    }
    let mut result = obj.clone();
    match &mut result {
        Object::TextBox(o) => {
            o.geometry.rotation = normalize_degrees(o.geometry.rotation + degrees)
        }
        Object::EquationBlock(o) => {
            o.geometry.rotation = normalize_degrees(o.geometry.rotation + degrees);
        }
        Object::Image(o) => o.geometry.rotation = normalize_degrees(o.geometry.rotation + degrees),
        Object::Rect(o) | Object::Ellipse(o) => {
            o.geometry.rotation = normalize_degrees(o.geometry.rotation + degrees);
        }
        Object::Line(o) | Object::Arrow(o) => {
            o.p1 = rotate_about(o.p1, center, degrees);
            o.p2 = rotate_about(o.p2, center, degrees);
        }
        Object::Stroke(o) => {
            for point in &mut o.points {
                *point = rotate_about(*point, center, degrees);
            }
        }
    }
    result
}

/// Opposite handle names.
#[must_use]
pub fn opposite_handle(handle: &str) -> &'static str {
    match handle {
        "nw" => "se",
        "n" => "s",
        "ne" => "sw",
        "e" => "w",
        "se" => "nw",
        "s" => "n",
        "sw" => "ne",
        "w" => "e",
        _ => "nw",
    }
}

/// Eight local rect handles rotated about the rect centre.
#[must_use]
pub fn rotated_handle_points(
    rect: &Rect,
    rotation: f64,
) -> std::collections::BTreeMap<&'static str, Point> {
    let center = rect.center();
    handle_points(rect)
        .into_iter()
        .map(|(name, point)| (name, rotate_point(point, center, rotation)))
        .collect()
}

/// Resize in the object's local frame while keeping the opposite anchor fixed in page space.
pub fn resize_rotated_box(
    obj: &Object,
    handle: &str,
    dx_local: f64,
    dy_local: f64,
    scale_style: bool,
    aspect_lock: bool,
) -> Result<Object, TransformError> {
    let geometry = obj
        .box_geometry()
        .ok_or_else(|| TransformError::new("resize_rotated_box requires a box object"))?;
    let old_rect = geometry.rect;
    let new_rect = if aspect_lock {
        resize_bounds_aspect(&old_rect, handle, dx_local, dy_local, MIN_SIZE_PT)
    } else {
        resize_bounds(&old_rect, handle, dx_local, dy_local, MIN_SIZE_PT)
    };
    if new_rect == old_rect {
        return Ok(obj.clone());
    }
    let anchor_name = opposite_handle(handle);
    let old_anchor = handle_points(&old_rect)[anchor_name];
    let new_anchor = handle_points(&new_rect)[anchor_name];
    let old_anchor_page = rotate_point(old_anchor, old_rect.center(), geometry.rotation);
    let radians = geometry.rotation.to_radians();
    let (sin_a, cos_a) = radians.sin_cos();
    let new_center = new_rect.center();
    let vx = new_anchor.x - new_center.x;
    let vy = new_anchor.y - new_center.y;
    let rotated_offset = Point::new(vx * cos_a - vy * sin_a, vx * sin_a + vy * cos_a);
    let center = Point::new(
        old_anchor_page.x - rotated_offset.x,
        old_anchor_page.y - rotated_offset.y,
    );
    let mut result = obj.clone();
    result.set_box_geometry(BoxGeometry {
        rect: Rect::new(
            center.x - new_rect.w / 2.0,
            center.y - new_rect.h / 2.0,
            new_rect.w,
            new_rect.h,
        ),
        rotation: geometry.rotation,
    });
    if scale_style {
        result = scale_style_properties(
            &result,
            style_scale_factor(new_rect.w / old_rect.w, new_rect.h / old_rect.h),
        );
    }
    Ok(result)
}

/// Length of a line.
#[must_use]
pub fn line_length(line: &LineObject) -> f64 {
    (line.p2.x - line.p1.x).hypot(line.p2.y - line.p1.y)
}

/// Length ratio used by Shift+endpoint resizing to scale a line's stroke.
#[must_use]
pub fn endpoint_width_factor(original: &LineObject, moved: &LineObject) -> f64 {
    let old_length = line_length(original);
    if old_length <= 1e-9 {
        return 1.0;
    }
    (line_length(moved) / old_length).clamp(MIN_STYLE_SCALE, MAX_STYLE_SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EquationRow, ShapeObject, StrokeObject};

    #[test]
    fn translate_all_geometry_types() {
        let rect = Object::rect("r", Rect::new(10.0, 20.0, 30.0, 40.0));
        let moved = translate_object(&rect, 5.0, -7.0);
        assert_eq!(moved.bounds().as_tuple(), (15.0, 13.0, 30.0, 40.0));
        assert_eq!(rect.bounds().as_tuple(), (10.0, 20.0, 30.0, 40.0));

        let line = Object::Line(LineObject::new_line(
            "l",
            Point::new(1.0, 2.0),
            Point::new(3.0, 4.0),
        ));
        match translate_object(&line, 10.0, 10.0) {
            Object::Line(line) => {
                assert_eq!(line.p1, Point::new(11.0, 12.0));
                assert_eq!(line.p2, Point::new(13.0, 14.0));
            }
            _ => panic!("unexpected"),
        }

        let stroke = Object::Stroke(StrokeObject::new(
            "s",
            vec![Point::new(0.0, 0.0), Point::new(10.0, 10.0)],
        ));
        match translate_object(&stroke, -1.0, 2.0) {
            Object::Stroke(stroke) => {
                assert_eq!(
                    stroke.points,
                    vec![Point::new(-1.0, 2.0), Point::new(9.0, 12.0)]
                );
            }
            _ => panic!("unexpected"),
        }
    }

    #[test]
    fn duplicate_gets_new_identifier_and_offset() {
        let original = Object::rect("original", Rect::new(10.0, 10.0, 20.0, 20.0));
        let clone = duplicate_object(&original, None);
        assert_ne!(clone.id(), original.id());
        assert_eq!(clone.bounds(), original.bounds());
        let clones = duplicate_objects(&[original], 5.0);
        assert_eq!(clones[0].bounds().x, 15.0);
        assert_eq!(clones[0].bounds().y, 15.0);
    }

    #[test]
    fn resize_bounds_from_each_handle() {
        let base = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert_eq!(
            resize_bounds(&base, "e", 20.0, 0.0, 2.0).as_tuple(),
            (10.0, 20.0, 120.0, 50.0)
        );
        assert_eq!(
            resize_bounds(&base, "s", 0.0, 10.0, 2.0).as_tuple(),
            (10.0, 20.0, 100.0, 60.0)
        );
        assert_eq!(
            resize_bounds(&base, "nw", 10.0, 5.0, 2.0).as_tuple(),
            (20.0, 25.0, 90.0, 45.0)
        );
        assert_eq!(
            resize_bounds(&base, "se", -10.0, -5.0, 2.0).as_tuple(),
            (10.0, 20.0, 90.0, 45.0)
        );
        assert_eq!(
            resize_bounds(&base, "n", 0.0, 10.0, 2.0).as_tuple(),
            (10.0, 30.0, 100.0, 40.0)
        );
        let collapsed = resize_bounds(&Rect::new(0.0, 0.0, 10.0, 10.0), "se", -100.0, -100.0, 2.0);
        assert!((collapsed.w - 2.0).abs() <= 1e-9);
        assert!((collapsed.h - 2.0).abs() <= 1e-9);
    }

    #[test]
    fn scale_maps_box_line_and_stroke() {
        let rect_object = Object::rect("b", Rect::new(10.0, 10.0, 20.0, 10.0));
        let line = Object::Line(LineObject::new_line(
            "l",
            Point::new(10.0, 10.0),
            Point::new(30.0, 20.0),
        ));
        let stroke = Object::Stroke(StrokeObject::new(
            "s",
            vec![Point::new(10.0, 10.0), Point::new(30.0, 20.0)],
        ));
        let old = Rect::new(10.0, 10.0, 20.0, 10.0);
        let new = Rect::new(10.0, 10.0, 40.0, 20.0);
        assert_eq!(
            scale_object(&rect_object, &old, &new, false)
                .bounds()
                .as_tuple(),
            (10.0, 10.0, 40.0, 20.0)
        );
        match scale_object(&line, &old, &new, false) {
            Object::Line(line) => {
                assert_eq!(line.p1, Point::new(10.0, 10.0));
                assert_eq!(line.p2, Point::new(50.0, 30.0));
            }
            _ => panic!("unexpected"),
        }
        match scale_object(&stroke, &old, &new, false) {
            Object::Stroke(stroke) => {
                assert_eq!(
                    stroke.points,
                    vec![Point::new(10.0, 10.0), Point::new(50.0, 30.0)]
                );
            }
            _ => panic!("unexpected"),
        }
    }

    #[test]
    fn scale_preserves_rotation_and_type() {
        let mut ellipse = ShapeObject::new("e", Rect::new(0.0, 0.0, 10.0, 10.0));
        ellipse.geometry.rotation = 30.0;
        let scaled = scale_object(
            &Object::Ellipse(ellipse.clone()),
            &Rect::new(0.0, 0.0, 10.0, 10.0),
            &Rect::new(0.0, 0.0, 20.0, 30.0),
            false,
        );
        match scaled {
            Object::Ellipse(shape) => {
                assert_eq!(shape.geometry.rotation, 30.0);
                assert_eq!(shape.geometry.rect.w, 20.0);
                assert_eq!(shape.geometry.rect.h, 30.0);
            }
            _ => panic!("unexpected"),
        }
    }

    #[test]
    fn move_line_endpoint_and_width_scaling() {
        let line = LineObject::new_arrow("a", Point::new(0.0, 0.0), Point::new(10.0, 10.0));
        let moved = move_line_endpoint(&line, "p2", 5.0, -5.0, 1.0).unwrap();
        assert_eq!(moved.p1, Point::new(0.0, 0.0));
        assert_eq!(moved.p2, Point::new(15.0, 5.0));
        assert_eq!(moved.width_pt, line.width_pt);
        assert!(move_line_endpoint(&line, "p3", 0.0, 0.0, 1.0).is_err());

        let mut line = LineObject::new_line("l", Point::new(0.0, 0.0), Point::new(10.0, 0.0));
        line.width_pt = 2.0;
        let extended = move_line_endpoint(&line, "p2", 10.0, 0.0, 2.0).unwrap();
        assert_eq!(extended.p2.x, 20.0);
        assert_eq!(extended.width_pt, 4.0);
        assert!((endpoint_width_factor(&line, &extended) - 2.0).abs() <= 1e-9);
    }

    #[test]
    fn aspect_resize_locks_ratio() {
        let base = Rect::new(10.0, 20.0, 100.0, 50.0);
        let corner = resize_bounds_aspect(&base, "se", 40.0, 5.0, 2.0);
        assert!((corner.w / corner.h - 2.0).abs() <= 1e-9);
        assert_eq!(corner.x, base.x);
        assert_eq!(corner.y, base.y);
        let west = resize_bounds_aspect(&base, "w", -20.0, 0.0, 2.0);
        assert!((west.w / west.h - 2.0).abs() <= 1e-9);
        assert!((west.right() - base.right()).abs() <= 1e-9);
    }

    #[test]
    fn style_factor_is_geometric_mean_and_clamped() {
        assert!((style_scale_factor(2.0, 2.0) - 2.0).abs() <= 1e-9);
        assert!((style_scale_factor(4.0, 1.0) - 2.0).abs() <= 1e-9);
        assert!((style_scale_factor(0.0, 1.0) - 0.05).abs() <= 1e-9);
        assert!((style_scale_factor(1e9, 1e9) - 20.0).abs() <= 1e-9);
    }

    #[test]
    fn scale_style_scales_geometry_and_sizes() {
        let old = Rect::new(0.0, 0.0, 10.0, 10.0);
        let new = Rect::new(0.0, 0.0, 20.0, 20.0);

        let rect = Object::rect("r", Rect::new(0.0, 0.0, 10.0, 10.0));
        let scaled_rect = scale_object(&rect, &old, &new, true);
        match scaled_rect {
            Object::Rect(shape) => {
                assert_eq!(shape.geometry.rect.w, 20.0);
                assert!((shape.stroke_width_pt - 2.0).abs() <= 1e-9);
            }
            _ => panic!("unexpected"),
        }

        let line = Object::Line(LineObject::new_line(
            "l",
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
        ));
        let scaled_line = scale_object(&line, &old, &new, true);
        match scaled_line {
            Object::Line(line) => {
                assert_eq!(line.p2, Point::new(20.0, 0.0));
                assert!((line.width_pt - 2.0).abs() <= 1e-9);
            }
            _ => panic!("unexpected"),
        }
    }

    #[test]
    fn scale_text_content_sizes_only_once() {
        let content = TextBoxContent {
            blocks: vec![TextBlock {
                runs: vec![
                    Run::Text(crate::text_model::TextRun::new("inherits")),
                    Run::Text(crate::text_model::TextRun {
                        text: "explicit".to_string(),
                        style: RunStyle {
                            size_pt: Some(10.0),
                            ..RunStyle::default()
                        },
                    }),
                ],
                ..TextBlock::default()
            }],
            default_style: RunStyle {
                size_pt: Some(12.0),
                ..RunStyle::default()
            },
            padding_pt: 4.0,
        };
        let text = Object::textbox("t", Rect::new(0.0, 0.0, 10.0, 10.0), content);
        match scale_object(&text, &old_bounds(), &Rect::new(0.0, 0.0, 20.0, 20.0), true) {
            Object::TextBox(text) => {
                assert!((text.content.default_style.size_pt.unwrap() - 24.0).abs() <= 1e-9);
                assert!((text.content.padding_pt - 8.0).abs() <= 1e-9);
                assert!(text.content.blocks[0].runs[0].style().size_pt.is_none());
                assert!(
                    (text.content.blocks[0].runs[1].style().size_pt.unwrap() - 20.0).abs() <= 1e-9
                );
            }
            _ => panic!("unexpected"),
        }
    }

    fn old_bounds() -> Rect {
        Rect::new(0.0, 0.0, 10.0, 10.0)
    }

    #[test]
    fn empty_bounds_do_not_scale() {
        let obj = Object::rect("r", Rect::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(
            scale_object(
                &obj,
                &Rect::new(0.0, 0.0, 0.0, 0.0),
                &Rect::new(0.0, 0.0, 10.0, 10.0),
                false
            ),
            obj
        );
    }

    #[test]
    fn equation_scale_and_rows() {
        let block = Object::equation_block(
            "e",
            Rect::new(0.0, 0.0, 10.0, 10.0),
            vec![EquationRow::new(vec!["x".to_string()], "")],
        );
        match scale_object(
            &block,
            &old_bounds(),
            &Rect::new(0.0, 0.0, 20.0, 20.0),
            true,
        ) {
            Object::EquationBlock(block) => {
                assert!((block.font_size_pt - 24.0).abs() <= 1e-9);
            }
            _ => panic!("unexpected"),
        }
    }
}
