//! Unit conversion and canonical numeric formatting.
//!
//! Internal unit is the PDF point (1/72 inch). Page sizes are stored in millimetres.
//! This module mirrors `visual-editor/core/units.py` and must stay free of GUI dependencies.

/// PDF points per inch.
pub const PT_PER_INCH: f64 = 72.0;
/// Millimetres per inch.
pub const MM_PER_INCH: f64 = 25.4;
/// PDF points per millimetre.
pub const PT_PER_MM: f64 = PT_PER_INCH / MM_PER_INCH;

/// A4 portrait page size in millimetres.
pub const A4_PORTRAIT_MM: (f64, f64) = (210.0, 297.0);
/// A4 landscape page size in millimetres.
pub const A4_LANDSCAPE_MM: (f64, f64) = (297.0, 210.0);

/// Geometry is persisted with 1e-4 pt resolution.
pub const GEOMETRY_DECIMALS: i32 = 4;

/// Minimum view zoom (logical pixels per point).
pub const MIN_ZOOM: f64 = 0.25;
/// Maximum view zoom (logical pixels per point).
pub const MAX_ZOOM: f64 = 4.0;
/// Default zoom step.
pub const ZOOM_STEP: f64 = 1.25;

/// Convert millimetres to PDF points.
#[must_use]
pub fn mm_to_pt(mm: f64) -> f64 {
    mm * PT_PER_MM
}

/// Convert PDF points to millimetres.
#[must_use]
pub fn pt_to_mm(pt: f64) -> f64 {
    pt / PT_PER_MM
}

/// A4 portrait dimensions in points.
#[must_use]
pub fn a4_portrait_pt() -> (f64, f64) {
    (mm_to_pt(A4_PORTRAIT_MM.0), mm_to_pt(A4_PORTRAIT_MM.1))
}

/// A4 landscape dimensions in points.
#[must_use]
pub fn a4_landscape_pt() -> (f64, f64) {
    (mm_to_pt(A4_LANDSCAPE_MM.0), mm_to_pt(A4_LANDSCAPE_MM.1))
}

/// A4 portrait dimensions in points (constant form).
pub const A4_PORTRAIT_PT: (f64, f64) = (A4_PORTRAIT_MM.0 * PT_PER_MM, A4_PORTRAIT_MM.1 * PT_PER_MM);

/// A4 landscape dimensions in points (constant form).
pub const A4_LANDSCAPE_PT: (f64, f64) =
    (A4_LANDSCAPE_MM.0 * PT_PER_MM, A4_LANDSCAPE_MM.1 * PT_PER_MM);

const GEOMETRY_SCALE: f64 = 10_000.0;

/// Round to the persisted resolution, normalising negative zero.
#[must_use]
pub fn round_geometry(value: f64) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let rounded = (value * GEOMETRY_SCALE).round_ties_even() / GEOMETRY_SCALE;
    if rounded == 0.0 {
        0.0
    } else {
        rounded
    }
}

/// Canonical JSON number: up to 4 decimals, no trailing zeros, no negative zero.
#[must_use]
pub fn format_geometry(value: f64) -> String {
    let rounded = round_geometry(value);
    let mut text = format!("{rounded:.4}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text.is_empty() || text == "-0" {
        "0".to_string()
    } else {
        text
    }
}

/// Clamp a value into an inclusive range.
#[must_use]
pub fn clamp(value: f64, low: f64, high: f64) -> f64 {
    value.max(low).min(high)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a4_dimensions_in_points() {
        let (width, height) = A4_PORTRAIT_PT;
        assert!((width - 595.2756).abs() <= 1e-4);
        assert!((height - 841.8898).abs() <= 1e-4);
        assert!((width / height - 210.0 / 297.0).abs() <= 1e-12);
    }

    #[test]
    fn round_trips() {
        for mm in [0.0, 1.0, 10.0, 210.0, 297.0, 1234.5] {
            assert!((pt_to_mm(mm_to_pt(mm)) - mm).abs() <= 1e-12);
        }
    }

    #[test]
    fn canonical_format() {
        assert_eq!(format_geometry(0.0), "0");
        assert_eq!(format_geometry(-0.0), "0");
        assert_eq!(format_geometry(12.5), "12.5");
        assert_eq!(format_geometry(0.00004), "0");
        assert_eq!(format_geometry(595.2756), "595.2756");
        assert_eq!(format_geometry(210.0), "210");
        assert_eq!(format_geometry(-3.25), "-3.25");
    }

    #[test]
    fn negative_zero_normalised() {
        let value = round_geometry(-0.00001);
        assert_eq!(value, 0.0);
        assert!(value.is_sign_positive());
    }
}
