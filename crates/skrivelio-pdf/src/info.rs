//! PDF inspection using `lopdf`: boxes, rotation, annotations and image XObjects.

use crate::error::PdfError;
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::path::Path;

/// A PDF rectangle `(x0, y0, x1, y1)` in user-space points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Box4 {
    /// Left edge.
    pub x0: f64,
    /// Bottom edge.
    pub y0: f64,
    /// Right edge.
    pub x1: f64,
    /// Top edge.
    pub y1: f64,
}

impl Box4 {
    /// Construct a box.
    #[must_use]
    pub const fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self { x0, y0, x1, y1 }
    }

    /// Width.
    #[must_use]
    pub fn width(&self) -> f64 {
        self.x1 - self.x0
    }

    /// Height.
    #[must_use]
    pub fn height(&self) -> f64 {
        self.y1 - self.y0
    }

    /// Convert to `(x0, y0, x1, y1)`.
    #[must_use]
    pub const fn as_tuple(&self) -> (f64, f64, f64, f64) {
        (self.x0, self.y0, self.x1, self.y1)
    }

    /// Construct from a tuple.
    #[must_use]
    pub const fn from_tuple(value: (f64, f64, f64, f64)) -> Self {
        Self::new(value.0, value.1, value.2, value.3)
    }

    /// Intersection of two boxes, or `None` when they do not overlap.
    #[must_use]
    pub fn intersection(&self, other: &Box4) -> Option<Self> {
        let x0 = self.x0.max(other.x0);
        let y0 = self.y0.max(other.y0);
        let x1 = self.x1.min(other.x1);
        let y1 = self.y1.min(other.y1);
        if x1 > x0 && y1 > y0 {
            Some(Self::new(x0, y0, x1, y1))
        } else {
            None
        }
    }
}

/// Metadata for one PDF page.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfPageInfo {
    /// Zero-based page index.
    pub index: usize,
    /// Raw `/MediaBox`.
    pub media_box: Box4,
    /// Effective visible box (`CropBox ∩ MediaBox`, falling back to `MediaBox`).
    pub crop_box: Box4,
    /// Normalised `/Rotate` value (0/90/180/270).
    pub rotation: i64,
    /// Number of `/Annots` entries.
    pub annotation_count: usize,
    /// Annotation rectangles in source coordinates.
    pub annotation_rects: Vec<Box4>,
    /// Raster image XObjects in the page resources.
    pub image_xobjects: Vec<(u32, u32)>,
    /// Decompressed page-content length in bytes.
    pub content_bytes: usize,
}

impl PdfPageInfo {
    /// Displayed width/height in points, with `/Rotate` applied.
    #[must_use]
    pub fn visible_size_pt(&self) -> (f64, f64) {
        let width = self.crop_box.width();
        let height = self.crop_box.height();
        if matches!(self.rotation, 90 | 270) {
            (height, width)
        } else {
            (width, height)
        }
    }
}

/// Metadata for a PDF document.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfInfo {
    /// Pages in document order.
    pub pages: Vec<PdfPageInfo>,
}

impl PdfInfo {
    /// Number of pages.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Page metadata by zero-based index.
    pub fn page(&self, index: usize) -> Result<&PdfPageInfo, PdfError> {
        self.pages.get(index).ok_or(PdfError::PageOutOfRange {
            page: index,
            count: self.pages.len(),
        })
    }
}

/// Read PDF metadata from a file.
pub fn inspect_pdf(path: &Path) -> Result<PdfInfo, PdfError> {
    let document = Document::load(path)?;
    inspect_document(&document)
}

/// Read PDF metadata from bytes.
pub fn inspect_pdf_bytes(bytes: &[u8]) -> Result<PdfInfo, PdfError> {
    let document = Document::load_mem(bytes)?;
    inspect_document(&document)
}

/// Read metadata from an already-loaded `lopdf` document.
pub fn inspect_document(document: &Document) -> Result<PdfInfo, PdfError> {
    let pages = document.get_pages();
    if pages.is_empty() {
        return Err(PdfError::Invalid("document has no pages".to_string()));
    }
    let mut result = Vec::with_capacity(pages.len());
    for (one_based, page_id) in pages {
        let index = (one_based - 1) as usize;
        result.push(inspect_page(document, page_id, index)?);
    }
    Ok(PdfInfo { pages: result })
}

fn inspect_page(
    document: &Document,
    page_id: ObjectId,
    index: usize,
) -> Result<PdfPageInfo, PdfError> {
    let page = document.get_dictionary(page_id)?;
    let media_box = read_box(document, page, b"MediaBox")?
        .unwrap_or_else(|| Box4::new(0.0, 0.0, 595.2756, 841.8898));
    let crop = read_box(document, page, b"CropBox")?;
    let crop_box = effective_crop(&media_box, crop);
    let rotation = read_rotation(document, page)?;
    let (annotation_count, annotation_rects) = read_annotations(document, page)?;
    let image_xobjects = read_image_xobjects(document, page_id)?;
    let content_bytes = document.get_page_content(page_id).len();
    Ok(PdfPageInfo {
        index,
        media_box,
        crop_box,
        rotation,
        annotation_count,
        annotation_rects,
        image_xobjects,
        content_bytes,
    })
}

fn effective_crop(media: &Box4, crop: Option<Box4>) -> Box4 {
    let Some(crop) = crop else {
        return *media;
    };
    media.intersection(&crop).unwrap_or(*media)
}

fn read_rotation(document: &Document, page: &Dictionary) -> Result<i64, PdfError> {
    let Some(value) = page_attribute(document, page, b"Rotate")? else {
        return Ok(0);
    };
    let raw = match value {
        Object::Integer(value) => *value,
        Object::Real(value) => *value as i64,
        _ => return Err(PdfError::Invalid("/Rotate must be an integer".to_string())),
    };
    let rotation = raw.rem_euclid(360);
    if rotation % 90 != 0 {
        return Err(PdfError::UnsupportedRotation(raw));
    }
    Ok(rotation)
}

fn read_annotations(
    document: &Document,
    page: &Dictionary,
) -> Result<(usize, Vec<Box4>), PdfError> {
    let Some(annots) = lookup(document, page, b"Annots")? else {
        return Ok((0, Vec::new()));
    };
    let Object::Array(entries) = annots else {
        return Ok((0, Vec::new()));
    };
    let mut rects = Vec::new();
    for entry in entries {
        let Some(annotation) = dereference(document, entry)? else {
            continue;
        };
        let Object::Dictionary(annotation) = annotation else {
            continue;
        };
        if let Some(Object::Array(values)) = lookup(document, annotation, b"Rect")? {
            if values.len() >= 4 {
                let mut rect = [0.0; 4];
                let mut ok = true;
                for (slot, value) in rect.iter_mut().zip(values.iter().take(4)) {
                    match number(document, value) {
                        Ok(value) => *slot = value,
                        Err(_) => ok = false,
                    }
                }
                if ok {
                    rects.push(Box4::new(rect[0], rect[1], rect[2], rect[3]));
                }
            }
        }
    }
    Ok((entries.len(), rects))
}

fn read_image_xobjects(
    document: &Document,
    page_id: ObjectId,
) -> Result<Vec<(u32, u32)>, PdfError> {
    let page = document.get_dictionary(page_id)?;
    let Some(resources) = lookup(document, page, b"Resources")? else {
        return Ok(Vec::new());
    };
    let mut images = Vec::new();
    let mut visited = std::collections::HashSet::new();
    collect_images(document, resources, &mut images, &mut visited, 0)?;
    Ok(images)
}

fn collect_images(
    document: &Document,
    resources: &Object,
    images: &mut Vec<(u32, u32)>,
    visited: &mut std::collections::HashSet<ObjectId>,
    depth: usize,
) -> Result<(), PdfError> {
    if depth > 8 {
        return Ok(());
    }
    let Some(resources) = dereference(document, resources)? else {
        return Ok(());
    };
    let Object::Dictionary(resources) = resources else {
        return Ok(());
    };
    let Some(xobjects) = lookup(document, resources, b"XObject")? else {
        return Ok(());
    };
    let Some(xobjects) = dereference(document, xobjects)? else {
        return Ok(());
    };
    let Object::Dictionary(xobjects) = xobjects else {
        return Ok(());
    };
    for (_name, value) in xobjects.iter() {
        if let Object::Reference(id) = value {
            if !visited.insert(*id) {
                continue;
            }
        }
        let Some(object) = dereference(document, value)? else {
            continue;
        };
        let Object::Stream(stream) = object else {
            continue;
        };
        let subtype = stream.dict.get(b"Subtype").ok().and_then(|obj| match obj {
            Object::Name(name) => Some(name.as_slice()),
            _ => None,
        });
        match subtype {
            Some(b"Image") => {
                let width = stream
                    .dict
                    .get(b"Width")
                    .ok()
                    .and_then(|value| value.as_i64().ok())
                    .unwrap_or(0) as u32;
                let height = stream
                    .dict
                    .get(b"Height")
                    .ok()
                    .and_then(|value| value.as_i64().ok())
                    .unwrap_or(0) as u32;
                images.push((width, height));
            }
            Some(b"Form") => {
                if let Ok(nested) = stream.dict.get(b"Resources") {
                    collect_images(document, nested, images, visited, depth + 1)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn page_attribute<'a>(
    document: &'a Document,
    page: &'a Dictionary,
    key: &[u8],
) -> Result<Option<&'a Object>, PdfError> {
    let mut current = page;
    let mut seen = std::collections::HashSet::new();
    for _ in 0..16 {
        if let Ok(value) = current.get(key) {
            return dereference(document, value);
        }
        let Ok(parent) = current.get(b"Parent").and_then(Object::as_reference) else {
            break;
        };
        if !seen.insert(parent) {
            return Err(PdfError::Invalid("page tree cycle".to_string()));
        }
        current = document.get_dictionary(parent)?;
    }
    Ok(None)
}

fn read_box(
    document: &Document,
    dictionary: &Dictionary,
    key: &[u8],
) -> Result<Option<Box4>, PdfError> {
    let Some(value) = page_attribute(document, dictionary, key)? else {
        return Ok(None);
    };
    let Object::Array(values) = value else {
        return Ok(None);
    };
    if values.len() < 4 {
        return Ok(None);
    }
    let mut rect = [0.0; 4];
    for (slot, value) in rect.iter_mut().zip(values.iter().take(4)) {
        *slot = number(document, value)?;
    }
    if rect[2] <= rect[0] || rect[3] <= rect[1] {
        return Ok(None);
    }
    Ok(Some(Box4::new(rect[0], rect[1], rect[2], rect[3])))
}

/// Look up a dictionary key, dereferencing it.
fn lookup<'a>(
    document: &'a Document,
    dictionary: &'a Dictionary,
    key: &[u8],
) -> Result<Option<&'a Object>, PdfError> {
    let Ok(value) = dictionary.get(key) else {
        return Ok(None);
    };
    dereference(document, value)
}

fn dereference<'a>(
    document: &'a Document,
    object: &'a Object,
) -> Result<Option<&'a Object>, PdfError> {
    let mut current = object;
    for _ in 0..16 {
        match current {
            Object::Reference(id) => current = document.get_object(*id)?,
            _ => return Ok(Some(current)),
        }
    }
    Err(PdfError::Invalid("reference cycle".to_string()))
}

fn number(document: &Document, object: &Object) -> Result<f64, PdfError> {
    let Some(object) = dereference(document, object)? else {
        return Err(PdfError::Invalid("dangling reference".to_string()));
    };
    object
        .as_float_f64()
        .map_err(|_| PdfError::Invalid("expected a number".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name)
    }

    #[test]
    fn inspects_sizes_and_rotation() {
        let info = inspect_pdf(&fixture("size_a4_portrait_90.pdf")).unwrap();
        let page = info.page(0).unwrap();
        assert_eq!(page.rotation, 90);
        assert!((page.media_box.width() - 595.2756).abs() < 0.01);
        assert!((page.media_box.height() - 841.8898).abs() < 0.01);
        let (width, height) = page.visible_size_pt();
        assert!((width - 841.8898).abs() < 0.01);
        assert!((height - 595.2756).abs() < 0.01);
    }

    #[test]
    fn inspects_annotations() {
        let info = inspect_pdf(&fixture("annotated_synthetic.pdf")).unwrap();
        let page = info.page(0).unwrap();
        assert_eq!(page.annotation_count, 1);
        assert_eq!(
            page.annotation_rects,
            vec![Box4::new(200.0, 400.0, 500.0, 580.0)]
        );
    }

    #[test]
    fn inspects_custom_size() {
        let info = inspect_pdf(&fixture("size_custom_123x456_270.pdf")).unwrap();
        let page = info.page(0).unwrap();
        assert_eq!(page.rotation, 270);
        let (width, height) = page.visible_size_pt();
        assert!((width - 456.0).abs() < 0.01);
        assert!((height - 123.0).abs() < 0.01);
    }
}
