//! M0 acceptance tests: schema compatibility, byte stability, undo, archives and the golden
//! reference `.techdoc` fixture.

mod common;

use serde_json::{json, Value};
use skrivelio_core::commands::{
    add_object, add_page, delete_object, delete_objects, duplicate_page, edit_object, move_page,
    reorder_page_objects, UndoStack,
};
use skrivelio_core::geometry::{Point, Rect};
use skrivelio_core::model::{Document, Object, Page};
use skrivelio_core::object_clipboard::{decode_objects, encode_objects};
use skrivelio_core::project::{Project, ProjectError};
use skrivelio_core::serialize::{
    document_bytes, document_from_bytes, document_from_dict, document_to_dict, object_from_dict,
    object_to_dict, CURRENT_SCHEMA_VERSION,
};
use skrivelio_core::text_clipboard::{decode_content, encode_content};
use skrivelio_core::text_model::TextBoxContent;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

const FIXED: &str = "2026-01-02T03:04:05+00:00";

fn temp_path(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(name);
    (dir, path)
}

// --- serialization -------------------------------------------------------------------

#[test]
fn every_object_type_round_trips() {
    let objects = common::all_objects();
    assert_eq!(objects.len(), 8);
    let mut seen = HashSet::new();
    for obj in &objects {
        let first = object_to_dict(obj).expect("serialize");
        let rebuilt = object_from_dict(&first).expect("deserialize");
        let second = object_to_dict(&rebuilt).expect("reserialize");
        assert_eq!(first, second);
        assert_eq!(rebuilt.id(), obj.id());
        assert_eq!(rebuilt.object_type(), obj.object_type());
        seen.insert(obj.object_type().to_string());
    }
    assert_eq!(seen.len(), 8);
}

#[test]
fn document_round_trip_is_byte_stable() {
    let document = common::sample_document();
    let once = document_bytes(&document).expect("encode");
    let twice = document_bytes(&document_from_bytes(&once).expect("decode")).expect("re-encode");
    assert_eq!(once, twice);

    let payload: Value = serde_json::from_slice(&once).expect("json");
    assert_eq!(payload["schema_version"], json!(CURRENT_SCHEMA_VERSION));
    assert_eq!(payload["page_order"], json!(["page-1", "page-2"]));
    let rebuilt = document_from_dict(&payload, true).expect("decode dict");
    assert_eq!(document_to_dict(&rebuilt).unwrap(), payload);
}

#[test]
fn strict_decoding_rejects_bad_input() {
    let document = common::sample_document();
    let data = document_to_dict(&document).unwrap();

    let mut unknown = data.clone();
    unknown
        .as_object_mut()
        .unwrap()
        .insert("unexpected".to_string(), json!(1));
    assert!(document_from_dict(&unknown, true).is_err());

    let mut future = data.clone();
    future.as_object_mut().unwrap().insert(
        "schema_version".to_string(),
        json!(CURRENT_SCHEMA_VERSION + 1),
    );
    assert!(document_from_dict(&future, true).is_err());

    let mut bad_type = data.clone();
    bad_type["pages"]["page-1"]["objects"][0]["type"] = json!("triangle");
    assert!(document_from_dict(&bad_type, true).is_err());

    let mut bad_opacity = data.clone();
    bad_opacity["pages"]["page-1"]["objects"][0]["opacity"] = json!(2.0);
    assert!(document_from_dict(&bad_opacity, true).is_err());

    let mut bad_color = data.clone();
    bad_color["pages"]["page-1"]["objects"][0]["props"]["default_style"]["color"] = json!("red");
    assert!(document_from_dict(&bad_color, true).is_err());

    let mut missing_id = data.clone();
    missing_id["pages"]["page-1"]["objects"][0]["id"] = json!("");
    assert!(document_from_dict(&missing_id, true).is_err());

    assert!(document_from_bytes(b"{not json").is_err());
    assert!(document_from_bytes(b"\xff\xfe").is_err());
    assert!(
        document_from_bytes(br#"{"schema_version":1,"page_order":[],"pages":{},"x":NaN}"#).is_err()
    );

    let mut duplicate = Document::with_blank_page((210.0, 297.0));
    let page_id = duplicate.page_order[0].clone();
    let object = Object::rect("dup", Rect::new(0.0, 0.0, 1.0, 1.0));
    duplicate
        .add_object(&page_id, object.clone(), None)
        .unwrap();
    duplicate.add_object(&page_id, object, None).unwrap_err();
    duplicate
        .pages
        .get_mut(&page_id)
        .unwrap()
        .objects
        .push(Object::rect("dup", Rect::new(0.0, 0.0, 1.0, 1.0)));
    assert!(duplicate.validate(None).is_err());

    let sample = common::sample_document();
    assert!(sample.validate(Some(&HashSet::new())).is_err());
}

#[test]
fn legacy_schema_0_migrates() {
    let legacy = json!({
        "schema_version": 0,
        "pageOrder": ["legacy-page"],
        "pages": [{
            "id": "legacy-page",
            "size_pt": [595.2755905511812, 841.8897637795277],
            "objects": [{
                "id": "legacy-rect",
                "type": "rect",
                "angle": 90,
                "rect": [10, 10, 100, 50],
                "opacity": 1,
                "props": {}
            }]
        }]
    });
    let document = document_from_dict(&legacy, true).unwrap();
    let page = document.page("legacy-page").unwrap();
    assert!((page.size_mm.0 - 210.0).abs() <= 1e-4);
    assert!((page.size_mm.1 - 297.0).abs() <= 1e-4);
    assert_eq!(page.objects[0].object_type(), "rect");
}

// --- golden reference fixture --------------------------------------------------------

#[test]
fn golden_reference_techdoc_opens_and_validates() {
    let Ok(golden) = std::env::var("SKRIVELIO_GOLDEN_TECHDOC") else {
        return;
    };
    let path = Path::new(&golden);
    if !path.exists() {
        return;
    }
    let project = Project::open(path).expect("open reference .techdoc");
    project.validate().expect("validate reference .techdoc");
    assert_eq!(project.document.page_order.len(), 2);
    assert!(!project.assets.is_empty());

    let (dir, copy) = temp_path("roundtrip.skrivelio");
    let mut project = project;
    project.save(Some(&copy), Some(FIXED), false).expect("save");
    let reloaded = Project::load(&copy).expect("reload");
    let once = document_bytes(&reloaded.document).unwrap();
    let twice = document_bytes(&document_from_bytes(&once).expect("re-decode")).unwrap();
    assert_eq!(once, twice);

    // Saving the reloaded project again is byte-stable.
    let second = dir.path().join("roundtrip2.skrivelio");
    let mut reloaded = reloaded;
    reloaded
        .save(Some(&second), Some(FIXED), false)
        .expect("save again");
    assert_eq!(fs::read(&copy).unwrap(), fs::read(&second).unwrap());
}

// --- commands ------------------------------------------------------------------------

#[test]
fn multi_delete_undo_restores_z_order() {
    let mut document = common::sample_document();
    let page = document.page("page-1").unwrap();
    let before: Vec<String> = page
        .objects
        .iter()
        .map(|obj| obj.id().to_string())
        .collect();
    let targets = vec![
        "obj-rect".to_string(),
        "obj-line".to_string(),
        "obj-stroke".to_string(),
    ];

    let command = delete_objects(&document, &targets).unwrap();
    let mut stack = UndoStack::default();
    assert!(stack
        .do_command(command, &mut document, None, Some(0.0))
        .unwrap());
    for object_id in &targets {
        assert!(document.find_object(object_id).is_none());
    }
    assert!(stack.undo(&mut document).unwrap());
    let after: Vec<String> = document
        .page("page-1")
        .unwrap()
        .objects
        .iter()
        .map(|obj| obj.id().to_string())
        .collect();
    assert_eq!(after, before);
    document.validate(Some(&assets())).unwrap();
}

fn assets() -> HashSet<String> {
    HashSet::from([
        common::PDF_ASSET.to_string(),
        common::IMAGE_ASSET.to_string(),
    ])
}

#[test]
fn add_edit_delete_reorder_and_page_commands_undo_redo() {
    let mut document = common::sample_document();
    let mut stack = UndoStack::default();
    let page_id = "page-1".to_string();

    let added = Object::rect("new-rect", Rect::new(5.0, 5.0, 20.0, 20.0));
    let command = add_object(&document, &page_id, added, Some(2)).unwrap();
    stack
        .do_command(command, &mut document, None, Some(0.0))
        .unwrap();
    assert_eq!(document.find_object("new-rect").unwrap().2, 2);

    let updated = Object::rect("new-rect", Rect::new(9.0, 9.0, 30.0, 30.0));
    let command = edit_object(&document, "new-rect", updated).unwrap();
    stack
        .do_command(command, &mut document, None, Some(1.0))
        .unwrap();
    assert_eq!(
        document
            .find_object("new-rect")
            .unwrap()
            .1
            .bounds()
            .as_tuple(),
        (9.0, 9.0, 30.0, 30.0)
    );

    let command = delete_object(&document, "new-rect").unwrap();
    stack
        .do_command(command, &mut document, None, Some(2.0))
        .unwrap();
    assert!(document.find_object("new-rect").is_none());
    stack.undo(&mut document).unwrap();
    assert_eq!(document.find_object("new-rect").unwrap().2, 2);
    stack.redo(&mut document).unwrap();
    assert!(document.find_object("new-rect").is_none());

    let order: Vec<String> = document
        .page(&page_id)
        .unwrap()
        .objects
        .iter()
        .map(|obj| obj.id().to_string())
        .collect();
    let reversed: Vec<String> = order.iter().rev().cloned().collect();
    let command = reorder_page_objects(&document, &page_id, &reversed).unwrap();
    stack
        .do_command(command, &mut document, None, Some(3.0))
        .unwrap();
    assert_eq!(
        document
            .page(&page_id)
            .unwrap()
            .objects
            .iter()
            .map(|obj| obj.id().to_string())
            .collect::<Vec<_>>(),
        reversed
    );
    stack.undo(&mut document).unwrap();
    assert_eq!(
        document
            .page(&page_id)
            .unwrap()
            .objects
            .iter()
            .map(|obj| obj.id().to_string())
            .collect::<Vec<_>>(),
        order
    );

    let new_page = Page::with_id("fresh-page", (210.0, 297.0));
    let command = add_page(&document, new_page, Some(1)).unwrap();
    stack
        .do_command(command, &mut document, None, Some(4.0))
        .unwrap();
    assert_eq!(document.page_order, ["page-1", "fresh-page", "page-2"]);
    let command = move_page(&document, "fresh-page", 2).unwrap();
    stack
        .do_command(command, &mut document, None, Some(5.0))
        .unwrap();
    assert_eq!(document.page_order, ["page-1", "page-2", "fresh-page"]);
    stack.undo(&mut document).unwrap();
    assert_eq!(document.page_order, ["page-1", "fresh-page", "page-2"]);

    let (command, clone) = duplicate_page(&document, "page-1", None).unwrap();
    stack
        .do_command(command, &mut document, None, Some(6.0))
        .unwrap();
    assert!(document.pages.contains_key(&clone.id));
    stack.undo(&mut document).unwrap();
    assert!(!document.pages.contains_key(&clone.id));
}

#[test]
fn coalescing_merges_only_within_window_and_key() {
    let mut document = common::sample_document();
    let mut stack = UndoStack::new(200, 0.6);
    let original = document.find_object("obj-rect").unwrap().1.clone();

    let first = Object::rect("obj-rect", Rect::new(100.0, 500.0, 100.0, 60.0));
    let second = Object::rect("obj-rect", Rect::new(120.0, 520.0, 100.0, 60.0));
    stack
        .do_command(
            edit_object(&document, "obj-rect", first).unwrap(),
            &mut document,
            Some("move:obj-rect"),
            Some(10.0),
        )
        .unwrap();
    stack
        .do_command(
            edit_object(&document, "obj-rect", second).unwrap(),
            &mut document,
            Some("move:obj-rect"),
            Some(10.2),
        )
        .unwrap();
    assert_eq!(stack.len(), 1);

    stack.undo(&mut document).unwrap();
    assert_eq!(
        document
            .find_object("obj-rect")
            .unwrap()
            .1
            .bounds()
            .as_tuple(),
        original.bounds().as_tuple()
    );
    stack.redo(&mut document).unwrap();
    assert_eq!(
        document
            .find_object("obj-rect")
            .unwrap()
            .1
            .bounds()
            .as_tuple(),
        (120.0, 520.0, 100.0, 60.0)
    );

    let third = Object::rect("obj-rect", Rect::new(140.0, 540.0, 100.0, 60.0));
    stack
        .do_command(
            edit_object(&document, "obj-rect", third).unwrap(),
            &mut document,
            Some("move:obj-rect"),
            Some(20.0),
        )
        .unwrap();
    assert_eq!(stack.len(), 2);

    // A different key never coalesces.
    let fourth = Object::rect("obj-rect", Rect::new(1.0, 1.0, 10.0, 10.0));
    stack
        .do_command(
            edit_object(&document, "obj-rect", fourth).unwrap(),
            &mut document,
            Some("other"),
            Some(20.1),
        )
        .unwrap();
    assert_eq!(stack.len(), 3);

    // A genuinely unchanged edit is a no-op and is not pushed.
    let same = document.find_object("obj-rect").unwrap().1.clone();
    assert!(!stack
        .do_command(
            edit_object(&document, "obj-rect", same).unwrap(),
            &mut document,
            None,
            Some(30.0),
        )
        .unwrap());
    assert_eq!(stack.len(), 3);
}

#[test]
fn clipboard_payloads_round_trip() {
    let objects = common::all_objects();
    let decoded = decode_objects(&encode_objects(&objects).unwrap()).unwrap();
    assert_eq!(decoded.len(), objects.len());
    for (left, right) in decoded.iter().zip(&objects) {
        assert_eq!(left.object_type(), right.object_type());
    }

    let content = TextBoxContent::default().with_text("Hallo Welt");
    assert_eq!(
        decode_content(&encode_content(&content).unwrap())
            .unwrap()
            .plain_text(),
        "Hallo Welt"
    );
}

// --- project archive -----------------------------------------------------------------

fn rewrite_zip(
    source: &Path,
    target: &Path,
    replacements: &[(String, Vec<u8>)],
    remove: &[String],
) {
    let input = File::open(source).expect("open source zip");
    let mut archive = ZipArchive::new(input).expect("read source zip");
    let output = File::create(target).expect("create target zip");
    let mut writer = ZipWriter::new(output);
    let count = archive.len();
    for index in 0..count {
        let (name, mut data, compression) = {
            let mut entry = archive.by_index(index).expect("entry");
            let name = entry.name().to_string();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).expect("read entry");
            (name, data, entry.compression())
        };
        if remove.contains(&name) {
            continue;
        }
        if let Some((_, replacement)) = replacements.iter().find(|(key, _)| key == &name) {
            data = replacement.clone();
        }
        let options = SimpleFileOptions::default().compression_method(compression);
        writer.start_file(name, options).expect("start entry");
        writer.write_all(&data).expect("write entry");
    }
    writer.finish().expect("finish zip");
}

#[test]
fn project_save_load_backup_and_autosave() {
    let (dir, path) = temp_path("doc.skrivelio");
    let mut project = common::sample_project();
    project.save(Some(&path), Some(FIXED), false).unwrap();
    let first = fs::read(&path).unwrap();

    let loaded = Project::load(&path).unwrap();
    assert_eq!(
        document_bytes(&loaded.document).unwrap(),
        document_bytes(&project.document).unwrap()
    );
    assert_eq!(loaded.created.as_deref(), Some(FIXED));
    assert_eq!(loaded.assets.len(), 2);

    project
        .document
        .add_object(
            "page-1",
            Object::rect("added", Rect::new(1.0, 1.0, 2.0, 2.0)),
            None,
        )
        .unwrap();
    project
        .save(Some(&path), Some("2026-01-02T03:05:00+00:00"), true)
        .unwrap();
    assert_eq!(
        fs::read(path.with_file_name("doc.skrivelio.bak")).unwrap(),
        first
    );

    let sidecar = project
        .write_autosave(Some("2026-01-02T03:06:00+00:00"))
        .unwrap();
    assert!(sidecar.exists());
    assert_eq!(project.path.as_deref(), Some(path.as_path()));
    let recovered = Project::recover(&path, None).unwrap();
    assert!(recovered.document.find_object("added").is_some());
    fs::remove_file(&sidecar).unwrap();
    assert!(!sidecar.exists());
    assert!(!Project::has_newer_autosave(&path));
    let _ = dir;
}

#[test]
fn project_rejects_corruption_and_imports_legacy_format() {
    let (dir, good) = temp_path("good.skrivelio");
    let project = common::sample_project();
    let mut project = project;
    project.save(Some(&good), Some(FIXED), false).unwrap();

    // Checksum mismatch.
    let asset_name = project
        .assets
        .values()
        .next()
        .map(|asset| format!("assets/{}", asset.filename()))
        .unwrap();
    let tampered = dir.path().join("tampered.skrivelio");
    rewrite_zip(
        &good,
        &tampered,
        &[(asset_name.clone(), b"tampered".to_vec())],
        &[],
    );
    let error = Project::load(&tampered).unwrap_err();
    assert!(error.to_string().contains("checksum mismatch"), "{error}");

    // Missing asset.
    let broken = dir.path().join("broken.skrivelio");
    rewrite_zip(&good, &broken, &[], &[asset_name]);
    let error = Project::load(&broken).unwrap_err();
    assert!(error.to_string().contains("missing"), "{error}");

    // Future document schema.
    let payload: Value = serde_json::from_slice(&zip_read(&good, "document.json")).unwrap();
    let mut payload = payload;
    payload["schema_version"] = json!(99);
    let future = dir.path().join("future.skrivelio");
    rewrite_zip(
        &good,
        &future,
        &[(
            "document.json".to_string(),
            serde_json::to_vec(&payload).unwrap(),
        )],
        &[],
    );
    let error = Project::load(&future).unwrap_err();
    assert!(error.to_string().contains("newer"), "{error}");

    // Manifest page order mismatch.
    let mut manifest: Value = serde_json::from_slice(&zip_read(&good, "manifest.json")).unwrap();
    let order = manifest["page_order"].clone();
    let mut reversed = order.as_array().unwrap().clone();
    reversed.reverse();
    manifest["page_order"] = Value::Array(reversed);
    let mismatch = dir.path().join("mismatch.skrivelio");
    rewrite_zip(
        &good,
        &mismatch,
        &[(
            "manifest.json".to_string(),
            serde_json::to_vec(&manifest).unwrap(),
        )],
        &[],
    );
    let error = Project::load(&mismatch).unwrap_err();
    assert!(error.to_string().contains("disagree"), "{error}");

    // Legacy `.techdoc` format name is accepted.
    manifest["page_order"] = order;
    manifest["format"] = json!("techdoc");
    let legacy = dir.path().join("legacy.techdoc");
    rewrite_zip(
        &good,
        &legacy,
        &[(
            "manifest.json".to_string(),
            serde_json::to_vec(&manifest).unwrap(),
        )],
        &[],
    );
    let imported = Project::open(&legacy).expect("import legacy techdoc");
    assert_eq!(
        document_bytes(&imported.document).unwrap(),
        document_bytes(&project.document).unwrap()
    );

    // Foreign archive rejected.
    let foreign = dir.path().join("foreign.zip");
    let mut writer = ZipWriter::new(File::create(&foreign).unwrap());
    let options = SimpleFileOptions::default();
    writer.start_file("manifest.json", options).unwrap();
    writer.write_all(br#"{"format":"other"}"#).unwrap();
    writer.start_file("document.json", options).unwrap();
    writer.write_all(b"{}").unwrap();
    writer.finish().unwrap();
    assert!(Project::load(&foreign).is_err());
}

fn zip_read(path: &Path, name: &str) -> Vec<u8> {
    let mut archive = ZipArchive::new(File::open(path).unwrap()).unwrap();
    let mut entry = archive.by_name(name).unwrap();
    let mut data = Vec::new();
    entry.read_to_end(&mut data).unwrap();
    data
}

#[test]
fn project_missing_asset_reference_fails_validation() {
    let mut project = common::sample_project();
    if let Some((_, obj, _)) = project.document.find_object("obj-image") {
        let mut replacement = obj.clone();
        if let Object::Image(image) = &mut replacement {
            image.asset = "f".repeat(64);
        }
        project
            .document
            .replace_object("obj-image", replacement)
            .unwrap();
    }
    let error: ProjectError = project
        .save(
            Some(&PathBuf::from("/tmp/opencode/should-not-exist.skrivelio")),
            Some(FIXED),
            false,
        )
        .unwrap_err();
    assert!(error.to_string().contains("missing asset"), "{error}");
}

// --- selection / transform at the API level -----------------------------------------

#[test]
fn rotated_hit_testing_and_anchor_preserving_resize() {
    use skrivelio_core::selection::object_hit;
    use skrivelio_core::transform::resize_rotated_box;

    // Hit-testing happens in page points, so it is invariant across view zooms.
    let object = Object::rect("z", Rect::new(10.0, 10.0, 100.0, 40.0));
    for zoom in [0.25, 1.0, 2.0, 4.0] {
        let transform =
            skrivelio_core::geometry::PageTransform::new(zoom, 1.0, Point::new(13.0, 7.0));
        let page_point = Point::new(50.0, 30.0);
        let round_tripped = transform.px_to_page(transform.page_to_px(page_point));
        assert!(object_hit(&object, round_tripped, 0.0));
        let outside = Point::new(500.0, 500.0);
        let round_tripped = transform.px_to_page(transform.page_to_px(outside));
        assert!(!object_hit(&object, round_tripped, 0.0));
    }

    let mut rect = skrivelio_core::model::ShapeObject::new("r", Rect::new(0.0, 0.0, 100.0, 20.0));
    rect.geometry.rotation = 90.0;
    let rect = Object::Rect(rect);
    assert!(object_hit(&rect, Point::new(50.0, 45.0), 0.0));
    assert!(!object_hit(&rect, Point::new(5.0, 45.0), 0.0));

    let mut boxed =
        skrivelio_core::model::ShapeObject::new("b", Rect::new(10.0, 20.0, 100.0, 50.0));
    boxed.geometry.rotation = 30.0;
    let original = Rect::new(10.0, 20.0, 100.0, 50.0);
    let resized =
        resize_rotated_box(&Object::Rect(boxed), "se", 10.0, 5.0, false, false).expect("resize");
    let geometry = resized.box_geometry().unwrap();
    assert!(geometry.rect.w > original.w);
    assert!(geometry.rect.h > original.h);
    let old_center = original.center();
    let new_center = geometry.rect.center();
    assert_ne!(old_center, new_center);
}
