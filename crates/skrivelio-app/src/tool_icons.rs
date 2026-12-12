//! Hand-drawn vector icons for the canvas tool strip.
//!
//! GTK icon themes do not ship symbolic icons for every drawing primitive
//! (line, rectangle, ellipse, ...), so these icons are drawn with Cairo on a
//! 16×16 grid. Drawing at paint time keeps them crisp at any scale factor and
//! lets them inherit the button foreground colour, including the theme's
//! selected colour for the active tool.

use crate::editor_state::ToolKind;
use gtk4::prelude::*;
use std::f64::consts::PI;

/// Logical icon size in GTK pixels.
const ICON_SIZE: i32 = 16;
/// Size of the coordinate system the icon paths are designed in.
const DESIGN_SIZE: f64 = 16.0;

/// Build a themed icon widget for `tool`.
pub fn icon(tool: ToolKind) -> gtk4::DrawingArea {
    let area = gtk4::DrawingArea::new();
    area.set_content_width(ICON_SIZE);
    area.set_content_height(ICON_SIZE);
    area.set_draw_func(move |area, cr, width, height| {
        let width = f64::from(width.max(1));
        let height = f64::from(height.max(1));
        let scale = width.min(height) / DESIGN_SIZE;
        let color = area.color();
        let _ = cr.save();
        cr.translate(
            (width - DESIGN_SIZE * scale) / 2.0,
            (height - DESIGN_SIZE * scale) / 2.0,
        );
        cr.scale(scale, scale);
        cr.set_source_rgba(
            f64::from(color.red()),
            f64::from(color.green()),
            f64::from(color.blue()),
            f64::from(color.alpha()),
        );
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.set_dash(&[], 0.0);
        match tool {
            ToolKind::Select => draw_select(cr),
            ToolKind::BoxSelect => draw_box_select(cr),
            ToolKind::Text => draw_text(cr),
            ToolKind::Math => draw_math(cr),
            ToolKind::Equation => draw_equation(cr),
            ToolKind::Pen => draw_pen(cr),
            ToolKind::Line => draw_line(cr),
            ToolKind::Arrow => draw_arrow(cr),
            ToolKind::Rect => draw_rect(cr),
            ToolKind::Ellipse => draw_ellipse(cr),
        }
        let _ = cr.restore();
    });
    area
}

/// Pointer arrow used by the select tool.
fn draw_select(cr: &cairo::Context) {
    cr.move_to(3.7, 2.1);
    cr.line_to(3.7, 13.1);
    cr.line_to(6.9, 10.3);
    cr.line_to(8.8, 14.1);
    cr.line_to(10.9, 13.1);
    cr.line_to(9.0, 9.5);
    cr.line_to(12.9, 9.0);
    cr.close_path();
    let _ = cr.fill();
}

/// Dashed marquee used by the box-select tool.
fn draw_box_select(cr: &cairo::Context) {
    cr.set_line_width(1.4);
    cr.set_dash(&[2.0, 1.7], 0.0);
    rounded_rect(cr, 2.8, 2.8, 10.4, 10.4, 1.0);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
}

/// Capital “T” used by the text tool.
fn draw_text(cr: &cairo::Context) {
    cr.set_line_width(1.7);
    cr.move_to(3.2, 3.9);
    cr.line_to(12.8, 3.9);
    cr.move_to(8.0, 3.9);
    cr.line_to(8.0, 12.6);
    let _ = cr.stroke();
}

/// Summation sign used by the math tool.
fn draw_math(cr: &cairo::Context) {
    cr.set_line_width(1.6);
    cr.move_to(12.4, 3.4);
    cr.line_to(4.2, 3.4);
    cr.line_to(8.8, 8.0);
    cr.line_to(4.2, 12.6);
    cr.line_to(12.4, 12.6);
    let _ = cr.stroke();
}

/// Equation-table grid used by the equation tool.
fn draw_equation(cr: &cairo::Context) {
    cr.set_line_width(1.3);
    rounded_rect(cr, 2.8, 3.2, 10.4, 9.6, 1.0);
    let _ = cr.stroke();
    cr.move_to(2.8, 6.4);
    cr.line_to(13.2, 6.4);
    cr.move_to(2.8, 9.6);
    cr.line_to(13.2, 9.6);
    cr.move_to(8.0, 3.2);
    cr.line_to(8.0, 12.8);
    let _ = cr.stroke();
}

/// Pencil used by the freehand pen tool.
fn draw_pen(cr: &cairo::Context) {
    cr.set_line_width(1.4);
    cr.move_to(2.9, 13.1);
    cr.line_to(3.6, 9.8);
    cr.line_to(10.3, 3.1);
    cr.curve_to(10.9, 2.5, 11.9, 2.5, 12.5, 3.1);
    cr.curve_to(13.1, 3.7, 13.1, 4.7, 12.5, 5.3);
    cr.line_to(5.9, 12.0);
    cr.close_path();
    let _ = cr.stroke();
    // Ferrule.
    cr.move_to(9.7, 3.7);
    cr.line_to(12.1, 6.1);
    // Pencil point.
    cr.move_to(2.9, 13.1);
    cr.line_to(3.6, 9.8);
    cr.line_to(5.9, 12.0);
    cr.close_path();
    let _ = cr.fill();
    let _ = cr.stroke();
}

/// Line segment with endpoint handles.
fn draw_line(cr: &cairo::Context) {
    cr.set_line_width(1.5);
    cr.move_to(4.1, 11.9);
    cr.line_to(11.9, 4.1);
    let _ = cr.stroke();
    filled_circle(cr, 3.0, 13.0, 1.5);
    filled_circle(cr, 13.0, 3.0, 1.5);
}

/// Arrow pointing diagonally up-right.
fn draw_arrow(cr: &cairo::Context) {
    cr.set_line_width(1.5);
    cr.move_to(2.9, 13.1);
    cr.line_to(12.4, 3.6);
    cr.move_to(13.0, 3.0);
    cr.line_to(12.1, 8.3);
    cr.move_to(13.0, 3.0);
    cr.line_to(7.7, 3.9);
    let _ = cr.stroke();
}

/// Rectangle outline used by the rectangle tool.
fn draw_rect(cr: &cairo::Context) {
    cr.set_line_width(1.5);
    let _ = cr.save();
    cr.set_line_join(cairo::LineJoin::Miter);
    cr.rectangle(3.0, 3.5, 10.0, 9.0);
    let _ = cr.stroke();
    let _ = cr.restore();
}

/// Ellipse outline used by the ellipse tool.
fn draw_ellipse(cr: &cairo::Context) {
    cr.set_line_width(1.5);
    let _ = cr.save();
    cr.translate(8.0, 8.0);
    cr.scale(5.2, 4.2);
    cr.arc(0.0, 0.0, 1.0, 0.0, 2.0 * PI);
    let _ = cr.restore();
    let _ = cr.stroke();
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let right = x + width;
    let bottom = y + height;
    cr.new_sub_path();
    cr.arc(right - radius, y + radius, radius, -PI / 2.0, 0.0);
    cr.arc(right - radius, bottom - radius, radius, 0.0, PI / 2.0);
    cr.arc(x + radius, bottom - radius, radius, PI / 2.0, PI);
    cr.arc(x + radius, y + radius, radius, PI, 1.5 * PI);
    cr.close_path();
}

fn filled_circle(cr: &cairo::Context, x: f64, y: f64, radius: f64) {
    cr.new_sub_path();
    cr.arc(x, y, radius, 0.0, 2.0 * PI);
    let _ = cr.fill();
}
