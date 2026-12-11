//! Painting all eight persisted object types into a Cairo context.
//!
//! The context is expected to be in page-point space (the page compositor scales it once by
//! zoom × DPR). Opacity is applied with a Cairo group and box rotation about the rectangle centre.

use crate::equation_render::{layout_equation, paint_equation, DEFAULT_COLOR as EQUATION_COLOR};
use crate::error::RenderError;
use crate::image_render::{paint_image_with_filter, ImageCache};
use crate::text_layout::{layout_textbox, paint_textbox};
use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::model::{
    EllipseObject, LineObject, Object, RectObject, ShapeObject, StrokeObject, TextBoxObject,
};
use skrivelio_math::MathClient;

/// Shared state needed while painting a page.
pub struct PaintContext<'a> {
    /// MathJax client used for inline math and equation cells.
    pub math: &'a mut MathClient,
    /// Decoded raster image cache.
    pub images: &'a mut ImageCache,
    /// Use Cairo's fast sampling filter for images during interactive gestures.
    pub image_filter_fast: bool,
}

/// Paint a list of objects in z-order.
pub fn paint_objects(
    cr: &cairo::Context,
    objects: &[Object],
    scale: f64,
    ctx: &mut PaintContext<'_>,
) -> Result<(), RenderError> {
    for obj in objects {
        paint_object(cr, obj, scale, ctx)?;
    }
    Ok(())
}

/// Paint one object.
pub fn paint_object(
    cr: &cairo::Context,
    obj: &Object,
    scale: f64,
    ctx: &mut PaintContext<'_>,
) -> Result<(), RenderError> {
    let opacity = obj.opacity().clamp(0.0, 1.0);
    let grouped = opacity < 1.0 - 1e-9;
    let _ = cr.save();
    if let Some(geometry) = obj.box_geometry() {
        if geometry.rotation % 360.0 != 0.0 {
            let center = geometry.rect.center();
            cr.translate(center.x, center.y);
            cr.rotate(geometry.rotation.to_radians());
            cr.translate(-center.x, -center.y);
        }
    }
    if grouped {
        cr.push_group();
    }
    let result = paint_body(cr, obj, scale, ctx);
    if grouped {
        match cr.pop_group() {
            Ok(group) => {
                cr.set_source(&group)?;
                cr.paint_with_alpha(opacity)?;
            }
            Err(error) => {
                let _ = cr.restore();
                return Err(RenderError::Cairo(error));
            }
        }
    }
    let _ = cr.restore();
    result
}

fn paint_body(
    cr: &cairo::Context,
    obj: &Object,
    scale: f64,
    ctx: &mut PaintContext<'_>,
) -> Result<(), RenderError> {
    match obj {
        Object::TextBox(text) => paint_textbox_object(cr, text, scale, ctx),
        Object::EquationBlock(equation) => paint_equation_object(cr, equation, scale, ctx),
        Object::Image(image) => {
            if let Some(surface) = ctx.images.image(&image.asset) {
                let filter = if ctx.image_filter_fast {
                    cairo::Filter::Fast
                } else {
                    cairo::Filter::Good
                };
                paint_image_with_filter(cr, image, &surface, filter)?;
            }
            Ok(())
        }
        Object::Rect(shape) => paint_shape(cr, shape, false),
        Object::Ellipse(shape) => paint_shape(cr, shape, true),
        Object::Line(line) | Object::Arrow(line) => paint_line(cr, line),
        Object::Stroke(stroke) => paint_stroke(cr, stroke),
    }
}

/// Small downward bleed so descenders in tightly-sized imported boxes are not clipped.
const TEXT_BOX_BLEED_PT: f64 = 3.0;

fn paint_textbox_object(
    cr: &cairo::Context,
    obj: &TextBoxObject,
    scale: f64,
    ctx: &mut PaintContext<'_>,
) -> Result<(), RenderError> {
    let rect = obj.geometry.rect;
    let content_width = (rect.w - 2.0 * obj.content.padding_pt).max(1.0);
    let laid_out = layout_textbox(&obj.content, content_width, ctx.math)?;
    let _ = cr.save();
    // Preserve horizontal wrapping while allowing all laid-out lines plus descender bleed.
    let clip_height = rect.h.max(laid_out.content_height_pt()) + TEXT_BOX_BLEED_PT;
    cr.rectangle(rect.x, rect.y, rect.w, clip_height);
    cr.clip();
    cr.translate(rect.x, rect.y);
    paint_textbox(cr, &laid_out, scale);
    let _ = cr.restore();
    Ok(())
}

fn paint_equation_object(
    cr: &cairo::Context,
    obj: &skrivelio_core::model::EquationBlockObject,
    scale: f64,
    ctx: &mut PaintContext<'_>,
) -> Result<(), RenderError> {
    let rect = obj.geometry.rect;
    let layout = layout_equation(obj, ctx.math)?;
    let _ = cr.save();
    cr.rectangle(rect.x, rect.y, rect.w, rect.h);
    cr.clip();
    paint_equation(
        cr,
        &layout,
        Point::new(rect.x, rect.y),
        scale,
        EQUATION_COLOR,
    );
    let _ = cr.restore();
    Ok(())
}

fn apply_stroke(
    cr: &cairo::Context,
    color: &str,
    width_pt: f64,
    dash: &str,
) -> Result<(), RenderError> {
    let (red, green, blue) = crate::color::parse_hex_color(color);
    cr.set_source_rgb(red, green, blue);
    cr.set_line_width(width_pt.max(0.0));
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    match dash {
        "dash" => cr.set_dash(&[6.0, 4.0], 0.0),
        "dot" => cr.set_dash(&[1.0, 3.0], 0.0),
        _ => cr.set_dash(&[], 0.0),
    }
    Ok(())
}

fn paint_shape(cr: &cairo::Context, obj: &ShapeObject, ellipse: bool) -> Result<(), RenderError> {
    let rect = obj.geometry.rect;
    if ellipse {
        ellipse_path(cr, rect);
    } else {
        cr.rectangle(rect.x, rect.y, rect.w, rect.h);
    }
    if obj.fill != "none" {
        let (red, green, blue) = crate::color::parse_hex_color(&obj.fill);
        cr.set_source_rgb(red, green, blue);
        let _ = cr.fill_preserve();
    }
    if obj.stroke_width_pt > 0.0 {
        apply_stroke(cr, &obj.stroke_color, obj.stroke_width_pt, &obj.dash)?;
        cr.stroke()?;
    } else {
        cr.new_path();
    }
    Ok(())
}

fn ellipse_path(cr: &cairo::Context, rect: Rect) {
    const KAPPA: f64 = 0.552_284_749_830_793_4;
    let cx = rect.x + rect.w / 2.0;
    let cy = rect.y + rect.h / 2.0;
    let rx = rect.w / 2.0;
    let ry = rect.h / 2.0;
    let ox = rx * KAPPA;
    let oy = ry * KAPPA;
    cr.new_path();
    cr.move_to(cx - rx, cy);
    cr.curve_to(cx - rx, cy - oy, cx - ox, cy - ry, cx, cy - ry);
    cr.curve_to(cx + ox, cy - ry, cx + rx, cy - oy, cx + rx, cy);
    cr.curve_to(cx + rx, cy + oy, cx + ox, cy + ry, cx, cy + ry);
    cr.curve_to(cx - ox, cy + ry, cx - rx, cy + oy, cx - rx, cy);
    cr.close_path();
}

fn paint_line(cr: &cairo::Context, obj: &LineObject) -> Result<(), RenderError> {
    apply_stroke(cr, &obj.color, obj.width_pt, &obj.dash)?;
    cr.move_to(obj.p1.x, obj.p1.y);
    cr.line_to(obj.p2.x, obj.p2.y);
    cr.stroke()?;

    let head_length = 6.0_f64.max(obj.width_pt * 4.0);
    let (red, green, blue) = crate::color::parse_hex_color(&obj.color);
    if obj.head_start != "none" {
        cr.set_source_rgb(red, green, blue);
        arrow_head(cr, obj.p2, obj.p1, head_length);
    }
    if obj.head_end != "none" {
        cr.set_source_rgb(red, green, blue);
        arrow_head(cr, obj.p1, obj.p2, head_length);
    }
    Ok(())
}

fn arrow_head(cr: &cairo::Context, from: Point, tip: Point, length: f64) {
    let dx = tip.x - from.x;
    let dy = tip.y - from.y;
    let distance = dx.hypot(dy);
    if distance < 1e-6 {
        return;
    }
    let ux = dx / distance;
    let uy = dy / distance;
    let back = Point::new(tip.x - length * ux, tip.y - length * uy);
    let half = length * 24.0_f64.to_radians().sin();
    let left = Point::new(back.x - uy * half, back.y + ux * half);
    let right = Point::new(back.x + uy * half, back.y - ux * half);
    cr.new_path();
    cr.move_to(tip.x, tip.y);
    cr.line_to(left.x, left.y);
    cr.line_to(right.x, right.y);
    cr.close_path();
    let _ = cr.fill();
}

fn paint_stroke(cr: &cairo::Context, obj: &StrokeObject) -> Result<(), RenderError> {
    if obj.points.len() < 2 {
        return Ok(());
    }
    apply_stroke(cr, &obj.color, obj.width_pt, "solid")?;
    cr.move_to(obj.points[0].x, obj.points[0].y);
    for point in &obj.points[1..] {
        cr.line_to(point.x, point.y);
    }
    cr.stroke()?;
    Ok(())
}

/// Convenience re-exports used by downstream crates that only need object painting.
pub type RectShape = RectObject;
/// Convenience re-exports used by downstream crates that only need object painting.
pub type EllipseShape = EllipseObject;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_render::ImageCache;
    use skrivelio_core::model::{EquationRow, Object};
    use skrivelio_core::text_model::{TextBlock, TextBoxContent, TextRun};

    fn content() -> TextBoxContent {
        TextBoxContent {
            blocks: vec![TextBlock {
                runs: vec![Run::Text(TextRun {
                    text: "Object painter".to_string(),
                    ..TextRun::default()
                })],
                ..TextBlock::default()
            }],
            ..TextBoxContent::default()
        }
    }

    use skrivelio_core::text_model::Run;

    fn paint_all(objects: &[Object]) -> Vec<u8> {
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 640, 480).unwrap();
        {
            let cr = cairo::Context::new(&surface).unwrap();
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint().unwrap();
            let mut math = MathClient::new().with_script("/nonexistent");
            let mut images = ImageCache::new();
            let mut ctx = PaintContext {
                math: &mut math,
                images: &mut images,
                image_filter_fast: false,
            };
            paint_objects(&cr, objects, 2.0, &mut ctx).unwrap();
            surface.flush();
        }
        let data = surface.data().unwrap();
        data.to_vec()
    }

    #[test]
    fn paints_every_object_type() {
        let mut rect = Object::rect("r", Rect::new(20.0, 20.0, 80.0, 40.0));
        if let Object::Rect(shape) = &mut rect {
            shape.fill = "#cfe8ff".to_string();
            shape.stroke_width_pt = 2.0;
        }
        let mut ellipse = Object::ellipse("e", Rect::new(120.0, 20.0, 80.0, 40.0));
        if let Object::Ellipse(shape) = &mut ellipse {
            shape.dash = "dash".to_string();
        }
        let mut line = Object::Line(LineObject::new_line(
            "l",
            Point::new(20.0, 90.0),
            Point::new(120.0, 140.0),
        ));
        if let Object::Line(line) = &mut line {
            line.dash = "dot".to_string();
        }
        let arrow = Object::Arrow(LineObject::new_arrow(
            "a",
            Point::new(140.0, 90.0),
            Point::new(260.0, 150.0),
        ));
        let stroke = Object::Stroke(StrokeObject::new(
            "s",
            vec![
                Point::new(20.0, 170.0),
                Point::new(60.0, 200.0),
                Point::new(110.0, 180.0),
            ],
        ));
        let text = Object::TextBox(TextBoxObject::new(
            "t",
            Rect::new(20.0, 220.0, 200.0, 60.0),
            content(),
        ));
        let equation = Object::EquationBlock(skrivelio_core::model::EquationBlockObject::new(
            "eq",
            Rect::new(240.0, 220.0, 200.0, 60.0),
            vec![EquationRow::new(vec![String::new(), String::new()], "(1)")],
        ));
        let objects = vec![rect, ellipse, line, arrow, stroke, text, equation];
        let pixels = paint_all(&objects);
        assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));
    }
}
