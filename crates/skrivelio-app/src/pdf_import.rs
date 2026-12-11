//! Multi-page PDF import into one undoable page command.

use skrivelio_core::commands::{self, Command, PageSnapshot};
use skrivelio_core::model::{Page, PageBackground};
use skrivelio_core::serialize::page_to_dict;
use skrivelio_core::units::pt_to_mm;
use skrivelio_core::Project;
use std::fmt;

/// Error raised by PDF import.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfImportError(pub String);

impl fmt::Display for PdfImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PdfImportError {}

/// Import every page of a PDF as a non-object background layer.
///
/// `insert_after_index` is the zero-based page index after which the imported pages are inserted.
/// The returned `usize` is the index of the first inserted page. The entire import is one
/// [`Command`], so a single undo removes all imported pages.
pub fn import_pdf_bytes(
    project: &mut Project,
    bytes: &[u8],
    insert_after_index: usize,
) -> Result<(Command, usize), PdfImportError> {
    let info = skrivelio_pdf::inspect_pdf_bytes(bytes)
        .map_err(|error| PdfImportError(error.to_string()))?;
    if info.pages.is_empty() {
        return Err(PdfImportError("the PDF has no pages".to_string()));
    }
    let asset = project
        .add_asset(bytes, "pdf", "pdf")
        .map_err(|error| PdfImportError(error.to_string()))?;
    let pages: Vec<Page> = info
        .pages
        .iter()
        .map(|page_info| {
            let (width_pt, height_pt) = page_info.visible_size_pt();
            Page {
                id: skrivelio_core::ids::new_id(),
                size_mm: (pt_to_mm(width_pt), pt_to_mm(height_pt)),
                background: PageBackground {
                    kind: "pdf".to_string(),
                    asset: Some(asset.clone()),
                    source_page: page_info.index as i64,
                    page_rotation: page_info.rotation,
                },
                objects: Vec::new(),
            }
        })
        .collect();
    let replace_blank = match project.document.page_order.as_slice() {
        [page_id] => project
            .document
            .pages
            .get(page_id)
            .is_some_and(|page| page.background.kind == "blank" && page.objects.is_empty()),
        _ => false,
    };
    if replace_blank {
        let blank_id = project.document.page_order[0].clone();
        let blank = project
            .document
            .pages
            .get(&blank_id)
            .ok_or_else(|| PdfImportError("the blank page disappeared".to_string()))?;
        let mut command = commands::add_pages(&project.document, &pages, Some(0), "Import PDF")
            .map_err(|error| PdfImportError(error.to_string()))?;
        command.pages.push(PageSnapshot {
            page_id: blank_id,
            before: Some(page_to_dict(blank).map_err(|error| PdfImportError(error.to_string()))?),
            after: None,
            index: Some(0),
        });
        return Ok((command, 0));
    }
    let position = (insert_after_index + 1).min(project.document.page_order.len());
    let command = commands::add_pages(&project.document, &pages, Some(position), "Import PDF")
        .map_err(|error| PdfImportError(error.to_string()))?;
    Ok((command, position))
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::commands::UndoStack;
    use skrivelio_core::geometry::Rect;
    use skrivelio_core::model::Object;
    use skrivelio_core::units::mm_to_pt;

    fn reference() -> Option<Vec<u8>> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/size_a4_portrait_90.pdf");
        match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(_) => {
                eprintln!("skipping PDF import test: reference PDF unavailable");
                None
            }
        }
    }

    #[test]
    fn pristine_blank_page_is_replaced_by_imported_pages_and_one_undo_restores_it() {
        let Some(bytes) = reference() else {
            return;
        };
        let mut project = Project::new((210.0, 297.0));
        let blank_id = project.document.page_order[0].clone();
        let info = skrivelio_pdf::inspect_pdf_bytes(&bytes).unwrap();
        let (command, first_index) = import_pdf_bytes(&mut project, &bytes, 0).unwrap();
        assert_eq!(first_index, 0);
        assert_eq!(
            command.pages.len(),
            info.pages.len() + 1,
            "imported pages plus the removed pristine blank page"
        );

        let mut undo = UndoStack::default();
        assert!(undo
            .do_command(command, &mut project.document, None, None)
            .unwrap());
        assert_eq!(project.document.page_order.len(), info.pages.len());
        assert!(!project.document.pages.contains_key(&blank_id));
        let imported_id = project.document.page_order[0].clone();
        let imported = &project.document.pages[&imported_id];
        let source_page = &info.pages[0];
        let (visual_w, visual_h) = source_page.visible_size_pt();
        assert!((imported.size_mm.0 - pt_to_mm(visual_w)).abs() < 1e-3);
        assert!((imported.size_mm.1 - pt_to_mm(visual_h)).abs() < 1e-3);
        assert!((mm_to_pt(imported.size_mm.0) - visual_w).abs() < 1e-3);
        assert_eq!(imported.background.kind, "pdf");
        assert_eq!(imported.background.source_page, 0);
        assert_eq!(imported.background.page_rotation, 90);
        let asset = imported.background.asset.as_ref().unwrap();
        assert_eq!(project.assets[asset].data, bytes);
        project.validate().unwrap();

        assert!(undo.undo(&mut project.document).unwrap());
        assert_eq!(project.document.page_order, vec![blank_id.clone()]);
        let restored = &project.document.pages[&blank_id];
        assert_eq!(restored.background.kind, "blank");
        assert!(restored.objects.is_empty());
        assert!(!project.document.pages.contains_key(&imported_id));
        project.validate().unwrap();
    }

    #[test]
    fn non_empty_document_appends_after_the_active_page() {
        let Some(bytes) = reference() else {
            return;
        };
        let mut project = Project::new((210.0, 297.0));
        let original_id = project.document.page_order[0].clone();
        project
            .document
            .pages
            .get_mut(&original_id)
            .unwrap()
            .objects
            .push(Object::rect("content", Rect::new(10.0, 10.0, 20.0, 20.0)));
        let info = skrivelio_pdf::inspect_pdf_bytes(&bytes).unwrap();
        let (command, first_index) = import_pdf_bytes(&mut project, &bytes, 0).unwrap();
        assert_eq!(first_index, 1);
        assert_eq!(command.pages.len(), info.pages.len());

        let mut undo = UndoStack::default();
        assert!(undo
            .do_command(command, &mut project.document, None, None)
            .unwrap());
        assert_eq!(project.document.page_order[0], original_id);
        assert_eq!(
            project.document.page_order.len(),
            info.pages.len() + 1,
            "the existing document page must be kept"
        );
        assert_eq!(
            project.document.pages[&original_id].objects[0].id(),
            "content"
        );
        assert!(undo.undo(&mut project.document).unwrap());
        assert_eq!(project.document.page_order, vec![original_id]);
    }
}
