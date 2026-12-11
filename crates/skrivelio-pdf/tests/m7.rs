//! M7 full-document vector export acceptance tests.

use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::model::{
    EquationBlockObject, EquationRow, Page, PageBackground, TextBoxObject,
};
use skrivelio_core::text_model::{MathRun, Run, TextBlock, TextBoxContent, TextRun};
use skrivelio_core::units::{mm_to_pt, pt_to_mm};
use skrivelio_core::{Object, Project};
use skrivelio_math::MathClient;
use skrivelio_pdf::{export_document_pdf, inspect_pdf_bytes, PdfError, PdfRenderer};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

/// PDFium bindings are process-global, so tests creating a renderer must not overlap.
static PDFIUM_LOCK: Mutex<()> = Mutex::new(());

fn pdfium_guard() -> std::sync::MutexGuard<'static, ()> {
    PDFIUM_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}

fn math_client() -> MathClient {
    let script = skrivelio_math::default_script_path();
    if script.exists() {
        MathClient::new().with_script(script)
    } else {
        MathClient::new().with_script("/nonexistent")
    }
}

fn png_asset() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(120, 90, image::Rgba([20, 110, 210, 255]));
    let mut cursor = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, image::ImageFormat::Png)
        .unwrap();
    cursor.into_inner()
}

fn document_with_all_types() -> Project {
    let mut project = Project::empty();
    let image_bytes = png_asset();
    let image_asset = project.add_asset(&image_bytes, "png", "image").unwrap();

    let mut content = TextBoxContent::default();
    content.blocks.push(TextBlock {
        runs: vec![
            Run::Text(TextRun::new("M7 vector export ")),
            Run::Math(MathRun::new(r"\sum_{i=0}^{n} i^2")),
        ],
        ..TextBlock::default()
    });
    let text = Object::TextBox(TextBoxObject::new(
        "text",
        Rect::new(30.0, 40.0, 360.0, 80.0),
        content,
    ));
    let equation = Object::EquationBlock(EquationBlockObject::new(
        "equation",
        Rect::new(30.0, 140.0, 360.0, 70.0),
        vec![EquationRow::new(
            vec![r"x^2 + y^2 = z^2".to_string(), r"\frac{a}{b}".to_string()],
            "(1)",
        )],
    ));
    let mut rect = Object::rect("rect", Rect::new(30.0, 240.0, 90.0, 50.0));
    if let Object::Rect(shape) = &mut rect {
        shape.fill = "#ddeeff".to_string();
        shape.stroke_width_pt = 2.0;
        shape.dash = "dash".to_string();
    }
    let mut ellipse = Object::ellipse("ellipse", Rect::new(140.0, 240.0, 90.0, 50.0));
    if let Object::Ellipse(shape) = &mut ellipse {
        shape.fill = "#ffe0cc".to_string();
    }
    let mut line = Object::Line(skrivelio_core::model::LineObject::new_line(
        "line",
        Point::new(30.0, 320.0),
        Point::new(180.0, 350.0),
    ));
    if let Object::Line(value) = &mut line {
        value.dash = "dot".to_string();
    }
    let arrow = Object::Arrow(skrivelio_core::model::LineObject::new_arrow(
        "arrow",
        Point::new(200.0, 320.0),
        Point::new(340.0, 360.0),
    ));
    let stroke = Object::Stroke(skrivelio_core::model::StrokeObject::new(
        "stroke",
        vec![
            Point::new(30.0, 390.0),
            Point::new(90.0, 430.0),
            Point::new(160.0, 400.0),
        ],
    ));
    let image = Object::Image(skrivelio_core::model::ImageObject::new(
        "image",
        Rect::new(220.0, 400.0, 120.0, 90.0),
        image_asset,
        (120, 90),
        [0.05, 0.05, 0.95, 0.95],
    ));

    let mut blank = Page::with_id("blank", (210.0, 297.0));
    blank.objects = vec![text, equation, rect, ellipse, line, arrow, stroke, image];
    project.document.insert_page(blank, None).unwrap();

    let rotated_bytes = std::fs::read(fixture("size_a4_portrait_90.pdf")).unwrap();
    let rotated_sha = project.add_asset(&rotated_bytes, "pdf", "pdf").unwrap();
    let rotated_info = skrivelio_pdf::inspect_pdf_bytes(&rotated_bytes).unwrap();
    let rotated_page = rotated_info.page(0).unwrap();
    let (rotated_w, rotated_h) = rotated_page.visible_size_pt();
    project
        .document
        .insert_page(
            Page {
                id: "rotated".to_string(),
                size_mm: (pt_to_mm(rotated_w), pt_to_mm(rotated_h)),
                background: PageBackground {
                    kind: "pdf".to_string(),
                    asset: Some(rotated_sha),
                    source_page: 0,
                    page_rotation: rotated_page.rotation,
                },
                objects: Vec::new(),
            },
            None,
        )
        .unwrap();

    let annotated_bytes = std::fs::read(fixture("annotated_synthetic.pdf")).unwrap();
    let annotated_sha = project.add_asset(&annotated_bytes, "pdf", "pdf").unwrap();
    let annotated_info = skrivelio_pdf::inspect_pdf_bytes(&annotated_bytes).unwrap();
    let annotated_page = annotated_info.page(0).unwrap();
    let (annotated_w, annotated_h) = annotated_page.visible_size_pt();
    project
        .document
        .insert_page(
            Page {
                id: "extended".to_string(),
                size_mm: (pt_to_mm(annotated_w) + 50.0, pt_to_mm(annotated_h) + 40.0),
                background: PageBackground {
                    kind: "pdf".to_string(),
                    asset: Some(annotated_sha),
                    source_page: 0,
                    page_rotation: annotated_page.rotation,
                },
                objects: Vec::new(),
            },
            None,
        )
        .unwrap();
    project.validate().unwrap();
    project
}

#[test]
fn exports_all_objects_composes_backgrounds_and_rasterizes() {
    let rotated_path = fixture("size_a4_portrait_90.pdf");
    let annotated_path = fixture("annotated_synthetic.pdf");
    if !rotated_path.exists() || !annotated_path.exists() {
        eprintln!("skipping M7 export test: reference PDFs unavailable");
        return;
    }
    let project = document_with_all_types();
    let mut math = math_client();
    let cancel = AtomicBool::new(false);
    let mut progress = Vec::new();
    let bytes = export_document_pdf(
        &project,
        &[0, 1, 2],
        &mut math,
        |done, total| progress.push((done, total)),
        &cancel,
    )
    .unwrap();
    assert_eq!(progress, vec![(1, 3), (2, 3), (3, 3)]);
    let info = inspect_pdf_bytes(&bytes).unwrap();
    assert_eq!(info.page_count(), 3);
    assert_eq!(
        info.page(0).unwrap().image_xobjects.len(),
        1,
        "only the explicit ImageObject may be raster; text/math stay vector"
    );

    let rotated_source = inspect_pdf_bytes(&std::fs::read(&rotated_path).unwrap()).unwrap();
    let rotated_source_page = rotated_source.page(0).unwrap();
    let rotated_export = info.page(1).unwrap();
    assert_eq!(rotated_export.rotation, rotated_source_page.rotation);
    assert!(
        (rotated_export.media_box.width() - rotated_source_page.media_box.width()).abs() < 0.01
    );
    assert!((rotated_export.crop_box.width() - rotated_source_page.crop_box.width()).abs() < 0.01);
    assert_eq!(
        rotated_export.annotation_count,
        rotated_source_page.annotation_count
    );

    let annotated_source = inspect_pdf_bytes(&std::fs::read(&annotated_path).unwrap()).unwrap();
    let annotated_source_page = annotated_source.page(0).unwrap();
    let extended_export = info.page(2).unwrap();
    assert!(
        (extended_export.crop_box.width()
            - (annotated_source_page.crop_box.width() + mm_to_pt(50.0)))
        .abs()
            < 0.05
    );
    assert!(
        (extended_export.crop_box.height()
            - (annotated_source_page.crop_box.height() + mm_to_pt(40.0)))
        .abs()
            < 0.05
    );
    assert_eq!(
        extended_export.annotation_rects,
        annotated_source_page.annotation_rects
    );

    let _pdfium = pdfium_guard();
    if let Ok(renderer) = PdfRenderer::new() {
        for index in 0..3 {
            let page = info.page(index).unwrap();
            let (width, height) = page.visible_size_pt();
            let rendered = renderer
                .render_bytes(
                    &bytes,
                    index,
                    240,
                    (240.0 * height / width).round() as u32,
                    true,
                )
                .unwrap();
            assert!(
                !rendered.is_blank(),
                "exported page {} should rasterize non-blank",
                index + 1
            );
        }
    } else {
        eprintln!("skipping PDFium raster assertions: libpdfium unavailable");
    }
}

#[test]
fn exported_content_stays_top_left_oriented() {
    let mut project = Project::empty();
    let mut page = Page::with_id("orientation", (pt_to_mm(595.0), pt_to_mm(842.0)));
    let mut rect = Object::rect("top-left", Rect::new(20.0, 20.0, 120.0, 120.0));
    if let Object::Rect(shape) = &mut rect {
        shape.fill = "#000000".to_string();
        shape.stroke_width_pt = 0.0;
    }
    page.objects.push(rect);
    project.document.insert_page(page, None).unwrap();
    let mut math = math_client();
    let cancel = AtomicBool::new(false);
    let bytes = export_document_pdf(&project, &[0], &mut math, |_, _| {}, &cancel).unwrap();

    let _pdfium = pdfium_guard();
    let renderer = match PdfRenderer::new() {
        Ok(renderer) => renderer,
        Err(error) => {
            eprintln!("skipping orientation raster test: {error}");
            return;
        }
    };
    let rendered = renderer.render_bytes(&bytes, 0, 595, 842, false).unwrap();
    let width = rendered.width_px as usize;
    let height = rendered.height_px as usize;
    let mut top_left = 0usize;
    let mut bottom_left = 0usize;
    for y in 0..height {
        for x in 0..width / 2 {
            let offset = (y * width + x) * 4;
            let pixel = &rendered.rgba[offset..offset + 4];
            if pixel[3] > 8 && !(pixel[0] > 245 && pixel[1] > 245 && pixel[2] > 245) {
                if y < height / 2 {
                    top_left += 1;
                } else {
                    bottom_left += 1;
                }
            }
        }
    }
    assert!(
        top_left > 500,
        "expected dark pixels in top-left quadrant, got {top_left}"
    );
    assert_eq!(
        bottom_left, 0,
        "bottom-left quadrant must stay white (content is not flipped)"
    );
}

/// Bounding box of pixels matching `predicate` inside an optional rectangular search region.
fn ink_bounds(
    rendered: &skrivelio_pdf::RenderedImage,
    region: Option<(usize, usize, usize, usize)>,
    predicate: impl Fn(&[u8]) -> bool,
) -> Option<(usize, usize, usize, usize)> {
    let width = rendered.width_px as usize;
    let (x0, y0, x1, y1) = region.unwrap_or((0, 0, width, rendered.height_px as usize));
    let mut bounds: Option<(usize, usize, usize, usize)> = None;
    for y in y0..y1.min(rendered.height_px as usize) {
        for x in x0..x1.min(width) {
            let offset = (y * width + x) * 4;
            let pixel = &rendered.rgba[offset..offset + 4];
            if predicate(pixel) {
                bounds = Some(match bounds {
                    None => (x, y, x, y),
                    Some((lx, ly, rx, ry)) => (lx.min(x), ly.min(y), rx.max(x), ry.max(y)),
                });
            }
        }
    }
    bounds
}

#[test]
fn canvas_and_pdf_export_positions_match() {
    let mut project = Project::empty();
    let mut page = Page::with_id("alignment", (210.0, 297.0));
    let mut rect = Object::rect("black-rect", Rect::new(80.0, 120.0, 100.0, 60.0));
    if let Object::Rect(shape) = &mut rect {
        shape.fill = "#000000".to_string();
        shape.stroke_width_pt = 0.0;
    }
    page.objects.push(rect);

    let image_bytes = {
        let image = image::RgbaImage::from_pixel(120, 80, image::Rgba([0, 0, 255, 255]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    };
    let image_sha = project.add_asset(&image_bytes, "png", "image").unwrap();
    page.objects
        .push(Object::Image(skrivelio_core::model::ImageObject::new(
            "blue-image",
            Rect::new(240.0, 120.0, 120.0, 80.0),
            image_sha,
            (120, 80),
            [0.0, 0.0, 1.0, 1.0],
        )));

    let mut content = TextBoxContent::default().with_text("Hello\nWorld");
    content.default_style.size_pt = Some(12.0);
    content.padding_pt = 4.0;
    // line_spacing = 1.0 keeps the line box equal to the font's natural ascent+descent so the
    // first ink row directly reflects the TrueType ascent/cap-height baseline.
    if let Some(block) = content.blocks.first_mut() {
        block.line_spacing = 1.0;
    }
    page.objects.push(Object::TextBox(TextBoxObject::new(
        "text",
        Rect::new(80.0, 240.0, 200.0, 60.0),
        content,
    )));
    project.document.insert_page(page, None).unwrap();
    project.validate().unwrap();

    let mut math = math_client();
    let cancel = AtomicBool::new(false);
    let bytes = export_document_pdf(&project, &[0], &mut math, |_, _| {}, &cancel).unwrap();

    let _pdfium = pdfium_guard();
    let renderer = match PdfRenderer::new() {
        Ok(renderer) => renderer,
        Err(error) => {
            eprintln!("skipping alignment raster test: {error}");
            return;
        }
    };
    let rendered = renderer.render_bytes(&bytes, 0, 595, 842, false).unwrap();

    let black = ink_bounds(&rendered, Some((40, 80, 220, 220)), |pixel| {
        pixel[0] < 60 && pixel[1] < 60 && pixel[2] < 60
    })
    .expect("black rectangle must rasterize");
    assert!(black.0.abs_diff(80) <= 1, "rect left edge: {black:?}");
    assert!(black.1.abs_diff(120) <= 1, "rect top edge: {black:?}");
    assert!(
        (black.2 + 1).abs_diff(180) <= 1,
        "rect right edge: {black:?}"
    );
    assert!(
        (black.3 + 1).abs_diff(180) <= 1,
        "rect bottom edge: {black:?}"
    );

    let blue = ink_bounds(&rendered, Some((200, 80, 400, 220)), |pixel| {
        pixel[2] > 150 && pixel[0] < 80 && pixel[1] < 80
    })
    .expect("blue image must rasterize");
    assert!(blue.0.abs_diff(240) <= 1, "image left edge: {blue:?}");
    assert!(blue.1.abs_diff(120) <= 1, "image top edge: {blue:?}");
    assert!(
        (blue.2 + 1).abs_diff(360) <= 1,
        "image right edge: {blue:?}"
    );
    assert!(
        (blue.3 + 1).abs_diff(200) <= 1,
        "image bottom edge: {blue:?}"
    );

    let text = ink_bounds(&rendered, Some((60, 225, 320, 320)), |pixel| {
        pixel[0] < 90 && pixel[1] < 90 && pixel[2] < 90 && pixel[3] > 16
    })
    .expect("text must rasterize");
    let padding = 4;
    assert!(
        text.0.abs_diff(80 + padding) <= 2,
        "text left ink starts at {} (expected ~{})",
        text.0,
        80 + padding
    );
    assert!(
        text.1.abs_diff(240 + padding) <= 2,
        "text top ink starts at {} (expected ~{})",
        text.1,
        240 + padding
    );
}

fn large_four_page_pdf() -> Vec<u8> {
    use lopdf::{dictionary, Dictionary, Document, Object as PdfObject, Stream};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let mut kids = Vec::new();
    for index in 0..4 {
        let mut content = format!(
            "{} {} {} rg\n50 50 120 100 re f\n",
            0.2 + 0.15 * index as f64,
            0.3,
            0.8 - 0.15 * index as f64
        )
        .into_bytes();
        while content.len() < 20 * 1024 {
            content.extend_from_slice(b"% unique page padding payload 0123456789\n");
        }
        let content_id = document.add_object(Stream::new(Dictionary::new(), content));
        let page = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        });
        kids.push(PdfObject::Reference(page));
    }
    document.objects.insert(
        pages_id,
        PdfObject::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => 4,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        }),
    );
    let catalog = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn multipage_export_does_not_duplicate_unreachable_source_objects() {
    let source = large_four_page_pdf();
    assert!(source.len() >= 4 * 20 * 1024);
    let info = inspect_pdf_bytes(&source).unwrap();
    assert_eq!(info.page_count(), 4);

    let mut project = Project::empty();
    let asset = project.add_asset(&source, "pdf", "pdf").unwrap();
    for (index, page_info) in info.pages.iter().enumerate() {
        let (width, height) = page_info.visible_size_pt();
        project
            .document
            .insert_page(
                Page {
                    id: format!("large-{index}"),
                    size_mm: (pt_to_mm(width), pt_to_mm(height)),
                    background: PageBackground {
                        kind: "pdf".to_string(),
                        asset: Some(asset.clone()),
                        source_page: index as i64,
                        page_rotation: page_info.rotation,
                    },
                    objects: Vec::new(),
                },
                None,
            )
            .unwrap();
    }
    project.validate().unwrap();

    let mut math = math_client();
    let cancel = AtomicBool::new(false);
    let bytes =
        export_document_pdf(&project, &[0, 1, 2, 3], &mut math, |_, _| {}, &cancel).unwrap();
    let exported = inspect_pdf_bytes(&bytes).unwrap();
    assert_eq!(exported.page_count(), 4);
    assert!(
        bytes.len() < source.len() * 5 / 2,
        "exported {} bytes must stay below 2.5x the {} byte source (no N^2 object duplication)",
        bytes.len(),
        source.len()
    );

    let _pdfium = pdfium_guard();
    if let Ok(renderer) = PdfRenderer::new() {
        for index in 0..4 {
            let rendered = renderer
                .render_bytes(&bytes, index, 120, 170, false)
                .unwrap();
            assert!(!rendered.is_blank(), "page {} must rasterize", index + 1);
        }
    } else {
        eprintln!("skipping PDFium raster assertions: libpdfium unavailable");
    }
}

#[test]
fn cancellation_is_clean() {
    let project = document_with_all_types();
    let mut math = math_client();
    let cancel = AtomicBool::new(true);
    let error =
        export_document_pdf(&project, &[0, 1, 2], &mut math, |_, _| {}, &cancel).unwrap_err();
    assert!(matches!(error, PdfError::Cancelled));
}
