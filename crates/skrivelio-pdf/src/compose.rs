//! Non-rasterizing PDF composition: append a vector overlay as a Form XObject.
//!
//! The source page content, `/MediaBox`, `/CropBox`, `/Rotate` and `/Annots` are preserved. The
//! overlay is imported into the target document with fresh object ids and mapped into the source's
//! unrotated coordinate system with the inverse display-rotation matrix.

use crate::error::PdfError;
use crate::info::{inspect_document, Box4, PdfInfo, PdfPageInfo};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use skrivelio_core::page_extension::{extended_crop_box, union_box};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Result of composing one overlay page.
#[derive(Clone, Debug)]
pub struct ComposeReport {
    /// Composed PDF bytes.
    pub bytes: Vec<u8>,
    /// Zero-based source page index.
    pub page_index: usize,
    /// Source `/Rotate`.
    pub rotation: i64,
    /// Source visual size in points.
    pub source_visible_size_pt: (f64, f64),
    /// Requested export visual size in points.
    pub target_size_pt: (f64, f64),
    /// Final `/MediaBox`.
    pub media_box: Box4,
    /// Final effective crop box.
    pub crop_box: Box4,
    /// Extra width added by page extension.
    pub extra_width_pt: f64,
    /// Extra height added by page extension.
    pub extra_height_pt: f64,
    /// Overlay placement matrix `[a, b, c, d, e, f]`.
    pub transform: [f64; 6],
    /// Registered Form XObject resource name.
    pub overlay_name: String,
    /// Metadata of the composed output.
    pub info: PdfInfo,
}

impl ComposeReport {
    /// Composed page metadata.
    pub fn page(&self) -> Result<&PdfPageInfo, PdfError> {
        self.info.page(self.page_index)
    }
}

/// Compute the matrix that maps visual overlay PDF coordinates into the unrotated source page.
pub fn overlay_transform(rotation: i64, crop: Box4) -> Result<[f64; 6], PdfError> {
    let (cx, cy, cw, ch) = (crop.x0, crop.y0, crop.width(), crop.height());
    let matrix = match rotation.rem_euclid(360) {
        0 => [1.0, 0.0, 0.0, 1.0, cx, cy],
        90 => [0.0, 1.0, -1.0, 0.0, cx + cw, cy],
        180 => [-1.0, 0.0, 0.0, -1.0, cx + cw, cy + ch],
        270 => [0.0, -1.0, 1.0, 0.0, cx, cy + ch],
        other => return Err(PdfError::UnsupportedRotation(other)),
    };
    Ok(matrix)
}

/// Compose an overlay PDF onto page 0 of a source PDF, returning the new bytes and a report.
pub fn compose_pdf_bytes(
    source_bytes: &[u8],
    overlay_bytes: &[u8],
    target_size_pt: (f64, f64),
) -> Result<ComposeReport, PdfError> {
    let mut source = Document::load_mem(source_bytes)?;
    let overlay = Document::load_mem(overlay_bytes)?;
    let source_info = inspect_document(&source)?;
    let source_page = source_info.page(0)?.clone();
    let (visible_w, visible_h) = source_page.visible_size_pt();
    if target_size_pt.0 < visible_w - 0.01 || target_size_pt.1 < visible_h - 0.01 {
        return Err(PdfError::PageTooSmall {
            requested: target_size_pt,
            source_size: (visible_w, visible_h),
        });
    }
    let extra_w = (target_size_pt.0 - visible_w).max(0.0);
    let extra_h = (target_size_pt.1 - visible_h).max(0.0);
    let extended = extra_w > 0.01 || extra_h > 0.01;
    let (new_crop, new_media) = if extended {
        let crop = extended_crop_box(
            source_page.crop_box.as_tuple(),
            source_page.rotation,
            extra_w,
            extra_h,
        )?;
        let media = union_box(source_page.media_box.as_tuple(), crop);
        (Box4::from_tuple(crop), Box4::from_tuple(media))
    } else {
        (source_page.crop_box, source_page.media_box)
    };

    let source_pages = source.get_pages();
    let page_id = *source_pages
        .get(&1)
        .ok_or_else(|| PdfError::Invalid("source PDF has no page 1".to_string()))?;

    if extended {
        write_box(&mut source, page_id, b"CropBox", new_crop)?;
        write_box(&mut source, page_id, b"MediaBox", new_media)?;
    }

    let overlay_info = inspect_document(&overlay)?;
    let overlay_page = overlay_info.page(0)?;
    let (overlay_w, overlay_h) = overlay_page.visible_size_pt();
    if (overlay_w - target_size_pt.0).abs() > 0.01 || (overlay_h - target_size_pt.1).abs() > 0.01 {
        return Err(PdfError::Invalid(format!(
            "overlay size {overlay_w}x{overlay_h} does not match target {target_size_pt:?}"
        )));
    }

    let overlay_page_id = *overlay
        .get_pages()
        .get(&1)
        .ok_or_else(|| PdfError::Invalid("overlay PDF has no page 1".to_string()))?;
    let overlay_content = overlay.get_page_content(overlay_page_id);
    let mapping = import_overlay_objects(&mut source, &overlay)?;
    let imported_overlay_page_id = *mapping
        .get(&overlay_page_id)
        .ok_or_else(|| PdfError::Invalid("overlay page was not imported".to_string()))?;

    // Pull the imported page resources out so the Form XObject carries them along. The overlay
    // page object itself is not linked into the source page tree.
    let overlay_resources = {
        let page = source.get_dictionary(imported_overlay_page_id)?;
        page.get(b"Resources")
            .cloned()
            .unwrap_or_else(|_| Object::Dictionary(Dictionary::new()))
    };

    let mut form_dict = Dictionary::new();
    form_dict.set("Type", Object::Name(b"XObject".to_vec()));
    form_dict.set("Subtype", Object::Name(b"Form".to_vec()));
    form_dict.set("FormType", Object::Integer(1));
    form_dict.set(
        "BBox",
        Object::Array(vec![
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(overlay_w),
            Object::Real(overlay_h),
        ]),
    );
    form_dict.set("Resources", overlay_resources);
    let form_id = source.add_object(Stream::new(form_dict, overlay_content));

    let (overlay_name, resources) = add_overlay_resource(&mut source, page_id, form_id)?;
    let _ = resources;
    let transform = overlay_transform(source_page.rotation, new_crop)?;
    append_overlay_content(&mut source, page_id, form_id, &overlay_name, transform)?;

    let mut bytes = Vec::new();
    source.save_to(&mut bytes)?;
    let info = crate::info::inspect_pdf_bytes(&bytes)?;
    Ok(ComposeReport {
        bytes,
        page_index: 0,
        rotation: source_page.rotation,
        source_visible_size_pt: (visible_w, visible_h),
        target_size_pt,
        media_box: new_media,
        crop_box: new_crop,
        extra_width_pt: extra_w,
        extra_height_pt: extra_h,
        transform,
        overlay_name,
        info,
    })
}

/// Compose an overlay PDF file onto a source PDF and write the result.
pub fn compose_pdf_file(
    source: &Path,
    overlay_bytes: &[u8],
    output: &Path,
    target_size_pt: (f64, f64),
) -> Result<ComposeReport, PdfError> {
    let source_bytes = std::fs::read(source)?;
    let report = compose_pdf_bytes(&source_bytes, overlay_bytes, target_size_pt)?;
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = output.with_extension("pdf.tmp");
    std::fs::write(&temp, &report.bytes)?;
    std::fs::rename(&temp, output)?;
    Ok(report)
}

fn write_box(
    document: &mut Document,
    page_id: ObjectId,
    key: &[u8],
    value: Box4,
) -> Result<(), PdfError> {
    let page = document
        .get_object_mut(page_id)
        .and_then(Object::as_dict_mut)?;
    page.set(
        key,
        Object::Array(vec![
            Object::Real(value.x0),
            Object::Real(value.y0),
            Object::Real(value.x1),
            Object::Real(value.y1),
        ]),
    );
    Ok(())
}

pub(crate) fn import_overlay_objects(
    target: &mut Document,
    overlay: &Document,
) -> Result<BTreeMap<ObjectId, ObjectId>, PdfError> {
    let mut mapping = BTreeMap::new();
    let mut next = target.max_id.saturating_add(1);
    for id in overlay.objects.keys() {
        mapping.insert(*id, (next, 0));
        next = next.saturating_add(1);
    }
    for (old_id, object) in &overlay.objects {
        let mut clone = object.clone();
        remap_references(&mut clone, &mapping)?;
        let new_id = mapping[old_id];
        target.objects.insert(new_id, clone);
        target.max_id = target.max_id.max(new_id.0);
    }
    Ok(mapping)
}

/// Import only the objects reachable from `roots`, skipping `/Parent` references so sibling
/// pages and the surrounding `/Pages` tree are never pulled in.
pub(crate) fn import_reachable_objects(
    target: &mut Document,
    source: &Document,
    roots: &[ObjectId],
) -> Result<BTreeMap<ObjectId, ObjectId>, PdfError> {
    let mut reachable = BTreeSet::new();
    let mut stack: Vec<ObjectId> = roots.to_vec();
    while let Some(id) = stack.pop() {
        if !reachable.insert(id) {
            continue;
        }
        let Some(object) = source.objects.get(&id) else {
            continue;
        };
        collect_references(object, &mut stack);
    }

    let mut mapping = BTreeMap::new();
    let mut next = target.max_id.saturating_add(1);
    for id in &reachable {
        mapping.insert(*id, (next, 0));
        next = next.saturating_add(1);
    }
    for id in &reachable {
        let mut clone = source.objects[id].clone();
        if let Object::Dictionary(dictionary) = &mut clone {
            dictionary.remove(b"Parent");
        }
        remap_references(&mut clone, &mapping)?;
        let new_id = mapping[id];
        target.objects.insert(new_id, clone);
        target.max_id = target.max_id.max(new_id.0);
    }
    Ok(mapping)
}

/// Collect every object reference inside `object`, skipping `/Parent` links.
pub(crate) fn collect_references(object: &Object, out: &mut Vec<ObjectId>) {
    match object {
        Object::Reference(id) => out.push(*id),
        Object::Array(values) => {
            for value in values {
                collect_references(value, out);
            }
        }
        Object::Dictionary(dictionary) => {
            for (key, value) in dictionary.iter() {
                if key.as_slice() == b"Parent" {
                    continue;
                }
                collect_references(value, out);
            }
        }
        Object::Stream(stream) => {
            for (key, value) in stream.dict.iter() {
                if key.as_slice() == b"Parent" {
                    continue;
                }
                collect_references(value, out);
            }
        }
        Object::Null
        | Object::Boolean(_)
        | Object::Integer(_)
        | Object::Real(_)
        | Object::Name(_)
        | Object::String(_, _) => {}
    }
}

pub(crate) fn remap_references(
    object: &mut Object,
    mapping: &BTreeMap<ObjectId, ObjectId>,
) -> Result<(), PdfError> {
    match object {
        Object::Reference(id) => {
            let new_id = mapping.get(id).ok_or_else(|| {
                PdfError::Invalid(format!("overlay references missing object {id:?}"))
            })?;
            *id = *new_id;
        }
        Object::Array(values) => {
            for value in values {
                remap_references(value, mapping)?;
            }
        }
        Object::Dictionary(dictionary) => {
            for (_key, value) in dictionary.iter_mut() {
                remap_references(value, mapping)?;
            }
        }
        Object::Stream(stream) => {
            for (_key, value) in stream.dict.iter_mut() {
                remap_references(value, mapping)?;
            }
        }
        Object::Null
        | Object::Boolean(_)
        | Object::Integer(_)
        | Object::Real(_)
        | Object::Name(_)
        | Object::String(_, _) => {}
    }
    Ok(())
}

fn add_overlay_resource(
    document: &mut Document,
    page_id: ObjectId,
    form_id: ObjectId,
) -> Result<(String, Dictionary), PdfError> {
    let mut resources = {
        let page = document.get_dictionary(page_id)?;
        match page.get(b"Resources").ok() {
            Some(Object::Dictionary(dictionary)) => dictionary.clone(),
            Some(Object::Reference(id)) => document
                .get_object(*id)
                .and_then(Object::as_dict)
                .cloned()
                .unwrap_or_default(),
            _ => document
                .get_page_resources(page_id)
                .ok()
                .and_then(|(dictionary, _ids)| dictionary.cloned())
                .unwrap_or_default(),
        }
    };
    let mut xobjects = match resources.get(b"XObject").ok() {
        Some(Object::Dictionary(dictionary)) => dictionary.clone(),
        Some(Object::Reference(id)) => document
            .get_object(*id)
            .and_then(Object::as_dict)
            .cloned()
            .unwrap_or_default(),
        _ => Dictionary::new(),
    };
    let mut index = 0u32;
    let name = loop {
        let candidate = format!("SkrivelioOverlay{index}");
        if xobjects.get(candidate.as_bytes()).is_err() {
            break candidate;
        }
        index += 1;
    };
    xobjects.set(name.as_bytes(), Object::Reference(form_id));
    resources.set("XObject", Object::Dictionary(xobjects));
    let page = document
        .get_object_mut(page_id)
        .and_then(Object::as_dict_mut)?;
    page.set("Resources", Object::Dictionary(resources.clone()));
    Ok((name, resources))
}

fn append_overlay_content(
    document: &mut Document,
    page_id: ObjectId,
    _form_id: ObjectId,
    overlay_name: &str,
    transform: [f64; 6],
) -> Result<(), PdfError> {
    let existing = document.get_page_contents(page_id);
    let mut contents: Vec<Object> = Vec::new();
    if !existing.is_empty() {
        let open = document.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec()));
        contents.push(Object::Reference(open));
        for id in existing {
            contents.push(Object::Reference(id));
        }
        let close = document.add_object(Stream::new(Dictionary::new(), b"\nQ\n".to_vec()));
        contents.push(Object::Reference(close));
    }
    let [a, b, c, d, e, f] = transform;
    let command = format!("q\n{a} {b} {c} {d} {e} {f} cm\n/{overlay_name} Do\nQ\n");
    let overlay = document.add_object(Stream::new(Dictionary::new(), command.into_bytes()));
    contents.push(Object::Reference(overlay));
    let page = document
        .get_object_mut(page_id)
        .and_then(Object::as_dict_mut)?;
    page.set("Contents", Object::Array(contents));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{info::inspect_pdf, overlay::Overlay};
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name)
    }

    #[test]
    fn composes_without_changing_media_or_rotate() {
        let source_path = fixture("size_a4_portrait_90.pdf");
        let source_info = inspect_pdf(&source_path).unwrap();
        let source_page = source_info.page(0).unwrap();
        let (visible_w, visible_h) = source_page.visible_size_pt();
        let overlay = Overlay::new(visible_w, visible_h).unwrap();
        let overlay_bytes = overlay.finish().unwrap();
        let source_bytes = std::fs::read(&source_path).unwrap();
        let report =
            compose_pdf_bytes(&source_bytes, &overlay_bytes, (visible_w, visible_h)).unwrap();
        let page = report.page().unwrap();
        assert_eq!(page.rotation, 90);
        assert!((page.media_box.x0 - source_page.media_box.x0).abs() < 0.01);
        assert!((page.media_box.width() - source_page.media_box.width()).abs() < 0.01);
        assert!(page.image_xobjects.is_empty());
        assert!(page.content_bytes > source_page.content_bytes);
    }

    #[test]
    fn preserves_annotation_rects() {
        let source_path = fixture("annotated_synthetic.pdf");
        let before = inspect_pdf(&source_path).unwrap();
        let source_page = before.page(0).unwrap();
        let overlay = Overlay::new(595.2756, 841.8898).unwrap();
        let overlay_bytes = overlay.finish().unwrap();
        let source_bytes = std::fs::read(&source_path).unwrap();
        let report =
            compose_pdf_bytes(&source_bytes, &overlay_bytes, source_page.visible_size_pt())
                .unwrap();
        let after = report.page().unwrap();
        assert_eq!(after.annotation_count, source_page.annotation_count);
        assert_eq!(after.annotation_rects, source_page.annotation_rects);
    }

    #[test]
    fn extension_matches_page_extension_geometry() {
        let source_path = fixture("size_a4_portrait_0.pdf");
        let before = inspect_pdf(&source_path).unwrap();
        let source_page = before.page(0).unwrap();
        let extra_w = skrivelio_core::units::mm_to_pt(50.0);
        let extra_h = skrivelio_core::units::mm_to_pt(40.0);
        let target = (595.2756 + extra_w, 841.8898 + extra_h);
        let overlay = Overlay::new(target.0, target.1).unwrap();
        let overlay_bytes = overlay.finish().unwrap();
        let source_bytes = std::fs::read(&source_path).unwrap();
        let report = compose_pdf_bytes(&source_bytes, &overlay_bytes, target).unwrap();
        let expected_crop =
            extended_crop_box(source_page.crop_box.as_tuple(), 0, extra_w, extra_h).unwrap();
        let expected_media = union_box(source_page.media_box.as_tuple(), expected_crop);
        assert!((report.crop_box.as_tuple().0 - expected_crop.0).abs() < 1e-6);
        assert!((report.crop_box.as_tuple().1 - expected_crop.1).abs() < 1e-6);
        assert!((report.media_box.as_tuple().1 - expected_media.1).abs() < 1e-6);
        let page = report.page().unwrap();
        assert!((page.crop_box.width() - (595.2756 + extra_w)).abs() < 0.01);
        assert!((page.crop_box.height() - (841.8898 + extra_h)).abs() < 0.01);
    }
}
