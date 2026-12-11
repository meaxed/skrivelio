//! End-to-end PDF background persistence: import, save, reload and export.

use skrivelio_core::commands::UndoStack;
use skrivelio_core::geometry::Rect;
use skrivelio_core::model::{ImageObject, Object, TextBoxObject};
use skrivelio_core::text_model::TextBoxContent;
use skrivelio_core::Project;
use skrivelio_math::MathClient;
use skrivelio_pdf::{export_document_pdf, inspect_pdf_bytes, PdfRenderer};
use std::sync::atomic::AtomicBool;

/// A two-page PDF whose `/Pages` node owns `/MediaBox` and `/Resources`, forcing extraction to
/// resolve inherited attributes from the parent chain.
fn synthetic_two_page_pdf() -> Vec<u8> {
    use lopdf::{dictionary, Document, Object as PdfObject, Stream};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let resources_id = document.add_object(dictionary! {});
    let page_one_content = document.add_object(Stream::new(
        lopdf::Dictionary::new(),
        b"1 0 0 rg\n50 700 300 100 re f\n".to_vec(),
    ));
    let page_two_content = document.add_object(Stream::new(
        lopdf::Dictionary::new(),
        b"0 0.6 0 rg\n50 700 300 100 re f\n".to_vec(),
    ));
    let page_one = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => page_one_content,
    });
    let page_two = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => page_two_content,
    });
    let pages = dictionary! {
        "Type" => "Pages",
        "Kids" => vec![PdfObject::Reference(page_one), PdfObject::Reference(page_two)],
        "Count" => 2,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Resources" => PdfObject::Reference(resources_id),
    };
    document
        .objects
        .insert(pages_id, PdfObject::Dictionary(pages));
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

fn png_asset() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(40, 30, image::Rgba([20, 110, 210, 255]));
    let mut cursor = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut cursor, image::ImageFormat::Png)
        .unwrap();
    cursor.into_inner()
}

fn add_content_objects(project: &mut Project, pdf_sha: &str, image_sha: &str) {
    let page_ids = project.document.page_order.clone();
    for (index, page_id) in page_ids.iter().enumerate() {
        let text = Object::TextBox(TextBoxObject::new(
            format!("text-{index}"),
            Rect::new(60.0, 80.0, 260.0, 70.0),
            TextBoxContent::default().with_text(format!("Page {} background", index + 1)),
        ));
        let image = Object::Image(ImageObject::new(
            format!("image-{index}"),
            Rect::new(360.0, 80.0, 120.0, 90.0),
            image_sha,
            (40, 30),
            [0.0, 0.0, 1.0, 1.0],
        ));
        let page = project.document.pages.get_mut(page_id).unwrap();
        assert_eq!(page.background.asset.as_deref(), Some(pdf_sha));
        page.objects.push(text);
        page.objects.push(image);
    }
}

#[test]
fn pdf_background_survives_save_load_and_multipage_export() {
    let pdf_bytes = synthetic_two_page_pdf();
    let source_info = inspect_pdf_bytes(&pdf_bytes).unwrap();
    assert_eq!(source_info.page_count(), 2);

    let mut project = Project::new((210.0, 297.0));
    let (command, first_index) =
        crate::pdf_import::import_pdf_bytes(&mut project, &pdf_bytes, 0).unwrap();
    assert_eq!(first_index, 0);
    let mut undo = UndoStack::default();
    assert!(undo
        .do_command(command, &mut project.document, None, None)
        .unwrap());
    assert_eq!(project.document.page_order.len(), 2);
    let pdf_sha = project
        .assets
        .values()
        .find(|asset| asset.kind == "pdf")
        .map(|asset| asset.sha256.clone())
        .expect("PDF asset imported");

    let image_sha = project.add_asset(&png_asset(), "png", "image").unwrap();
    add_content_objects(&mut project, &pdf_sha, &image_sha);
    project.validate().unwrap();

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("pdf-background.skrivelio");
    project
        .save(Some(&path), Some("2026-01-01T00:00:00Z"), false)
        .unwrap();

    let loaded = Project::load(&path).unwrap();
    let asset = loaded
        .assets
        .get(&pdf_sha)
        .expect("PDF asset survives save/load");
    assert_eq!(asset.kind, "pdf");
    assert_eq!(asset.extension, "pdf");
    assert_eq!(asset.data, pdf_bytes, "PDF bytes must round-trip exactly");

    assert_eq!(loaded.document.page_order.len(), 2);
    for (index, page_id) in loaded.document.page_order.iter().enumerate() {
        let page = &loaded.document.pages[page_id];
        assert_eq!(page.background.kind, "pdf");
        assert_eq!(page.background.asset.as_deref(), Some(pdf_sha.as_str()));
        assert_eq!(page.background.source_page, index as i64);
        assert!(
            page.objects
                .iter()
                .any(|object| matches!(object, Object::TextBox(_))),
            "page {} keeps its text box",
            index
        );
        assert!(
            page.objects
                .iter()
                .any(|object| matches!(object, Object::Image(_))),
            "page {} keeps its image",
            index
        );
    }

    let mut math = MathClient::new();
    let cancel = AtomicBool::new(false);
    let mut progress = Vec::new();
    let export = export_document_pdf(
        &loaded,
        &[0, 1],
        &mut math,
        |done, total| progress.push((done, total)),
        &cancel,
    )
    .unwrap();
    assert_eq!(progress, vec![(1, 2), (2, 2)]);
    let export_info = inspect_pdf_bytes(&export).unwrap();
    assert_eq!(
        export_info.page_count(),
        2,
        "two source pages must export as two pages, not three"
    );

    match PdfRenderer::new() {
        Ok(renderer) => {
            for (index, expected_green) in [(0, false), (1, true)] {
                let rendered = renderer
                    .render_bytes(&export, index, 595, 842, false)
                    .unwrap();
                assert!(
                    !rendered.is_blank(),
                    "exported page {} must rasterize its PDF background",
                    index + 1
                );
                // Sample inside the source PDF's 300x100 pt coloured rectangle: PDF user-space
                // (50..350, 700..800) becomes view-space (50..350, 42..142).
                let width = rendered.width_px as usize;
                let sample = (60 * width + 100) * 4;
                let pixel = &rendered.rgba[sample..sample + 4];
                if expected_green {
                    assert!(
                        pixel[1] > 80 && pixel[0] < 120,
                        "page 2 must keep its green source background, got {pixel:?}"
                    );
                } else {
                    assert!(
                        pixel[0] > 120 && pixel[1] < 120,
                        "page 1 must keep its red source background, got {pixel:?}"
                    );
                }
            }
        }
        Err(error) => eprintln!("skipping PDFium raster assertions: {error}"),
    }
}
