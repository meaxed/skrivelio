//! M4 selection-overlay and live-draft painting tests (headless, no GTK).

use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::model::{LineObject, Object, StrokeObject};
use skrivelio_math::MathClient;
use skrivelio_render::image_render::ImageCache;
use skrivelio_render::selection_overlay::{
    overlay_handles, paint_draft_object, paint_marquee, paint_selection_overlay,
};
use skrivelio_render::ViewportTransform;

fn offscreen_math() -> MathClient {
    MathClient::new().with_script("/nonexistent")
}

#[test]
fn selection_and_marquee_paint_non_blank_png() {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 500, 360).unwrap();
    let viewport = ViewportTransform::new(2.0, Point::new(20.0, 15.0), 1.0);
    let origin = Point::new(10.0, 12.0);
    let objects = [
        Object::rect("r", Rect::new(10.0, 20.0, 60.0, 40.0)),
        Object::ellipse("e", Rect::new(80.0, 20.0, 60.0, 40.0)),
        Object::Line(LineObject::new_line(
            "l",
            Point::new(10.0, 80.0),
            Point::new(140.0, 120.0),
        )),
    ];
    {
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().unwrap();
        paint_selection_overlay(
            &cr,
            &viewport,
            origin,
            &objects[..2],
            Some(Rect::new(100.0, 100.0, 200.0, 120.0)),
        );
        paint_selection_overlay(&cr, &viewport, origin, &objects[2..], None);
        paint_marquee(&cr, Rect::new(30.0, 40.0, 180.0, 120.0));
        surface.flush();
    }
    let mut png = Vec::new();
    surface.write_to_png(&mut png).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
    assert!(decoded
        .pixels()
        .any(|pixel| pixel[2] > 120 && u16::from(pixel[2]) > u16::from(pixel[0]) + 20));
}

#[test]
fn handles_are_fixed_screen_size_and_include_rotate_grip() {
    let box_objects = vec![Object::rect("r", Rect::new(0.0, 0.0, 100.0, 50.0))];
    let handles = overlay_handles(&box_objects, None, 2.0);
    assert_eq!(handles.len(), 9);
    assert!(handles.contains_key("nw"));
    assert!(handles.contains_key("se"));
    assert!(handles.contains_key("rot"));
    let grip = handles["rot"];
    assert!((grip.x - 50.0).abs() <= 1e-9);
    assert!(
        (grip.y - (0.0 - 8.0)).abs() <= 1e-9,
        "16 px / zoom 2 = 8 pt"
    );

    let line_objects = vec![Object::Line(LineObject::new_line(
        "l",
        Point::new(1.0, 2.0),
        Point::new(3.0, 4.0),
    ))];
    let line_handles = overlay_handles(&line_objects, None, 1.0);
    assert_eq!(line_handles.len(), 2);
    assert_eq!(line_handles["p1"], Point::new(1.0, 2.0));
    assert_eq!(line_handles["p2"], Point::new(3.0, 4.0));
    assert!(!line_handles.contains_key("rot"));
}

#[test]
fn draft_stroke_paints_live_preview() {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 420, 300).unwrap();
    let viewport = ViewportTransform::new(2.0, Point::new(10.0, 10.0), 1.0);
    let origin = Point::new(0.0, 0.0);
    let draft = Object::Stroke(StrokeObject::new(
        "draft",
        vec![
            Point::new(20.0, 20.0),
            Point::new(80.0, 60.0),
            Point::new(140.0, 30.0),
        ],
    ));
    let mut math = offscreen_math();
    let mut images = ImageCache::new();
    {
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().unwrap();
        paint_draft_object(&cr, &viewport, origin, &draft, &mut math, &mut images).unwrap();
        surface.flush();
    }
    let mut png = Vec::new();
    surface.write_to_png(&mut png).unwrap();
    let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
    let dark = decoded
        .pixels()
        .filter(|pixel| pixel[0] < 80 && pixel[1] < 80 && pixel[2] < 80)
        .count();
    assert!(dark > 100, "draft stroke was not painted ({dark} dark px)");
}
