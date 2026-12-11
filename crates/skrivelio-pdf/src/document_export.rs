//! Multi-page vector document export and non-rasterizing PDF-backed composition.

use crate::compose::{
    collect_references, compose_pdf_bytes, import_overlay_objects, import_reachable_objects,
    remap_references,
};
use crate::error::PdfError;
use crate::export_objects::{export_page_overlay, export_page_overlay_sized};
use lopdf::{Dictionary, Document, Object, ObjectId};
use skrivelio_core::Project;
use skrivelio_math::MathClient;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Export selected pages from a project into one merged PDF byte buffer.
///
/// `on_progress(done, total)` is invoked after each page. `cancel_flag` is checked before every
/// page and after its overlay has been generated, returning [`PdfError::Cancelled`] cleanly.
pub fn export_document_pdf<F>(
    project: &Project,
    page_indices: &[usize],
    math: &mut MathClient,
    mut on_progress: F,
    cancel_flag: &AtomicBool,
) -> Result<Vec<u8>, PdfError>
where
    F: FnMut(usize, usize),
{
    if page_indices.is_empty() {
        return Err(PdfError::Invalid(
            "cannot export an empty page range".to_string(),
        ));
    }
    let total = page_indices.len();
    let mut page_pdfs = Vec::with_capacity(total);
    for (done, index) in page_indices.iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            return Err(PdfError::Cancelled);
        }
        let page = project
            .document
            .page_order
            .get(*index)
            .and_then(|page_id| project.document.pages.get(page_id))
            .ok_or(PdfError::PageOutOfRange {
                page: *index,
                count: project.document.page_order.len(),
            })?;
        let page_size = page.size_pt();
        let (overlay, target_size, source_pdf) = if page.background.kind == "pdf" {
            let asset_id = page
                .background
                .asset
                .as_ref()
                .ok_or_else(|| PdfError::Invalid("PDF page has no asset".to_string()))?;
            let asset = project
                .assets
                .get(asset_id)
                .ok_or_else(|| PdfError::Invalid(format!("missing PDF asset {asset_id}")))?;
            let source_index = page.background.source_page.max(0) as usize;
            let source_bytes = extract_pdf_page(&asset.data, source_index)?;
            let source_info = crate::info::inspect_pdf_bytes(&source_bytes)?;
            let source_page = source_info.page(0)?;
            let visible = source_page.visible_size_pt();
            let not_extended =
                (page_size.0 - visible.0).abs() <= 0.05 && (page_size.1 - visible.1).abs() <= 0.05;
            let target = if not_extended { visible } else { page_size };
            let overlay = export_page_overlay_sized(page, &project.assets, math, target)?;
            (overlay, target, Some(source_bytes))
        } else {
            (
                export_page_overlay(page, &project.assets, math)?,
                page_size,
                None,
            )
        };
        if cancel_flag.load(Ordering::Relaxed) {
            return Err(PdfError::Cancelled);
        }
        let page_pdf = if let Some(source_bytes) = source_pdf {
            compose_pdf_bytes(&source_bytes, &overlay, target_size)?.bytes
        } else {
            overlay
        };
        page_pdfs.push(page_pdf);
        on_progress(done + 1, total);
    }
    merge_pdf_pages(&page_pdfs)
}

/// Merge single-page PDFs into one document, importing objects with fresh ids.
pub fn merge_pdf_pages(pages: &[Vec<u8>]) -> Result<Vec<u8>, PdfError> {
    let Some(first) = pages.first() else {
        return Err(PdfError::Invalid("no PDF pages to merge".to_string()));
    };
    if pages.len() == 1 {
        return Ok(first.clone());
    }
    let mut out = Document::load_mem(first)?;
    let mut leaf_pages: Vec<ObjectId> = out.get_pages().into_values().collect();
    for bytes in &pages[1..] {
        let donor = Document::load_mem(bytes)?;
        let mapping = import_overlay_objects(&mut out, &donor)?;
        for donor_page_id in donor.get_pages().into_values() {
            let new_page_id = *mapping
                .get(&donor_page_id)
                .ok_or_else(|| PdfError::Invalid("donor page was not imported".to_string()))?;
            leaf_pages.push(new_page_id);
        }
    }

    // Replace any inherited/nested page tree with one flat, consistent root.
    let pages_id = out.new_object_id();
    let mut kids = Vec::with_capacity(leaf_pages.len());
    for page_id in &leaf_pages {
        out.get_object_mut(*page_id)?
            .as_dict_mut()?
            .set("Parent", Object::Reference(pages_id));
        kids.push(Object::Reference(*page_id));
    }
    let mut flat = Dictionary::new();
    flat.set("Type", Object::Name(b"Pages".to_vec()));
    flat.set("Kids", Object::Array(kids));
    flat.set("Count", Object::Integer(leaf_pages.len() as i64));
    out.objects.insert(pages_id, Object::Dictionary(flat));
    let root_id = out.trailer.get(b"Root")?.as_reference()?;
    out.get_object_mut(root_id)?
        .as_dict_mut()?
        .set("Pages", Object::Reference(pages_id));

    let mut bytes = Vec::new();
    out.save_to(&mut bytes)?;
    Ok(bytes)
}

/// Extract one source PDF page into a single-page PDF byte buffer.
///
/// Everything inherited through the source page's `/Parent` chain (`/MediaBox`, `/CropBox`,
/// `/Rotate`, `/Resources`) is copied onto the extracted page dictionary before it is attached to
/// a fresh single-page `/Pages` node, so pages whose geometry lives on the shared page tree still
/// render correctly after extraction.
pub fn extract_pdf_page(source_bytes: &[u8], index: usize) -> Result<Vec<u8>, PdfError> {
    let source = Document::load_mem(source_bytes)?;
    let pages = source.get_pages();
    if pages.len() == 1 && index == 0 {
        return Ok(source_bytes.to_vec());
    }
    let page_id = *pages
        .get(&((index + 1) as u32))
        .ok_or(PdfError::PageOutOfRange {
            page: index,
            count: pages.len(),
        })?;
    let source_page = source.get_dictionary(page_id)?.clone();
    let mut inherited = Vec::new();
    let mut roots = vec![page_id];
    for key in [
        b"MediaBox".as_slice(),
        b"CropBox".as_slice(),
        b"Rotate".as_slice(),
        b"Resources".as_slice(),
    ] {
        if let Some(value) = inherited_page_attribute(&source, &source_page, key)? {
            collect_references(&value, &mut roots);
            inherited.push((key.to_vec(), value));
        }
    }

    let mut out = Document::with_version("1.5");
    let mapping = import_reachable_objects(&mut out, &source, &roots)?;
    let new_page_id = *mapping
        .get(&page_id)
        .ok_or_else(|| PdfError::Invalid("source page was not imported".to_string()))?;
    for (_key, value) in &mut inherited {
        remap_references(value, &mapping)?;
    }

    let pages_id = out.new_object_id();
    let page = out.get_object_mut(new_page_id)?.as_dict_mut()?;
    for (key, value) in inherited {
        if page.get(&key).is_err() {
            page.set(key, value);
        }
    }
    page.set("Parent", Object::Reference(pages_id));
    let mut pages = Dictionary::new();
    pages.set("Type", Object::Name(b"Pages".to_vec()));
    pages.set("Count", Object::Integer(1));
    pages.set("Kids", vec![Object::Reference(new_page_id)]);
    out.objects.insert(pages_id, Object::Dictionary(pages));
    let catalog_id = out.new_object_id();
    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    out.objects.insert(catalog_id, Object::Dictionary(catalog));
    out.trailer.set("Root", Object::Reference(catalog_id));
    let mut bytes = Vec::new();
    out.save_to(&mut bytes)?;
    Ok(bytes)
}

/// Look up a page attribute inherited from the `/Parent` chain when it is not set on the page.
fn inherited_page_attribute(
    document: &Document,
    page: &Dictionary,
    key: &[u8],
) -> Result<Option<Object>, PdfError> {
    if page.get(key).is_ok() {
        return Ok(None);
    }
    let mut current = match page.get(b"Parent") {
        Ok(Object::Reference(id)) => Some(*id),
        _ => None,
    };
    let mut depth = 0;
    while let Some(id) = current {
        if depth > 64 {
            break;
        }
        let node = document.get_dictionary(id)?;
        if let Ok(value) = node.get(key) {
            return Ok(Some(value.clone()));
        }
        current = match node.get(b"Parent") {
            Ok(Object::Reference(parent)) => Some(*parent),
            _ => None,
        };
        depth += 1;
    }
    Ok(None)
}

/// Write exported PDF bytes atomically (`tmp + fsync + rename`).
pub fn write_pdf_atomic(path: &Path, bytes: &[u8]) -> Result<(), PdfError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let file_name = path.file_name().map_or_else(
        || "document.pdf".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let temp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut handle = std::fs::File::create(&temp)?;
        handle.write_all(bytes)?;
        handle.flush()?;
        handle.sync_all()?;
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(PdfError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inherited_two_page_pdf() -> Vec<u8> {
        use lopdf::dictionary;
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let resources_id = document.add_object(dictionary! {
            "ProcSet" => vec![Object::Name(b"PDF".to_vec())],
        });
        let content_one = document.add_object(lopdf::Stream::new(
            Dictionary::new(),
            b"1 0 0 rg 10 10 100 50 re f\n".to_vec(),
        ));
        let content_two = document.add_object(lopdf::Stream::new(
            Dictionary::new(),
            b"0 0 1 rg 20 20 100 50 re f\n".to_vec(),
        ));
        let page_one = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_one,
        });
        let page_two = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_two,
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![
                    Object::Reference(page_one),
                    Object::Reference(page_two)
                ],
                "Count" => 2,
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                "CropBox" => vec![5.into(), 6.into(), 590.into(), 836.into()],
                "Rotate" => 0,
                "Resources" => Object::Reference(resources_id),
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
    fn extracts_every_page_of_a_multipage_pdf_with_inherited_attributes() {
        let bytes = inherited_two_page_pdf();
        for index in 0..2 {
            let extracted = extract_pdf_page(&bytes, index).unwrap();
            let document = Document::load_mem(&extracted).unwrap();
            let pages = document.get_pages();
            assert_eq!(pages.len(), 1, "page {index} must be extracted alone");
            let page_id = *pages.get(&1).unwrap();
            let page = document.get_dictionary(page_id).unwrap();
            let pages_id = page.get(b"Parent").unwrap().as_reference().unwrap();
            let parent = document.get_dictionary(pages_id).unwrap();
            assert_eq!(parent.get(b"Kids").unwrap().as_array().unwrap().len(), 1);
            assert!(
                parent.get(b"MediaBox").is_err(),
                "geometry must be copied onto the page, not left on /Pages"
            );
            let media = page.get(b"MediaBox").unwrap().as_array().unwrap();
            assert_eq!(media.len(), 4);
            assert_eq!(media[2].as_float().unwrap(), 595.0);
            let crop = page.get(b"CropBox").unwrap().as_array().unwrap();
            assert_eq!(crop[0].as_float().unwrap(), 5.0);
            assert!(page.get(b"Rotate").is_ok());
            assert!(page.get(b"Resources").is_ok());
            let info = crate::inspect_pdf_bytes(&extracted).unwrap();
            assert_eq!(info.page_count(), 1);
            assert!((info.page(0).unwrap().crop_box.width() - 585.0).abs() < 0.01);
            assert!(info.page(0).unwrap().content_bytes > 0);
        }
    }
}
