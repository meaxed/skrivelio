//! Document object model.
//!
//! Persistent objects carry an id, type, opacity and type-specific geometry/properties. Page
//! stacking order is the order of `Page::objects`. Geometry is in PDF points; the page size is
//! stored in millimetres and converted at the edges.
//!
//! Validation is explicit (`Document::validate`) so serialization, commands and tests share one
//! definition of a valid document.

use crate::geometry::{rotated_bounds, Point, Rect};
use crate::ids::new_id;
use crate::text_model::{normalize_color, TextBoxContent, TextModelError};
use crate::units::{mm_to_pt, round_geometry};
use std::collections::{BTreeMap, HashSet};
use thiserror::Error;

/// Supported page rotations.
pub const ROTATIONS: [i64; 4] = [0, 90, 180, 270];
/// Supported dash styles.
pub const DASHES: [&str; 3] = ["solid", "dash", "dot"];
/// Supported line heads.
pub const HEADS: [&str; 2] = ["none", "arrow"];
/// Supported page background kinds.
pub const BACKGROUND_KINDS: [&str; 2] = ["blank", "pdf"];
/// Default equation font family.
pub const DEFAULT_EQUATION_FAMILY: &str = "DejaVu Serif";
/// Default equation font size in points.
pub const DEFAULT_EQUATION_FONT_SIZE_PT: f64 = 12.0;

/// Invalid document-model data.
#[derive(Debug, Error, Clone, PartialEq)]
#[error("{0}")]
pub struct ModelError(pub String);

impl ModelError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

fn number(
    value: f64,
    label: &str,
    minimum: Option<f64>,
    maximum: Option<f64>,
) -> Result<f64, ModelError> {
    if !value.is_finite() {
        return Err(ModelError::new(format!(
            "{label} must be finite, got {value:?}"
        )));
    }
    if let Some(minimum) = minimum {
        if value < minimum {
            return Err(ModelError::new(format!(
                "{label} must be >= {minimum}, got {value}"
            )));
        }
    }
    if let Some(maximum) = maximum {
        if value > maximum {
            return Err(ModelError::new(format!(
                "{label} must be <= {maximum}, got {value}"
            )));
        }
    }
    Ok(value)
}

fn color(value: &str, label: &str) -> Result<String, ModelError> {
    normalize_color(value)
        .map_err(|error: TextModelError| ModelError::new(format!("{label}: {error}")))
}

fn choice(value: &str, allowed: &[&str], label: &str) -> Result<(), ModelError> {
    if !allowed.contains(&value) {
        return Err(ModelError::new(format!(
            "{label} must be one of {allowed:?}, got {value:?}"
        )));
    }
    Ok(())
}

/// Shared geometry for box-like objects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxGeometry {
    /// Unrotated local rectangle.
    pub rect: Rect,
    /// Clockwise rotation in degrees about the rectangle centre.
    pub rotation: f64,
}

impl BoxGeometry {
    /// Construct geometry with zero rotation.
    #[must_use]
    pub const fn new(rect: Rect) -> Self {
        Self {
            rect,
            rotation: 0.0,
        }
    }

    /// Replace the rotation while keeping the rectangle.
    #[must_use]
    pub const fn with_rotation(self, rotation: f64) -> Self {
        Self { rotation, ..self }
    }

    /// Validate the geometry.
    pub fn validate(&self, id: &str) -> Result<(), ModelError> {
        if self.rect.w <= 0.0 || self.rect.h <= 0.0 {
            return Err(ModelError::new(format!(
                "object {id}.rect must have positive size"
            )));
        }
        let rotation = number(self.rotation, &format!("object {id}.rotation"), None, None)?;
        if rotation.abs() >= 360.0 * 1000.0 {
            return Err(ModelError::new(format!(
                "object {id}.rotation is implausible: {rotation}"
            )));
        }
        Ok(())
    }
}

/// A rich-text box.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBoxObject {
    /// Persistent identifier.
    pub id: String,
    /// Object opacity in `[0, 1]`.
    pub opacity: f64,
    /// Box geometry.
    pub geometry: BoxGeometry,
    /// Canonical text content.
    pub content: TextBoxContent,
}

impl TextBoxObject {
    /// Construct a text box with opacity 1.
    #[must_use]
    pub fn new(id: impl Into<String>, rect: Rect, content: TextBoxContent) -> Self {
        Self {
            id: id.into(),
            opacity: 1.0,
            geometry: BoxGeometry::new(rect),
            content,
        }
    }

    /// Validate the object.
    pub fn validate(&self) -> Result<(), ModelError> {
        validate_identity(&self.id, self.opacity)?;
        self.geometry.validate(&self.id)?;
        self.content
            .validate()
            .map_err(|error| ModelError::new(error.to_string()))
    }
}

/// A row of LaTeX cells with a literal tag.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EquationRow {
    /// LaTeX cells.
    pub cells: Vec<String>,
    /// Literal tag text.
    pub tag: String,
}

impl EquationRow {
    /// Construct a row.
    #[must_use]
    pub fn new(cells: Vec<String>, tag: impl Into<String>) -> Self {
        Self {
            cells,
            tag: tag.into(),
        }
    }

    /// Validate the row.
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.cells.is_empty() {
            return Err(ModelError::new("equation row must have at least one cell"));
        }
        Ok(())
    }
}

/// Equation auto-numbering configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct EquationNumbering {
    /// Whether blank tags receive generated numbers.
    pub enabled: bool,
    /// First number.
    pub start: i64,
    /// Number format containing `{n}`.
    pub format: String,
}

impl Default for EquationNumbering {
    fn default() -> Self {
        Self {
            enabled: false,
            start: 1,
            format: "({n})".to_string(),
        }
    }
}

impl EquationNumbering {
    /// Validate the numbering configuration.
    pub fn validate(&self) -> Result<(), ModelError> {
        if !self.format.contains("{n}") {
            return Err(ModelError::new(
                "equation numbering.format must contain '{n}'",
            ));
        }
        Ok(())
    }

    /// Formatted label for a zero-based row index.
    #[must_use]
    pub fn label(&self, index: i64) -> String {
        self.format
            .replace("{n}", &(self.start + index).to_string())
    }
}

/// A block of rows of LaTeX cells.
#[derive(Clone, Debug, PartialEq)]
pub struct EquationBlockObject {
    /// Persistent identifier.
    pub id: String,
    /// Object opacity in `[0, 1]`.
    pub opacity: f64,
    /// Box geometry.
    pub geometry: BoxGeometry,
    /// Rows of cells.
    pub rows: Vec<EquationRow>,
    /// Font size in points.
    pub font_size_pt: f64,
    /// Text font family for label cells.
    pub text_family: String,
    /// Per-column alignment hints.
    pub column_align: Vec<String>,
    /// Auto-numbering configuration.
    pub numbering: EquationNumbering,
}

impl EquationBlockObject {
    /// Construct an equation block with default typography.
    #[must_use]
    pub fn new(id: impl Into<String>, rect: Rect, rows: Vec<EquationRow>) -> Self {
        Self {
            id: id.into(),
            opacity: 1.0,
            geometry: BoxGeometry::new(rect),
            rows,
            font_size_pt: DEFAULT_EQUATION_FONT_SIZE_PT,
            text_family: DEFAULT_EQUATION_FAMILY.to_string(),
            column_align: Vec::new(),
            numbering: EquationNumbering::default(),
        }
    }

    /// Validate the object.
    pub fn validate(&self) -> Result<(), ModelError> {
        validate_identity(&self.id, self.opacity)?;
        self.geometry.validate(&self.id)?;
        if self.rows.is_empty() {
            return Err(ModelError::new(format!(
                "equation block {} must have rows",
                self.id
            )));
        }
        for row in &self.rows {
            row.validate()?;
        }
        number(
            self.font_size_pt,
            &format!("equation block {}.font_size", self.id),
            Some(1.0),
            Some(200.0),
        )?;
        if self.text_family.trim().is_empty() {
            return Err(ModelError::new(
                "equation text_family must be a non-empty string",
            ));
        }
        for align in &self.column_align {
            choice(align, &["left", "center", "right"], "equation column_align")?;
        }
        self.numbering.validate()
    }
}

/// An imported raster image.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageObject {
    /// Persistent identifier.
    pub id: String,
    /// Object opacity in `[0, 1]`.
    pub opacity: f64,
    /// Box geometry.
    pub geometry: BoxGeometry,
    /// Content-addressed asset id.
    pub asset: String,
    /// Original pixel dimensions.
    pub source_size_px: (i64, i64),
    /// Crop fractions `(left, top, right, bottom)`.
    pub crop: [f64; 4],
}

impl ImageObject {
    /// Construct an image object.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        rect: Rect,
        asset: impl Into<String>,
        source_size_px: (i64, i64),
        crop: [f64; 4],
    ) -> Self {
        Self {
            id: id.into(),
            opacity: 1.0,
            geometry: BoxGeometry::new(rect),
            asset: asset.into(),
            source_size_px,
            crop,
        }
    }

    /// Validate the object.
    pub fn validate(&self) -> Result<(), ModelError> {
        validate_identity(&self.id, self.opacity)?;
        self.geometry.validate(&self.id)?;
        if self.asset.trim().is_empty() {
            return Err(ModelError::new(format!("image {} has no asset", self.id)));
        }
        if self.source_size_px.0 <= 0 || self.source_size_px.1 <= 0 {
            return Err(ModelError::new(format!(
                "image {}.source_size must be (width>0, height>0)",
                self.id
            )));
        }
        let [left, top, right, bottom] = self.crop;
        if !(0.0 <= left
            && left < right
            && right <= 1.0
            && 0.0 <= top
            && top < bottom
            && bottom <= 1.0)
        {
            return Err(ModelError::new(format!(
                "image {}.crop is not a valid rect: {:?}",
                self.id, self.crop
            )));
        }
        Ok(())
    }
}

/// A stroked/filled rectangle or ellipse.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapeObject {
    /// Persistent identifier.
    pub id: String,
    /// Object opacity in `[0, 1]`.
    pub opacity: f64,
    /// Box geometry.
    pub geometry: BoxGeometry,
    /// Stroke colour.
    pub stroke_color: String,
    /// Stroke width in points.
    pub stroke_width_pt: f64,
    /// Fill colour or `"none"`.
    pub fill: String,
    /// Dash style.
    pub dash: String,
}

impl ShapeObject {
    /// Construct a shape with default styling.
    #[must_use]
    pub fn new(id: impl Into<String>, rect: Rect) -> Self {
        Self {
            id: id.into(),
            opacity: 1.0,
            geometry: BoxGeometry::new(rect),
            stroke_color: "#000000".to_string(),
            stroke_width_pt: 1.0,
            fill: "none".to_string(),
            dash: "solid".to_string(),
        }
    }

    /// Validate the object.
    pub fn validate(&self) -> Result<(), ModelError> {
        validate_identity(&self.id, self.opacity)?;
        self.geometry.validate(&self.id)?;
        color(
            &self.stroke_color,
            &format!("object {}.stroke_color", self.id),
        )?;
        number(
            self.stroke_width_pt,
            &format!("object {}.stroke_width", self.id),
            Some(0.0),
            Some(100.0),
        )?;
        if self.fill != "none" {
            color(&self.fill, &format!("object {}.fill", self.id))?;
        }
        choice(&self.dash, &DASHES, &format!("object {}.dash", self.id))
    }
}

/// Convenience alias for rectangle shapes in the shared [`ShapeObject`] representation.
pub type RectObject = ShapeObject;
/// Convenience alias for ellipse shapes in the shared [`ShapeObject`] representation.
pub type EllipseObject = ShapeObject;

/// A straight line (or arrow).
#[derive(Clone, Debug, PartialEq)]
pub struct LineObject {
    /// Persistent identifier.
    pub id: String,
    /// Object opacity in `[0, 1]`.
    pub opacity: f64,
    /// First endpoint.
    pub p1: Point,
    /// Second endpoint.
    pub p2: Point,
    /// Stroke colour.
    pub color: String,
    /// Stroke width in points.
    pub width_pt: f64,
    /// Dash style.
    pub dash: String,
    /// Start head style.
    pub head_start: String,
    /// End head style.
    pub head_end: String,
}

impl LineObject {
    /// Construct a plain line.
    #[must_use]
    pub fn new_line(id: impl Into<String>, p1: Point, p2: Point) -> Self {
        Self {
            id: id.into(),
            opacity: 1.0,
            p1,
            p2,
            color: "#000000".to_string(),
            width_pt: 1.0,
            dash: "solid".to_string(),
            head_start: "none".to_string(),
            head_end: "none".to_string(),
        }
    }

    /// Construct an arrow (end head defaults to `"arrow"`).
    #[must_use]
    pub fn new_arrow(id: impl Into<String>, p1: Point, p2: Point) -> Self {
        let mut line = Self::new_line(id, p1, p2);
        line.head_end = "arrow".to_string();
        line
    }

    /// Validate the object.
    pub fn validate(&self) -> Result<(), ModelError> {
        validate_identity(&self.id, self.opacity)?;
        color(&self.color, &format!("object {}.color", self.id))?;
        number(
            self.width_pt,
            &format!("object {}.width", self.id),
            Some(0.0),
            Some(100.0),
        )?;
        choice(&self.dash, &DASHES, &format!("object {}.dash", self.id))?;
        choice(
            &self.head_start,
            &HEADS,
            &format!("object {}.head_start", self.id),
        )?;
        choice(
            &self.head_end,
            &HEADS,
            &format!("object {}.head_end", self.id),
        )
    }

    /// Axis-aligned bounds of the endpoints.
    #[must_use]
    pub fn bounds(&self) -> Rect {
        Rect::from_points(self.p1, self.p2)
    }
}

/// A freehand polyline.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeObject {
    /// Persistent identifier.
    pub id: String,
    /// Object opacity in `[0, 1]`.
    pub opacity: f64,
    /// Polyline points.
    pub points: Vec<Point>,
    /// Stroke colour.
    pub color: String,
    /// Stroke width in points.
    pub width_pt: f64,
}

impl StrokeObject {
    /// Construct a stroke with default styling.
    #[must_use]
    pub fn new(id: impl Into<String>, points: Vec<Point>) -> Self {
        Self {
            id: id.into(),
            opacity: 1.0,
            points,
            color: "#000000".to_string(),
            width_pt: 1.0,
        }
    }

    /// Validate the object.
    pub fn validate(&self) -> Result<(), ModelError> {
        validate_identity(&self.id, self.opacity)?;
        if self.points.len() < 2 {
            return Err(ModelError::new(format!(
                "stroke {} needs at least two points",
                self.id
            )));
        }
        color(&self.color, &format!("stroke {}.color", self.id))?;
        number(
            self.width_pt,
            &format!("stroke {}.width", self.id),
            Some(0.0),
            Some(100.0),
        )?;
        Ok(())
    }

    /// Axis-aligned bounds of the polyline.
    #[must_use]
    pub fn bounds(&self) -> Rect {
        let mut min_x = self.points[0].x;
        let mut max_x = self.points[0].x;
        let mut min_y = self.points[0].y;
        let mut max_y = self.points[0].y;
        for point in &self.points[1..] {
            min_x = min_x.min(point.x);
            max_x = max_x.max(point.x);
            min_y = min_y.min(point.y);
            max_y = max_y.max(point.y);
        }
        Rect {
            x: min_x,
            y: min_y,
            w: max_x - min_x,
            h: max_y - min_y,
        }
    }
}

fn validate_identity(id: &str, opacity: f64) -> Result<(), ModelError> {
    if id.trim().is_empty() {
        return Err(ModelError::new("object id must be a non-empty string"));
    }
    number(
        opacity,
        &format!("object {id}.opacity"),
        Some(0.0),
        Some(1.0),
    )
    .map(|_| ())
}

/// One of the eight persisted object types.
#[derive(Clone, Debug, PartialEq)]
pub enum Object {
    /// Rich-text box.
    TextBox(TextBoxObject),
    /// Equation block.
    EquationBlock(EquationBlockObject),
    /// Raster image.
    Image(ImageObject),
    /// Rectangle.
    Rect(ShapeObject),
    /// Ellipse.
    Ellipse(ShapeObject),
    /// Straight line.
    Line(LineObject),
    /// Arrow (a line with an end head).
    Arrow(LineObject),
    /// Freehand stroke.
    Stroke(StrokeObject),
}

impl Object {
    /// Persistent identifier.
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Object::TextBox(o) => &o.id,
            Object::EquationBlock(o) => &o.id,
            Object::Image(o) => &o.id,
            Object::Rect(o) | Object::Ellipse(o) => &o.id,
            Object::Line(o) | Object::Arrow(o) => &o.id,
            Object::Stroke(o) => &o.id,
        }
    }

    /// Persisted type name.
    #[must_use]
    pub fn object_type(&self) -> &'static str {
        match self {
            Object::TextBox(_) => "textbox",
            Object::EquationBlock(_) => "equation_block",
            Object::Image(_) => "image",
            Object::Rect(_) => "rect",
            Object::Ellipse(_) => "ellipse",
            Object::Line(_) => "line",
            Object::Arrow(_) => "arrow",
            Object::Stroke(_) => "stroke",
        }
    }

    /// Object opacity.
    #[must_use]
    pub fn opacity(&self) -> f64 {
        match self {
            Object::TextBox(o) => o.opacity,
            Object::EquationBlock(o) => o.opacity,
            Object::Image(o) => o.opacity,
            Object::Rect(o) | Object::Ellipse(o) => o.opacity,
            Object::Line(o) | Object::Arrow(o) => o.opacity,
            Object::Stroke(o) => o.opacity,
        }
    }

    /// Mutable opacity.
    pub fn set_opacity(&mut self, value: f64) {
        match self {
            Object::TextBox(o) => o.opacity = value,
            Object::EquationBlock(o) => o.opacity = value,
            Object::Image(o) => o.opacity = value,
            Object::Rect(o) | Object::Ellipse(o) => o.opacity = value,
            Object::Line(o) | Object::Arrow(o) => o.opacity = value,
            Object::Stroke(o) => o.opacity = value,
        }
    }

    /// Replace the identifier (used by duplicate/copy operations).
    pub fn set_id(&mut self, value: String) {
        match self {
            Object::TextBox(o) => o.id = value,
            Object::EquationBlock(o) => o.id = value,
            Object::Image(o) => o.id = value,
            Object::Rect(o) | Object::Ellipse(o) => o.id = value,
            Object::Line(o) | Object::Arrow(o) => o.id = value,
            Object::Stroke(o) => o.id = value,
        }
    }

    /// Box geometry for box-like variants.
    #[must_use]
    pub fn box_geometry(&self) -> Option<BoxGeometry> {
        match self {
            Object::TextBox(o) => Some(o.geometry),
            Object::EquationBlock(o) => Some(o.geometry),
            Object::Image(o) => Some(o.geometry),
            Object::Rect(o) | Object::Ellipse(o) => Some(o.geometry),
            Object::Line(_) | Object::Arrow(_) | Object::Stroke(_) => None,
        }
    }

    /// Replace box geometry for box-like variants.
    pub fn set_box_geometry(&mut self, geometry: BoxGeometry) {
        match self {
            Object::TextBox(o) => o.geometry = geometry,
            Object::EquationBlock(o) => o.geometry = geometry,
            Object::Image(o) => o.geometry = geometry,
            Object::Rect(o) | Object::Ellipse(o) => o.geometry = geometry,
            Object::Line(_) | Object::Arrow(_) | Object::Stroke(_) => {}
        }
    }

    /// Validate the object.
    pub fn validate(&self) -> Result<(), ModelError> {
        match self {
            Object::TextBox(o) => o.validate(),
            Object::EquationBlock(o) => o.validate(),
            Object::Image(o) => o.validate(),
            Object::Rect(o) | Object::Ellipse(o) => o.validate(),
            Object::Line(o) | Object::Arrow(o) => o.validate(),
            Object::Stroke(o) => o.validate(),
        }
    }

    /// Axis-aligned bounds used by selection and marquee logic.
    #[must_use]
    pub fn bounds(&self) -> Rect {
        object_bounds(self)
    }

    /// Construct a text box.
    #[must_use]
    pub fn textbox(id: impl Into<String>, rect: Rect, content: TextBoxContent) -> Self {
        Object::TextBox(TextBoxObject::new(id, rect, content))
    }

    /// Construct an equation block.
    #[must_use]
    pub fn equation_block(id: impl Into<String>, rect: Rect, rows: Vec<EquationRow>) -> Self {
        Object::EquationBlock(EquationBlockObject::new(id, rect, rows))
    }

    /// Construct an image.
    #[must_use]
    pub fn image(
        id: impl Into<String>,
        rect: Rect,
        asset: impl Into<String>,
        source_size_px: (i64, i64),
        crop: [f64; 4],
    ) -> Self {
        Object::Image(ImageObject::new(id, rect, asset, source_size_px, crop))
    }

    /// Construct a rectangle.
    #[must_use]
    pub fn rect(id: impl Into<String>, rect: Rect) -> Self {
        Object::Rect(ShapeObject::new(id, rect))
    }

    /// Construct an ellipse.
    #[must_use]
    pub fn ellipse(id: impl Into<String>, rect: Rect) -> Self {
        Object::Ellipse(ShapeObject::new(id, rect))
    }
}

/// Axis-aligned bounds of any object (rotated boxes use their rotated bounds).
#[must_use]
pub fn object_bounds(obj: &Object) -> Rect {
    match obj {
        Object::TextBox(o) => rotated_bounds(&o.geometry.rect, o.geometry.rotation),
        Object::EquationBlock(o) => rotated_bounds(&o.geometry.rect, o.geometry.rotation),
        Object::Image(o) => rotated_bounds(&o.geometry.rect, o.geometry.rotation),
        Object::Rect(o) | Object::Ellipse(o) => {
            rotated_bounds(&o.geometry.rect, o.geometry.rotation)
        }
        Object::Line(o) | Object::Arrow(o) => o.bounds(),
        Object::Stroke(o) => o.bounds(),
    }
}

/// Clone an object with a fresh identifier.
#[must_use]
pub fn clone_with_new_id(obj: &Object) -> Object {
    let mut clone = obj.clone();
    clone.set_id(new_id());
    clone
}

/// Page background description.
#[derive(Clone, Debug, PartialEq)]
pub struct PageBackground {
    /// Background kind (`blank` or `pdf`).
    pub kind: String,
    /// PDF asset id for `pdf` backgrounds.
    pub asset: Option<String>,
    /// Zero-based source page index.
    pub source_page: i64,
    /// Normalised source page rotation.
    pub page_rotation: i64,
}

impl Default for PageBackground {
    fn default() -> Self {
        Self {
            kind: "blank".to_string(),
            asset: None,
            source_page: 0,
            page_rotation: 0,
        }
    }
}

impl PageBackground {
    /// Validate the background.
    pub fn validate(&self) -> Result<(), ModelError> {
        choice(&self.kind, &BACKGROUND_KINDS, "background kind")?;
        if self.kind == "pdf" {
            match &self.asset {
                Some(asset) if !asset.trim().is_empty() => {}
                _ => return Err(ModelError::new("PDF background requires an asset")),
            }
            if self.source_page < 0 {
                return Err(ModelError::new("PDF background source_page must be >= 0"));
            }
            if !ROTATIONS.contains(&self.page_rotation) {
                return Err(ModelError::new(format!(
                    "PDF background rotation must be one of {ROTATIONS:?}"
                )));
            }
        } else {
            if self.asset.is_some() {
                return Err(ModelError::new(
                    "blank background must not reference an asset",
                ));
            }
            if self.source_page != 0 || self.page_rotation != 0 {
                return Err(ModelError::new(
                    "blank background must not carry PDF page metadata",
                ));
            }
        }
        Ok(())
    }
}

/// A document page.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    /// Persistent identifier.
    pub id: String,
    /// Page size in millimetres.
    pub size_mm: (f64, f64),
    /// Background description.
    pub background: PageBackground,
    /// Objects in z-order (bottom to top).
    pub objects: Vec<Object>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            id: new_id(),
            size_mm: (210.0, 297.0),
            background: PageBackground::default(),
            objects: Vec::new(),
        }
    }
}

impl Page {
    /// Construct a page with a fresh id.
    #[must_use]
    pub fn new(size_mm: (f64, f64)) -> Self {
        Self {
            size_mm,
            ..Self::default()
        }
    }

    /// Construct a page with an explicit identifier.
    #[must_use]
    pub fn with_id(id: impl Into<String>, size_mm: (f64, f64)) -> Self {
        Self {
            id: id.into(),
            size_mm,
            background: PageBackground::default(),
            objects: Vec::new(),
        }
    }

    /// Page size in points.
    #[must_use]
    pub fn size_pt(&self) -> (f64, f64) {
        (mm_to_pt(self.size_mm.0), mm_to_pt(self.size_mm.1))
    }

    /// Validate the page.
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.id.trim().is_empty() {
            return Err(ModelError::new("page id must be a non-empty string"));
        }
        if !self.size_mm.0.is_finite()
            || !self.size_mm.1.is_finite()
            || self.size_mm.0 <= 0.0
            || self.size_mm.1 <= 0.0
        {
            return Err(ModelError::new(format!(
                "page {}.size_mm must be two positive numbers",
                self.id
            )));
        }
        self.background.validate()?;
        let mut seen = HashSet::new();
        for obj in &self.objects {
            obj.validate()?;
            if !seen.insert(obj.id().to_string()) {
                return Err(ModelError::new(format!(
                    "page {} has duplicate object id {}",
                    self.id,
                    obj.id()
                )));
            }
        }
        Ok(())
    }

    /// Index of an object by id.
    pub fn object_index(&self, object_id: &str) -> Result<usize, ModelError> {
        self.objects
            .iter()
            .position(|obj| obj.id() == object_id)
            .ok_or_else(|| {
                ModelError::new(format!("object {object_id} not found on page {}", self.id))
            })
    }
}

/// A document: an ordered list of pages plus their storage map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    /// Pages keyed by id.
    pub pages: BTreeMap<String, Page>,
    /// Page ids in display order.
    pub page_order: Vec<String>,
}

impl Document {
    /// Construct a document with one blank A4 page (or a custom size).
    #[must_use]
    pub fn with_blank_page(size_mm: (f64, f64)) -> Self {
        let page = Page::new(size_mm);
        let mut pages = BTreeMap::new();
        pages.insert(page.id.clone(), page.clone());
        Self {
            pages,
            page_order: vec![page.id],
        }
    }

    /// Look up a page.
    pub fn page(&self, page_id: &str) -> Result<&Page, ModelError> {
        self.pages
            .get(page_id)
            .ok_or_else(|| ModelError::new(format!("unknown page {page_id}")))
    }

    /// Mutable page lookup.
    pub fn page_mut(&mut self, page_id: &str) -> Result<&mut Page, ModelError> {
        self.pages
            .get_mut(page_id)
            .ok_or_else(|| ModelError::new(format!("unknown page {page_id}")))
    }

    /// Pages in display order.
    pub fn ordered_pages(&self) -> Result<Vec<&Page>, ModelError> {
        self.page_order
            .iter()
            .map(|page_id| self.page(page_id))
            .collect()
    }

    /// Find an object anywhere in the document.
    #[must_use]
    pub fn find_object(&self, object_id: &str) -> Option<(&Page, &Object, usize)> {
        for page in self.pages.values() {
            if let Some((index, obj)) = page
                .objects
                .iter()
                .enumerate()
                .find(|(_, obj)| obj.id() == object_id)
            {
                return Some((page, obj, index));
            }
        }
        None
    }

    fn find_location(&self, object_id: &str) -> Option<(String, usize)> {
        for page in self.pages.values() {
            if let Some(index) = page.objects.iter().position(|obj| obj.id() == object_id) {
                return Some((page.id.clone(), index));
            }
        }
        None
    }

    /// All objects in page order and z-order.
    pub fn all_objects(&self) -> Result<Vec<&Object>, ModelError> {
        let mut result = Vec::new();
        for page in self.ordered_pages()? {
            result.extend(page.objects.iter());
        }
        Ok(result)
    }

    /// Insert a page at an optional index.
    pub fn insert_page(&mut self, page: Page, index: Option<usize>) -> Result<(), ModelError> {
        if self.pages.contains_key(&page.id) {
            return Err(ModelError::new(format!("duplicate page id {}", page.id)));
        }
        let position = index.unwrap_or(self.page_order.len());
        if position > self.page_order.len() {
            return Err(ModelError::new(format!(
                "page index {position} out of range"
            )));
        }
        let page_id = page.id.clone();
        self.pages.insert(page_id.clone(), page);
        self.page_order.insert(position, page_id);
        Ok(())
    }

    /// Remove a page, returning it.
    pub fn remove_page(&mut self, page_id: &str) -> Result<Page, ModelError> {
        if self.page_order.len() <= 1 {
            return Err(ModelError::new("cannot remove the last page"));
        }
        let position = self
            .page_order
            .iter()
            .position(|id| id == page_id)
            .ok_or_else(|| ModelError::new(format!("unknown page {page_id}")))?;
        let page = self
            .pages
            .remove(page_id)
            .ok_or_else(|| ModelError::new(format!("unknown page {page_id}")))?;
        self.page_order.remove(position);
        Ok(page)
    }

    /// Replace a page while keeping its position.
    pub fn replace_page(&mut self, page_id: &str, page: Page) -> Result<(), ModelError> {
        if page.id != page_id {
            return Err(ModelError::new("replace_page id mismatch"));
        }
        if !self.pages.contains_key(page_id) {
            return Err(ModelError::new(format!("unknown page {page_id}")));
        }
        self.pages.insert(page_id.to_string(), page);
        Ok(())
    }

    /// Move a page to a new index.
    pub fn move_page(&mut self, page_id: &str, new_index: usize) -> Result<(), ModelError> {
        if !self.pages.contains_key(page_id) {
            return Err(ModelError::new(format!("unknown page {page_id}")));
        }
        if new_index >= self.page_order.len() {
            return Err(ModelError::new(format!(
                "page index {new_index} out of range"
            )));
        }
        let position = self
            .page_order
            .iter()
            .position(|id| id == page_id)
            .ok_or_else(|| ModelError::new(format!("unknown page {page_id}")))?;
        self.page_order.remove(position);
        self.page_order.insert(new_index, page_id.to_string());
        Ok(())
    }

    /// Add an object to a page at an optional index.
    pub fn add_object(
        &mut self,
        page_id: &str,
        obj: Object,
        index: Option<usize>,
    ) -> Result<(), ModelError> {
        if self.find_object(obj.id()).is_some() {
            return Err(ModelError::new(format!("duplicate object id {}", obj.id())));
        }
        obj.validate()?;
        let page = self.page_mut(page_id)?;
        let position = index.unwrap_or(page.objects.len());
        if position > page.objects.len() {
            return Err(ModelError::new(format!(
                "object index {position} out of range"
            )));
        }
        page.objects.insert(position, obj);
        Ok(())
    }

    /// Remove an object, returning `(page_id, object, index)`.
    pub fn remove_object(
        &mut self,
        object_id: &str,
    ) -> Result<(String, Object, usize), ModelError> {
        let (page_id, index) = self
            .find_location(object_id)
            .ok_or_else(|| ModelError::new(format!("unknown object {object_id}")))?;
        let page = self
            .pages
            .get_mut(&page_id)
            .ok_or_else(|| ModelError::new(format!("unknown page {page_id}")))?;
        let obj = page.objects.remove(index);
        Ok((page_id, obj, index))
    }

    /// Replace an object by id.
    pub fn replace_object(&mut self, object_id: &str, obj: Object) -> Result<(), ModelError> {
        if obj.id() != object_id {
            return Err(ModelError::new("replace_object id mismatch"));
        }
        let (page_id, index) = self
            .find_location(object_id)
            .ok_or_else(|| ModelError::new(format!("unknown object {object_id}")))?;
        obj.validate()?;
        let page = self
            .pages
            .get_mut(&page_id)
            .ok_or_else(|| ModelError::new(format!("unknown page {page_id}")))?;
        page.objects[index] = obj;
        Ok(())
    }

    /// Deep-clone a page (fresh page and object ids).
    pub fn duplicate_page(&self, page_id: &str) -> Result<Page, ModelError> {
        let source = self.page(page_id)?;
        Ok(Page {
            id: new_id(),
            size_mm: source.size_mm,
            background: source.background.clone(),
            objects: source.objects.iter().map(clone_with_new_id).collect(),
        })
    }

    /// Validate the whole document.
    pub fn validate(&self, asset_ids: Option<&HashSet<String>>) -> Result<(), ModelError> {
        let order_set: HashSet<&String> = self.page_order.iter().collect();
        if order_set.len() != self.page_order.len() {
            return Err(ModelError::new("page_order contains duplicates"));
        }
        let page_set: HashSet<&String> = self.pages.keys().collect();
        if order_set != page_set {
            return Err(ModelError::new("page_order and pages disagree"));
        }
        let mut seen_objects = HashSet::new();
        for page_id in &self.page_order {
            let page = self.page(page_id)?;
            page.validate()?;
            if let Some(asset_ids) = asset_ids {
                if page.background.kind == "pdf" {
                    if let Some(asset) = &page.background.asset {
                        if !asset_ids.contains(asset) {
                            return Err(ModelError::new(format!(
                                "page {} references missing PDF asset {asset}",
                                page.id
                            )));
                        }
                    }
                }
            }
            for obj in &page.objects {
                if !seen_objects.insert(obj.id().to_string()) {
                    return Err(ModelError::new(format!(
                        "duplicate object id across pages: {}",
                        obj.id()
                    )));
                }
                if let Some(asset_ids) = asset_ids {
                    if let Object::Image(image) = obj {
                        if !asset_ids.contains(&image.asset) {
                            return Err(ModelError::new(format!(
                                "image {} references missing asset {}",
                                image.id, image.asset
                            )));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Round a page size in millimetres to persisted precision.
#[must_use]
pub fn rounded_page_size_mm(size_mm: (f64, f64)) -> (f64, f64) {
    (round_geometry(size_mm.0), round_geometry(size_mm.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_size_conversion() {
        let page = Page::default();
        let (width, height) = page.size_pt();
        assert!((width - 595.2756).abs() <= 1e-4);
        assert!((height - 841.8898).abs() <= 1e-4);
    }

    #[test]
    fn duplicate_page_creates_new_ids() {
        let page = Page {
            id: "p".to_string(),
            objects: vec![Object::rect("r", Rect::new(0.0, 0.0, 10.0, 10.0))],
            ..Page::default()
        };
        let document = Document {
            pages: BTreeMap::from([(page.id.clone(), page)]),
            page_order: vec!["p".to_string()],
        };
        let clone = document.duplicate_page("p").unwrap();
        assert_ne!(clone.id, "p");
        assert_ne!(clone.objects[0].id(), "r");
    }

    #[test]
    fn duplicate_object_ids_rejected() {
        let page = Page {
            id: "p".to_string(),
            objects: vec![
                Object::rect("dup", Rect::new(0.0, 0.0, 1.0, 1.0)),
                Object::rect("dup", Rect::new(0.0, 0.0, 1.0, 1.0)),
            ],
            ..Page::default()
        };
        assert!(page.validate().is_err());
        let document = Document {
            pages: BTreeMap::from([(page.id.clone(), page)]),
            page_order: vec!["p".to_string()],
        };
        assert!(document.validate(None).is_err());
    }

    #[test]
    fn pdf_background_asset_checked_even_without_objects() {
        let page = Page {
            id: "pdf-page".to_string(),
            size_mm: (210.0, 297.0),
            background: PageBackground {
                kind: "pdf".to_string(),
                asset: Some("a".repeat(64)),
                source_page: 0,
                page_rotation: 0,
            },
            objects: Vec::new(),
        };
        let document = Document {
            pages: BTreeMap::from([(page.id.clone(), page)]),
            page_order: vec!["pdf-page".to_string()],
        };
        assert!(document.validate(None).is_ok());
        assert!(document.validate(Some(&HashSet::new())).is_err());
        assert!(document
            .validate(Some(&HashSet::from(["a".repeat(64)])))
            .is_ok());
    }

    #[test]
    fn background_validation() {
        assert!(PageBackground::default().validate().is_ok());
        assert!(PageBackground {
            kind: "pdf".to_string(),
            asset: Some("a".repeat(64)),
            source_page: 0,
            page_rotation: 90,
        }
        .validate()
        .is_ok());
        assert!(PageBackground {
            kind: "pdf".to_string(),
            asset: None,
            ..PageBackground::default()
        }
        .validate()
        .is_err());
        assert!(PageBackground {
            kind: "blank".to_string(),
            asset: Some("a".repeat(64)),
            ..PageBackground::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn numbering_labels() {
        let numbering = EquationNumbering {
            enabled: true,
            start: 3,
            format: "({n})".to_string(),
        };
        assert_eq!(numbering.label(0), "(3)");
        assert_eq!(numbering.label(2), "(5)");
        assert!(EquationNumbering {
            format: "(x)".to_string(),
            ..EquationNumbering::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn object_lookup_and_replace() {
        let page = Page {
            id: "p".to_string(),
            objects: vec![
                Object::rect("r", Rect::new(0.0, 0.0, 10.0, 10.0)),
                Object::Line(LineObject::new_line(
                    "l",
                    Point::new(0.0, 0.0),
                    Point::new(1.0, 1.0),
                )),
            ],
            ..Page::default()
        };
        let mut document = Document {
            pages: BTreeMap::from([(page.id.clone(), page)]),
            page_order: vec!["p".to_string()],
        };
        let (_, obj, _) = document.find_object("r").unwrap();
        let replacement = Object::ellipse("r", obj.bounds());
        document.replace_object("r", replacement).unwrap();
        assert!(matches!(
            document.find_object("r").unwrap().1,
            Object::Ellipse(_)
        ));
    }
}
