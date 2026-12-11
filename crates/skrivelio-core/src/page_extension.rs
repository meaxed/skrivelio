//! Page extension geometry.
//!
//! An imported PDF page keeps its content anchored at the page's top-left corner. Extending the
//! page adds blank space to the right and/or below it without moving the source content,
//! annotations or existing objects. The display derives the background rectangle from the source
//! page's visual size, so no document-format field is needed.
//!
//! For PDF export the source page is not re-laid-out. Instead its CropBox/MediaBox are enlarged in
//! the *unrotated* PDF frame in the direction that corresponds to visual right/down for the page's
//! `/Rotate` value. Content and annotation coordinates then stay untouched.
//!
//! Angle conventions match the reference implementation: visual coordinates are top-left origin,
//! y down; PDF boxes are bottom-left origin, y up.

use thiserror::Error;

/// A PDF box `(x0, y0, x1, y1)`.
pub type Box4 = (f64, f64, f64, f64);

/// Errors raised by page-extension helpers.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum PageExtensionError {
    /// The rotation is not one of 0/90/180/270.
    #[error("unsupported page rotation {0}")]
    UnsupportedRotation(i64),
    /// The crop box has non-positive width or height.
    #[error("invalid crop box ({0}, {1}, {2}, {3})")]
    InvalidCropBox(f64, f64, f64, f64),
}

/// Page-local size of the imported page, anchored at the top-left.
///
/// The source is never scaled: its own visual size is used and the compositor clips it at the page
/// bounds. For an extended page this leaves blank space right/below; for a (normally impossible)
/// page smaller than its source it clips instead of shrinking the content.
#[must_use]
pub fn background_rect(_page_size_pt: (f64, f64), source_size_pt: (f64, f64)) -> (f64, f64) {
    (source_size_pt.0.max(0.0), source_size_pt.1.max(0.0))
}

/// Enlarge an unrotated CropBox by visual right/bottom extras, keeping content in place.
///
/// `crop_box` is the source page's visible box in PDF coordinates. `rotation` is its normalized
/// `/Rotate` value (0/90/180/270). The extras are in visual points.
pub fn extended_crop_box(
    crop_box: Box4,
    rotation: i64,
    extra_width_pt: f64,
    extra_height_pt: f64,
) -> Result<Box4, PageExtensionError> {
    if !matches!(rotation, 0 | 90 | 180 | 270) {
        return Err(PageExtensionError::UnsupportedRotation(rotation));
    }
    let (x0, y0, x1, y1) = crop_box;
    let width = x1 - x0;
    let height = y1 - y0;
    if width <= 0.0 || height <= 0.0 {
        return Err(PageExtensionError::InvalidCropBox(x0, y0, x1, y1));
    }
    let extra_w = extra_width_pt.max(0.0);
    let extra_h = extra_height_pt.max(0.0);
    let result = match rotation {
        0 => (x0, y0 - extra_h, x1 + extra_w, y1),
        90 => (x0, y0, x0 + width + extra_h, y0 + height + extra_w),
        180 => (x0 - extra_w, y0, x1, y1 + extra_h),
        _ => (x0 - extra_h, y0 - extra_w, x1, y1),
    };
    Ok(result)
}

/// Smallest box containing both (used to keep a larger source MediaBox intact).
#[must_use]
pub fn union_box(first: Box4, second: Box4) -> Box4 {
    (
        first.0.min(second.0),
        first.1.min(second.1),
        first.2.max(second.2),
        first.3.max(second.3),
    )
}

/// Width and height of a box.
#[must_use]
pub fn box_size(box4: Box4) -> (f64, f64) {
    (box4.2 - box4.0, box4.3 - box4.1)
}

/// Displayed width/height of a PDF crop box for a given `/Rotate` value.
#[must_use]
pub fn visual_size(crop_box: Box4, rotation: i64) -> (f64, f64) {
    let (width, height) = box_size(crop_box);
    if matches!(rotation, 90 | 270) {
        (height, width)
    } else {
        (width, height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CROP: Box4 = (10.0, 20.0, 310.0, 520.0);

    fn approx(a: (f64, f64), b: (f64, f64)) {
        assert!((a.0 - b.0).abs() <= 1e-9);
        assert!((a.1 - b.1).abs() <= 1e-9);
    }

    #[test]
    fn extension_keeps_visual_size() {
        for rotation in [0, 90, 180, 270] {
            let (base_w, base_h) = visual_size(CROP, rotation);
            let extended = extended_crop_box(CROP, rotation, 40.0, 60.0).unwrap();
            approx(
                visual_size(extended, rotation),
                (base_w + 40.0, base_h + 60.0),
            );
        }
    }

    #[test]
    fn extension_anchors_content_at_top_left() {
        assert_eq!(
            extended_crop_box(CROP, 0, 40.0, 60.0).unwrap(),
            (10.0, -40.0, 350.0, 520.0)
        );
    }

    #[test]
    fn quarter_turn_directions() {
        assert_eq!(
            extended_crop_box(CROP, 90, 40.0, 60.0).unwrap(),
            (10.0, 20.0, 10.0 + 300.0 + 60.0, 20.0 + 500.0 + 40.0)
        );
        assert_eq!(
            extended_crop_box(CROP, 180, 40.0, 60.0).unwrap(),
            (-30.0, 20.0, 310.0, 580.0)
        );
        assert_eq!(
            extended_crop_box(CROP, 270, 40.0, 60.0).unwrap(),
            (-50.0, -20.0, 310.0, 520.0)
        );
    }

    #[test]
    fn extension_never_shrinks() {
        assert_eq!(extended_crop_box(CROP, 0, -50.0, -50.0).unwrap(), CROP);
    }

    #[test]
    fn unknown_rotation_rejected() {
        assert!(extended_crop_box(CROP, 45, 10.0, 10.0).is_err());
    }

    #[test]
    fn background_rect_anchors_source() {
        assert_eq!(
            background_rect((595.0, 1200.0), (595.0, 842.0)),
            (595.0, 842.0)
        );
        assert_eq!(
            background_rect((800.0, 842.0), (595.0, 842.0)),
            (595.0, 842.0)
        );
        assert_eq!(
            background_rect((400.0, 300.0), (595.0, 842.0)),
            (595.0, 842.0)
        );
        assert_eq!(background_rect((400.0, 300.0), (-5.0, 0.0)), (0.0, 0.0));
    }

    #[test]
    fn union_and_size() {
        let media = (-20.0, -50.0, 700.0, 900.0);
        let crop = (10.0, 20.0, 350.0, 580.0);
        assert_eq!(union_box(media, crop), media);
        assert_eq!(
            union_box((0.0, 0.0, 100.0, 100.0), (-10.0, 20.0, 50.0, 150.0)),
            (-10.0, 0.0, 100.0, 150.0)
        );
        assert_eq!(box_size((1.0, 2.0, 4.0, 8.0)), (3.0, 6.0));
    }
}
