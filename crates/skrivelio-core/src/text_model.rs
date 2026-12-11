//! Canonical rich-text model (persisted).
//!
//! A text box stores blocks of runs. A run is either text or an inline math expression whose LaTeX
//! source is authoritative. Styles are sparse deltas; an absent key means "inherit from the box's
//! default style".

use crate::units::round_geometry;
use serde_json::{Map, Number, Value};
use thiserror::Error;

/// Supported paragraph alignments.
pub const ALIGNMENTS: [&str; 4] = ["left", "center", "right", "justify"];
/// Supported baseline shifts.
pub const BASELINES: [&str; 3] = ["normal", "sub", "sup"];

/// Invalid text-model data.
#[derive(Debug, Error, Clone, PartialEq)]
#[error("{0}")]
pub struct TextModelError(pub String);

impl TextModelError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Normalise a `#rrggbb` colour to lowercase.
pub fn normalize_color(value: &str) -> Result<String, TextModelError> {
    let bytes = value.as_bytes();
    let valid =
        bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit);
    if !valid {
        return Err(TextModelError::new(format!(
            "invalid colour {value:?}; expected #rrggbb"
        )));
    }
    Ok(value.to_ascii_lowercase())
}

/// Sparse per-run style overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunStyle {
    /// Font family override.
    pub family: Option<String>,
    /// Font size override in points.
    pub size_pt: Option<f64>,
    /// Bold override.
    pub bold: Option<bool>,
    /// Italic override.
    pub italic: Option<bool>,
    /// Underline override.
    pub underline: Option<bool>,
    /// Text colour override (`#rrggbb`).
    pub color: Option<String>,
    /// Baseline shift (`normal`, `sub`, `sup`).
    pub baseline: Option<String>,
}

impl RunStyle {
    /// Validate the style.
    pub fn validate(&self) -> Result<(), TextModelError> {
        if let Some(family) = &self.family {
            if family.trim().is_empty() {
                return Err(TextModelError::new("style.family must not be empty"));
            }
        }
        if let Some(size) = self.size_pt {
            if !size.is_finite() || size <= 0.0 {
                return Err(TextModelError::new(format!(
                    "style.size must be > 0, got {size:?}"
                )));
            }
        }
        if let Some(color) = &self.color {
            normalize_color(color)?;
        }
        if let Some(baseline) = &self.baseline {
            if !BASELINES.contains(&baseline.as_str()) {
                return Err(TextModelError::new(format!(
                    "style.baseline must be one of {BASELINES:?}, got {baseline:?}"
                )));
            }
        }
        Ok(())
    }
}

/// A literal text run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextRun {
    /// Run text.
    pub text: String,
    /// Style overrides.
    pub style: RunStyle,
}

impl TextRun {
    /// Construct a run.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: RunStyle::default(),
        }
    }

    /// Validate the run.
    pub fn validate(&self) -> Result<(), TextModelError> {
        self.style.validate()
    }
}

/// An inline math run; `tex` is the authoritative source.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MathRun {
    /// LaTeX source.
    pub tex: String,
    /// Whether the expression should be laid out as display math.
    pub display: bool,
    /// Style overrides.
    pub style: RunStyle,
}

impl MathRun {
    /// Construct a math run.
    #[must_use]
    pub fn new(tex: impl Into<String>) -> Self {
        Self {
            tex: tex.into(),
            display: false,
            style: RunStyle::default(),
        }
    }

    /// Validate the run.
    pub fn validate(&self) -> Result<(), TextModelError> {
        if self.tex.trim().is_empty() {
            return Err(TextModelError::new(
                "math run source must be a non-empty string",
            ));
        }
        self.style.validate()
    }
}

/// A text or inline-math run.
#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    /// Literal text.
    Text(TextRun),
    /// Inline math.
    Math(MathRun),
}

impl Run {
    /// The run's style overrides.
    #[must_use]
    pub fn style(&self) -> &RunStyle {
        match self {
            Run::Text(run) => &run.style,
            Run::Math(run) => &run.style,
        }
    }

    /// Mutable access to the run's style overrides.
    #[must_use]
    pub fn style_mut(&mut self) -> &mut RunStyle {
        match self {
            Run::Text(run) => &mut run.style,
            Run::Math(run) => &mut run.style,
        }
    }

    /// Validate the run.
    pub fn validate(&self) -> Result<(), TextModelError> {
        match self {
            Run::Text(run) => run.validate(),
            Run::Math(run) => run.validate(),
        }
    }
}

/// A paragraph of runs.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBlock {
    /// Runs in reading order.
    pub runs: Vec<Run>,
    /// Paragraph alignment.
    pub align: String,
    /// Line-height multiplier.
    pub line_spacing: f64,
}

impl Default for TextBlock {
    fn default() -> Self {
        Self {
            runs: Vec::new(),
            align: "left".to_string(),
            line_spacing: 1.15,
        }
    }
}

impl TextBlock {
    /// Validate the block.
    pub fn validate(&self) -> Result<(), TextModelError> {
        if !ALIGNMENTS.contains(&self.align.as_str()) {
            return Err(TextModelError::new(format!(
                "block align must be one of {ALIGNMENTS:?}, got {:?}",
                self.align
            )));
        }
        if !(0.5..=4.0).contains(&self.line_spacing) {
            return Err(TextModelError::new(format!(
                "line_spacing out of range: {:?}",
                self.line_spacing
            )));
        }
        for run in &self.runs {
            run.validate()?;
        }
        Ok(())
    }

    /// Plain text with math source wrapped in `$...$`.
    #[must_use]
    pub fn plain_text(&self) -> String {
        let mut chunks = String::new();
        for run in &self.runs {
            match run {
                Run::Text(text) => chunks.push_str(&text.text),
                Run::Math(math) => {
                    chunks.push('$');
                    chunks.push_str(&math.tex);
                    chunks.push('$');
                }
            }
        }
        chunks
    }
}

/// Canonical text-box content.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBoxContent {
    /// Blocks in reading order.
    pub blocks: Vec<TextBlock>,
    /// Default style inherited by runs.
    pub default_style: RunStyle,
    /// Inner padding in points.
    pub padding_pt: f64,
}

impl Default for TextBoxContent {
    fn default() -> Self {
        Self {
            blocks: Vec::new(),
            default_style: RunStyle::default(),
            padding_pt: 4.0,
        }
    }
}

impl TextBoxContent {
    /// Validate the content.
    pub fn validate(&self) -> Result<(), TextModelError> {
        self.default_style.validate()?;
        if !self.padding_pt.is_finite() || self.padding_pt < 0.0 {
            return Err(TextModelError::new(format!(
                "padding must be >= 0, got {:?}",
                self.padding_pt
            )));
        }
        for block in &self.blocks {
            block.validate()?;
        }
        Ok(())
    }

    /// Plain text of all blocks joined by newlines.
    #[must_use]
    pub fn plain_text(&self) -> String {
        self.blocks
            .iter()
            .map(TextBlock::plain_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Convenience for tests and simple creation: one block, one text run.
    #[must_use]
    pub fn with_text(&self, text: impl Into<String>) -> Self {
        Self {
            blocks: vec![TextBlock {
                runs: vec![Run::Text(TextRun::new(text))],
                ..TextBlock::default()
            }],
            default_style: self.default_style.clone(),
            padding_pt: self.padding_pt,
        }
    }
}

/// Sparse dict, rounded floats, stable key order handled by JSON sorting.
#[must_use]
pub fn canonical_style(style: &RunStyle) -> Map<String, Value> {
    let mut data = Map::new();
    if let Some(family) = &style.family {
        data.insert("family".to_string(), Value::String(family.clone()));
    }
    if let Some(size) = style.size_pt {
        if let Some(number) = Number::from_f64(round_geometry(size)) {
            data.insert("size".to_string(), Value::Number(number));
        }
    }
    if let Some(value) = style.bold {
        data.insert("bold".to_string(), Value::Bool(value));
    }
    if let Some(value) = style.italic {
        data.insert("italic".to_string(), Value::Bool(value));
    }
    if let Some(value) = style.underline {
        data.insert("underline".to_string(), Value::Bool(value));
    }
    if let Some(color) = &style.color {
        if let Ok(color) = normalize_color(color) {
            data.insert("color".to_string(), Value::String(color));
        }
    }
    if let Some(baseline) = &style.baseline {
        data.insert("baseline".to_string(), Value::String(baseline.clone()));
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_defaults_are_sparse() {
        assert!(canonical_style(&RunStyle::default()).is_empty());
        let style = RunStyle {
            bold: Some(true),
            size_pt: Some(12.00004),
            color: Some("#AABBCC".to_string()),
            ..RunStyle::default()
        };
        let data = canonical_style(&style);
        assert_eq!(data.get("bold"), Some(&Value::Bool(true)));
        assert_eq!(data.get("size"), Some(&Value::from(12.0)));
        assert_eq!(
            data.get("color"),
            Some(&Value::String("#aabbcc".to_string()))
        );
    }

    #[test]
    fn style_validation() {
        assert!(RunStyle {
            size_pt: Some(0.0),
            ..RunStyle::default()
        }
        .validate()
        .is_err());
        assert!(RunStyle {
            baseline: Some("raised".to_string()),
            ..RunStyle::default()
        }
        .validate()
        .is_err());
        assert!(RunStyle {
            color: Some("red".to_string()),
            ..RunStyle::default()
        }
        .validate()
        .is_err());
        assert!(RunStyle {
            family: Some("  ".to_string()),
            ..RunStyle::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn color_normalization() {
        assert_eq!(normalize_color("#AABBCC").unwrap(), "#aabbcc");
        assert!(normalize_color("#abc").is_err());
    }

    #[test]
    fn block_validation_and_plain_text() {
        assert!(TextBlock {
            runs: vec![Run::Text(TextRun::new("x"))],
            align: "middle".to_string(),
            ..TextBlock::default()
        }
        .validate()
        .is_err());
        assert!(TextBlock {
            runs: vec![Run::Text(TextRun::new("x"))],
            line_spacing: 0.1,
            ..TextBlock::default()
        }
        .validate()
        .is_err());
        assert!(MathRun::new("").validate().is_err());

        let block = TextBlock {
            runs: vec![
                Run::Text(TextRun::new("Summe ")),
                Run::Math(MathRun::new(r"\sum M=0")),
                Run::Text(TextRun::new(" gilt")),
            ],
            ..TextBlock::default()
        };
        assert_eq!(block.plain_text(), r"Summe $\sum M=0$ gilt");
    }

    #[test]
    fn content_with_text_and_padding() {
        let content = TextBoxContent::default().with_text("Hallo Welt");
        assert_eq!(content.plain_text(), "Hallo Welt");
        assert!(TextBoxContent {
            padding_pt: -1.0,
            ..TextBoxContent::default()
        }
        .validate()
        .is_err());
    }
}
