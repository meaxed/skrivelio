//! M3 integration checks: offscreen multi-object pages, PDF worker and page cache behaviour.

use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::model::{
    EquationBlockObject, EquationRow, LineObject, Object, Page, StrokeObject, TextBoxObject,
};
use skrivelio_core::text_model::{TextBlock, TextBoxContent, TextRun};
use skrivelio_math::MathClient;
use skrivelio_render::page_cache::PageCache;
use std::sync::Arc;

fn offscreen_math() -> MathClient {
    MathClient::new().with_script("/nonexistent")
}

fn text_content() -> TextBoxContent {
    TextBoxContent {
        blocks: vec![TextBlock {
            runs: vec![skrivelio_core::text_model::Run::Text(TextRun {
                text: "M3 multi-object page with text".to_string(),
                ..TextRun::default()
            })],
            ..TextBlock::default()
        }],
        ..TextBoxContent::default()
    }
}

fn sample_png() -> Arc<Vec<u8>> {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 8, 4).unwrap();
    {
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(0.1, 0.4, 0.8);
        cr.paint().unwrap();
        surface.flush();
    }
    let mut png = Vec::new();
    surface.write_to_png(&mut png).unwrap();
    Arc::new(png)
}

#[test]
fn renders_all_eight_object_types_to_non_blank_png() {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 8, 4).unwrap();
    {
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(0.1, 0.4, 0.8);
        cr.paint().unwrap();
        surface.flush();
    }
    let mut png = Vec::new();
    surface.write_to_png(&mut png).unwrap();
    let png = Arc::new(png);

    let mut cache = PageCache::new(offscreen_math());
    cache
        .images_mut()
        .set_provider(Box::new(move |_| Some(Arc::clone(&png))));

    let mut page = Page::with_id("all-objects", (297.0, 210.0));
    page.objects = vec![
        Object::Rect(skrivelio_core::model::ShapeObject {
            fill: "#dbeafe".to_string(),
            stroke_width_pt: 2.0,
            ..skrivelio_core::model::ShapeObject::new("rect", Rect::new(10.0, 10.0, 60.0, 30.0))
        }),
        Object::Ellipse(skrivelio_core::model::ShapeObject {
            dash: "dash".to_string(),
            fill: "#fef3c7".to_string(),
            ..skrivelio_core::model::ShapeObject::new("ellipse", Rect::new(80.0, 10.0, 60.0, 30.0))
        }),
        Object::Line(LineObject::new_line(
            "line",
            Point::new(10.0, 55.0),
            Point::new(80.0, 90.0),
        )),
        Object::Arrow(LineObject::new_arrow(
            "arrow",
            Point::new(90.0, 55.0),
            Point::new(160.0, 90.0),
        )),
        Object::Stroke(StrokeObject::new(
            "stroke",
            vec![
                Point::new(10.0, 110.0),
                Point::new(35.0, 140.0),
                Point::new(70.0, 120.0),
                Point::new(105.0, 150.0),
            ],
        )),
        Object::TextBox(TextBoxObject::new(
            "text",
            Rect::new(180.0, 10.0, 100.0, 40.0),
            text_content(),
        )),
        Object::EquationBlock(EquationBlockObject::new(
            "equation",
            Rect::new(180.0, 60.0, 100.0, 30.0),
            vec![EquationRow::new(vec![String::new(), String::new()], "(1)")],
        )),
        Object::image(
            "image",
            Rect::new(10.0, 165.0, 60.0, 30.0),
            "asset",
            (8, 4),
            [0.0, 0.0, 1.0, 1.0],
        ),
    ];

    let render = cache
        .page_surface(&page, 7, 1.0, 2.0, None)
        .expect("render all object types");
    let (width_pt, height_pt) = page.size_pt();
    assert_eq!(render.width_px, (width_pt * 2.0).round() as u32);
    assert_eq!(render.height_px, (height_pt * 2.0).round() as u32);
    assert!(!render.pending_pdf);
    assert!(!render.cache_hit);

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("all_objects.png");
    {
        let mut file = std::fs::File::create(&path).unwrap();
        render.surface.write_to_png(&mut file).unwrap();
    }
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert!(bytes.len() > 1024);

    let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
    let non_white = decoded
        .pixels()
        .filter(|pixel| !(pixel[0] > 245 && pixel[1] > 245 && pixel[2] > 245))
        .count();
    assert!(non_white > 10_000, "page looks blank ({non_white} pixels)");
}

#[test]
fn sample_png_helper_is_valid() {
    let png = sample_png();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let decoded = image::load_from_memory(png.as_slice()).unwrap();
    assert_eq!(decoded.width(), 8);
}

#[test]
fn inline_math_baseline_alignment_and_painting() {
    let script = skrivelio_math::default_script_path();
    if !script.exists() {
        eprintln!("skipping live math test: mathsvc not available");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let mut math = MathClient::new()
        .with_script(script)
        .with_cache_dir(Some(directory.path().to_path_buf()));
    let content = TextBoxContent {
        blocks: vec![TextBlock {
            runs: vec![
                skrivelio_core::text_model::Run::Text(TextRun {
                    text: "Summe ".to_string(),
                    ..TextRun::default()
                }),
                skrivelio_core::text_model::Run::Math(skrivelio_core::text_model::MathRun::new(
                    r"\sum M_{i,A}=0",
                )),
                skrivelio_core::text_model::Run::Text(TextRun {
                    text: " und Integral".to_string(),
                    ..TextRun::default()
                }),
            ],
            ..TextBlock::default()
        }],
        ..TextBoxContent::default()
    };
    let layout = skrivelio_render::text_layout::layout_textbox(&content, 400.0, &mut math)
        .expect("layout inline math");
    assert_eq!(layout.math_atoms.len(), 1);
    assert!(
        layout.max_baseline_error_pt() <= 0.05,
        "baseline error {} pt",
        layout.max_baseline_error_pt()
    );

    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 900, 120).unwrap();
    {
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().unwrap();
        skrivelio_render::text_layout::paint_textbox(&cr, &layout, 2.0);
        surface.flush();
    }
    let mut png = Vec::new();
    surface.write_to_png(&mut png).unwrap();
    let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
    assert!(decoded.pixels().any(|pixel| pixel[0] < 200));
}
