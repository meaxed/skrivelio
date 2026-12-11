//! M5 canvas text-edit overlay and layout-query tests (headless, no GTK).

use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::text_model::{MathRun, Run, TextBlock, TextBoxContent, TextRun};
use skrivelio_math::MathClient;
use skrivelio_render::{
    layout_textbox, measure_natural_size, paint_text_edit_overlay, Caret, ViewportTransform,
};

fn script() -> Option<std::path::PathBuf> {
    let path = skrivelio_math::default_script_path();
    path.exists().then_some(path)
}

#[test]
fn edit_overlay_paints_selection_and_caret_with_inline_math() {
    let Some(script) = script() else {
        eprintln!("skipping live math overlay test: reference mathsvc unavailable");
        return;
    };
    let mut math = MathClient::new().with_script(script);
    let content = TextBoxContent {
        blocks: vec![
            TextBlock {
                runs: vec![
                    Run::Text(TextRun::new("Rich ")),
                    Run::Math(MathRun::new(r"\sum M_{i,A}=0")),
                    Run::Text(TextRun::new(" text")),
                ],
                ..TextBlock::default()
            },
            TextBlock {
                runs: vec![Run::Text(TextRun::new("second line"))],
                ..TextBlock::default()
            },
        ],
        ..TextBoxContent::default()
    };
    let layout = layout_textbox(&content, 300.0, &mut math).unwrap();
    let start = Caret {
        block: 0,
        run: 0,
        offset: 1,
    };
    let end = Caret {
        block: 1,
        run: 0,
        offset: 6,
    };
    let caret = layout.caret_rect(end).expect("caret rect");
    assert!(caret.x >= layout.padding_pt);
    let selection = layout.selection_rects(start, end);
    assert!(selection.len() >= 2);

    let atom = &layout.math_atoms[0];
    assert_eq!(
        layout.math_atom_at(Point::new(
            atom.x_pt + layout.padding_pt + atom.width_pt / 2.0,
            atom.baseline_pt + layout.padding_pt - atom.ascent_pt / 2.0,
        )),
        Some((0, 1))
    );
    let hit = layout
        .xy_to_cursor(
            atom.x_pt + layout.padding_pt + 1.0,
            atom.baseline_pt + layout.padding_pt,
        )
        .expect("xy_to_cursor");
    assert_eq!(hit.block, 0);
    assert_eq!(hit.run, 1);

    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 640, 360).unwrap();
    let viewport = ViewportTransform::new(2.0, Point::new(20.0, 20.0), 1.0);
    let origin = Point::new(10.0, 10.0);
    let box_rect = Rect::new(0.0, 0.0, 360.0, 100.0);
    {
        let cr = cairo::Context::new(&surface).unwrap();
        cr.set_source_rgb(1.0, 1.0, 1.0);
        cr.paint().unwrap();
        paint_text_edit_overlay(
            &cr,
            &viewport,
            origin,
            box_rect,
            0.0,
            &layout,
            end,
            Some((start, end)),
            true,
        );
        surface.flush();
    }
    let mut png = Vec::new();
    surface.write_to_png(&mut png).unwrap();
    let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
    let accent = decoded
        .pixels()
        .filter(|pixel| u16::from(pixel[2]) > u16::from(pixel[0]) + 30)
        .count();
    assert!(accent > 100, "selection/caret accent painted {accent} px");
}

#[test]
fn natural_size_unwraps_then_clamps_and_wraps() {
    let mut math = MathClient::new().with_script("/nonexistent");
    let content = TextBoxContent::default().with_text("Hello world");
    let (natural_w, natural_h) = measure_natural_size(&content, 1000.0, &mut math).unwrap();
    assert!(natural_w > 40.0, "natural width {natural_w}");
    assert!(natural_h > 0.0);
    let (clamped_w, clamped_h) = measure_natural_size(&content, 40.0, &mut math).unwrap();
    assert!((clamped_w - 40.0).abs() < 1e-9);
    assert!(
        clamped_h > natural_h,
        "wrapped height {clamped_h} should exceed unwrapped {natural_h}"
    );
}

#[test]
fn selection_rects_split_wrapped_lines() {
    let mut math = MathClient::new().with_script("/nonexistent");
    let text = format!("{}end", "word ".repeat(40));
    let content = TextBoxContent::default().with_text(&text);
    let layout = layout_textbox(&content, 80.0, &mut math).unwrap();
    let lines = layout.blocks[0].lines.len();
    assert!(lines > 2, "expected wrapped lines, got {lines}");
    let chars = text.chars().count();
    let rects = layout.selection_rects(
        Caret {
            block: 0,
            run: 0,
            offset: 0,
        },
        Caret {
            block: 0,
            run: 0,
            offset: chars,
        },
    );
    assert!(
        rects.len() >= lines,
        "expected one rect per visual line ({lines}), got {}",
        rects.len()
    );
    assert!(rects.iter().all(|rect| rect.w > 0.0 && rect.h > 0.0));
    assert!(
        rects.iter().all(|rect| rect.h < layout.blocks[0].height_pt),
        "a wrapped selection must not collapse into one block-tall rectangle"
    );
}

#[test]
fn edit_overlay_handles_rotation() {
    let mut math = MathClient::new().with_script("/nonexistent");
    let content = TextBoxContent::default().with_text("rotated text");
    let layout = layout_textbox(&content, 200.0, &mut math).unwrap();
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 400, 300).unwrap();
    let viewport = ViewportTransform::new(1.0, Point::new(10.0, 10.0), 1.0);
    let cr = cairo::Context::new(&surface).unwrap();
    cr.set_source_rgb(1.0, 1.0, 1.0);
    cr.paint().unwrap();
    paint_text_edit_overlay(
        &cr,
        &viewport,
        Point::new(5.0, 5.0),
        Rect::new(0.0, 0.0, 200.0, 50.0),
        30.0,
        &layout,
        Caret {
            block: 0,
            run: 0,
            offset: 0,
        },
        None,
        false,
    );
    surface.flush();
    let mut png = Vec::new();
    surface.write_to_png(&mut png).unwrap();
    assert!(png.len() > 100);
}
