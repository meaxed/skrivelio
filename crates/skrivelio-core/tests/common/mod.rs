//! Shared fixtures mirroring `visual-editor/tests/model_fixtures.py`.

#![allow(dead_code)]

use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::model::{Document, EquationRow, Object, Page, PageBackground};
use skrivelio_core::project::Project;
use skrivelio_core::text_model::{MathRun, Run, RunStyle, TextBlock, TextBoxContent, TextRun};
use std::collections::BTreeMap;

pub const PDF_ASSET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const IMAGE_ASSET: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn text_run(text: &str) -> Run {
    Run::Text(TextRun::new(text))
}

fn math_run(tex: &str, italic: bool) -> Run {
    Run::Math(MathRun {
        tex: tex.to_string(),
        display: false,
        style: RunStyle {
            italic: italic.then_some(true),
            ..RunStyle::default()
        },
    })
}

pub fn all_objects() -> Vec<Object> {
    let text_content = TextBoxContent {
        blocks: vec![
            TextBlock {
                runs: vec![
                    text_run("2. Momentengleichgewichte um "),
                    math_run("A", true),
                    text_run(":"),
                ],
                align: "left".to_string(),
                line_spacing: 1.15,
            },
            TextBlock {
                runs: vec![math_run(r"\sum M_{i,A}=0", false)],
                align: "center".to_string(),
                line_spacing: 1.15,
            },
        ],
        default_style: RunStyle {
            family: Some("DejaVu Serif".to_string()),
            size_pt: Some(12.0),
            color: Some("#111111".to_string()),
            ..RunStyle::default()
        },
        padding_pt: 4.0,
    };
    let text = Object::textbox("obj-text", Rect::new(72.0, 96.0, 300.0, 80.0), text_content);

    let equation = Object::equation_block(
        "obj-equation",
        Rect::new(72.0, 220.0, 450.0, 90.0),
        vec![
            EquationRow::new(
                vec![
                    "Stab ①:".to_string(),
                    r"\sum M_{i,A}=0:".to_string(),
                    r"F_B l_1\cos\varphi_1 - M_A = 0".to_string(),
                ],
                "(1)",
            ),
            EquationRow::new(
                vec![
                    "Stab ②:".to_string(),
                    r"\sum M_{i,A}=0:".to_string(),
                    r"-F_C l_2\cos\varphi_2 + M_A = 0".to_string(),
                ],
                "(2)",
            ),
        ],
    );

    let mut image = Object::image(
        "obj-image",
        Rect::new(300.0, 340.0, 120.0, 90.0),
        IMAGE_ASSET,
        (800, 600),
        [0.1, 0.0, 0.9, 1.0],
    );
    if let Object::Image(image) = &mut image {
        image.geometry.rotation = 5.5;
    }

    let mut rect = Object::rect("obj-rect", Rect::new(80.0, 460.0, 100.0, 60.0));
    if let Object::Rect(shape) = &mut rect {
        shape.stroke_color = "#0055aa".to_string();
        shape.stroke_width_pt = 1.5;
        shape.fill = "#ffeecc".to_string();
        shape.dash = "dash".to_string();
    }

    let mut ellipse = Object::ellipse("obj-ellipse", Rect::new(220.0, 460.0, 80.0, 60.0));
    if let Object::Ellipse(shape) = &mut ellipse {
        shape.geometry.rotation = 15.0;
    }

    let mut line = Object::Line(skrivelio_core::model::LineObject::new_line(
        "obj-line",
        Point::new(80.0, 560.0),
        Point::new(300.0, 560.0),
    ));
    if let Object::Line(line) = &mut line {
        line.width_pt = 2.0;
    }

    let arrow = Object::Arrow(skrivelio_core::model::LineObject::new_arrow(
        "obj-arrow",
        Point::new(80.0, 600.0),
        Point::new(260.0, 640.0),
    ));

    let mut stroke = Object::Stroke(skrivelio_core::model::StrokeObject::new(
        "obj-stroke",
        vec![
            Point::new(80.0, 660.0),
            Point::new(100.0, 675.0),
            Point::new(140.0, 665.0),
            Point::new(180.0, 690.0),
        ],
    ));
    if let Object::Stroke(stroke) = &mut stroke {
        stroke.color = "#aa0000".to_string();
        stroke.width_pt = 1.25;
    }

    vec![text, equation, image, rect, ellipse, line, arrow, stroke]
}

pub fn sample_document() -> Document {
    let page1 = Page {
        id: "page-1".to_string(),
        size_mm: (210.0, 297.0),
        background: PageBackground::default(),
        objects: all_objects(),
    };
    let page2 = Page {
        id: "page-2".to_string(),
        size_mm: (297.0, 210.0),
        background: PageBackground {
            kind: "pdf".to_string(),
            asset: Some(PDF_ASSET.to_string()),
            source_page: 1,
            page_rotation: 90,
        },
        objects: vec![Object::textbox(
            "obj-note",
            Rect::new(50.0, 50.0, 200.0, 40.0),
            TextBoxContent::default().with_text("Notiz auf PDF"),
        )],
    };
    Document {
        pages: BTreeMap::from([("page-1".to_string(), page1), ("page-2".to_string(), page2)]),
        page_order: vec!["page-1".to_string(), "page-2".to_string()],
    }
}

pub fn sample_project() -> Project {
    let mut project = Project::empty();
    let pdf_sha = project
        .add_asset(b"%PDF-1.4\n% Skrivelio test fixture\n", "pdf", "pdf")
        .expect("pdf asset");
    let image_sha = project
        .add_asset(b"\x89PNG\r\n\x1a\nfixture-image", "png", "image")
        .expect("image asset");
    let mut document = sample_document();
    if let Some((_, obj, _)) = document.find_object("obj-image") {
        let mut replacement = obj.clone();
        if let Object::Image(image) = &mut replacement {
            image.asset = image_sha;
        }
        document
            .replace_object("obj-image", replacement)
            .expect("replace image");
    }
    document
        .page_mut("page-2")
        .expect("page-2")
        .background
        .asset = Some(pdf_sha);
    project.document = document;
    project
}
