//! Image import and crop commands shared by the file, clipboard and drop paths.

use image::GenericImageView;
use skrivelio_core::commands::{self, Command};
use skrivelio_core::geometry::Point;
use skrivelio_core::ids::new_id;
use skrivelio_core::images::centered_image_rect;
use skrivelio_core::model::{Document, ImageObject, Object};
use skrivelio_core::Project;
use std::fmt;
use std::path::Path;

/// Supported imported image extensions (normalized to lowercase, `jpeg` → `jpg`).
pub const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "webp", "bmp", "gif"];

/// Error raised by image import/crop helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageImportError(pub String);

impl fmt::Display for ImageImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImageImportError {}

/// Normalise a path/extension into a supported image extension.
pub fn normalize_extension(extension: &str) -> Result<String, ImageImportError> {
    let extension = extension.trim_start_matches('.').to_ascii_lowercase();
    let extension = if extension == "jpeg" {
        "jpg".to_string()
    } else {
        extension
    };
    if IMAGE_EXTENSIONS.contains(&extension.as_str()) {
        Ok(extension)
    } else {
        Err(ImageImportError(format!(
            "unsupported image extension {extension:?}"
        )))
    }
}

/// Image extension for a file path, or an error for unsupported files.
pub fn extension_for_path(path: &Path) -> Result<String, ImageImportError> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    normalize_extension(extension)
}

/// Decode image dimensions without modifying the asset store.
pub fn image_dimensions(bytes: &[u8]) -> Result<(i64, i64), ImageImportError> {
    if bytes.is_empty() {
        return Err(ImageImportError("the image is empty".to_string()));
    }
    let image = image::load_from_memory(bytes)
        .map_err(|error| ImageImportError(format!("the image could not be decoded: {error}")))?;
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err(ImageImportError("the image has no pixels".to_string()));
    }
    Ok((i64::from(width), i64::from(height)))
}

/// Import image bytes as a new [`ImageObject`], preserving the original bytes.
pub fn import_image_bytes(
    project: &mut Project,
    page_id: &str,
    page_size_pt: (f64, f64),
    bytes: &[u8],
    extension: &str,
    placement_hint: Point,
) -> Result<(Command, String), ImageImportError> {
    let extension = normalize_extension(extension)?;
    let source_size_px = image_dimensions(bytes)?;
    let asset = project
        .add_asset(bytes, &extension, "image")
        .map_err(|error| ImageImportError(error.to_string()))?;
    let rect = centered_image_rect(
        source_size_px,
        page_size_pt,
        placement_hint,
        (page_size_pt.0 * 0.8).min(320.0),
        (page_size_pt.1 * 0.8).min(320.0),
        12.0,
    );
    let object = ImageObject::new(new_id(), rect, asset, source_size_px, [0.0, 0.0, 1.0, 1.0]);
    let object_id = object.id.clone();
    let command = commands::add_object(&project.document, page_id, Object::Image(object), None)
        .map_err(|error| ImageImportError(error.to_string()))?;
    Ok((command, object_id))
}

/// Build one `edit_object` command applying validated crop fractions.
pub fn crop_command(
    document: &Document,
    object_id: &str,
    crop: [f64; 4],
) -> Result<Command, ImageImportError> {
    let (_, object, _) = document
        .find_object(object_id)
        .ok_or_else(|| ImageImportError(format!("unknown object {object_id}")))?;
    let Object::Image(image) = object else {
        return Err(ImageImportError(
            "selected object is not an image".to_string(),
        ));
    };
    let mut updated = image.clone();
    updated.crop = crop;
    updated
        .validate()
        .map_err(|error| ImageImportError(error.to_string()))?;
    commands::edit_object(document, object_id, Object::Image(updated))
        .map_err(|error| ImageImportError(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};
    use skrivelio_core::commands::UndoStack;
    use skrivelio_core::geometry::Rect;
    use std::io::Cursor;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = RgbaImage::from_pixel(width, height, Rgba([220, 30, 40, 255]));
        let mut cursor = Cursor::new(Vec::new());
        image.write_to(&mut cursor, ImageFormat::Png).unwrap();
        cursor.into_inner()
    }

    #[test]
    fn valid_png_imports_deduplicates_and_undoes() {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        let page_size = project.document.pages[&page_id].size_pt();
        let bytes = png(40, 30);
        let (command, object_id) = import_image_bytes(
            &mut project,
            &page_id,
            page_size,
            &bytes,
            "png",
            Point::new(200.0, 220.0),
        )
        .unwrap();
        assert_eq!(project.assets.len(), 1);
        let (_, again) = import_image_bytes(
            &mut project,
            &page_id,
            page_size,
            &bytes,
            "png",
            Point::new(100.0, 100.0),
        )
        .unwrap();
        assert_ne!(object_id, again);
        assert_eq!(
            project.assets.len(),
            1,
            "asset bytes deduplicate by SHA-256"
        );

        let mut undo = UndoStack::default();
        assert!(undo
            .do_command(command, &mut project.document, None, None)
            .unwrap());
        project.validate().unwrap();
        assert!(project.document.find_object(&object_id).is_some());
        assert!(undo.undo(&mut project.document).unwrap());
        assert!(project.document.find_object(&object_id).is_none());
        project.validate().unwrap();
    }

    #[test]
    fn cursor_placement_hint_clamps_the_screenshot_inside_the_page() {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        let page_size = project.document.pages[&page_id].size_pt();
        let (command, object_id) = import_image_bytes(
            &mut project,
            &page_id,
            page_size,
            &png(80, 40),
            "png",
            Point::new(page_size.0 - 2.0, 2.0),
        )
        .unwrap();
        let mut undo = UndoStack::default();
        assert!(undo
            .do_command(command, &mut project.document, None, None)
            .unwrap());
        let (_, object, _) = project.document.find_object(&object_id).unwrap();
        let bounds = object.bounds();
        assert!(bounds.x >= 12.0 - 1e-6, "x={} bounds={bounds:?}", bounds.x);
        assert!(bounds.y >= 12.0 - 1e-6, "y={} bounds={bounds:?}", bounds.y);
        assert!(
            bounds.right() <= page_size.0 - 12.0 + 1e-3,
            "right={} page={} bounds={bounds:?}",
            bounds.right(),
            page_size.0
        );
        assert!(
            bounds.bottom() <= page_size.1 - 12.0 + 1e-3,
            "bottom={} page={} bounds={bounds:?}",
            bounds.bottom(),
            page_size.1
        );
        assert!((bounds.w / bounds.h - 80.0 / 40.0).abs() < 1e-3);
    }

    #[test]
    fn invalid_bytes_and_extension_are_rejected() {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        assert!(import_image_bytes(
            &mut project,
            &page_id,
            (595.0, 842.0),
            b"not an image",
            "png",
            Point::new(10.0, 10.0),
        )
        .is_err());
        assert_eq!(project.assets.len(), 0);
        assert!(normalize_extension("exe").is_err());
    }

    #[test]
    fn crop_command_updates_and_validates_fractions() {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        let asset = project.add_asset(&png(20, 10), "png", "image").unwrap();
        let image = ImageObject::new(
            "img",
            Rect::new(10.0, 10.0, 100.0, 50.0),
            asset,
            (20, 10),
            [0.0, 0.0, 1.0, 1.0],
        );
        project
            .document
            .add_object(&page_id, Object::Image(image), None)
            .unwrap();
        let command = crop_command(&project.document, "img", [0.1, 0.2, 0.9, 0.8]).unwrap();
        let mut undo = UndoStack::default();
        undo.do_command(command, &mut project.document, None, None)
            .unwrap();
        let (_, object, _) = project.document.find_object("img").unwrap();
        match object {
            Object::Image(image) => assert_eq!(image.crop, [0.1, 0.2, 0.9, 0.8]),
            _ => panic!("expected image"),
        }
        assert!(undo.undo(&mut project.document).unwrap());
    }
}
