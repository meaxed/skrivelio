//! Canonical JSON serialization and schema migration.
//!
//! Rules:
//! - every persisted float is rounded to 1e-4 ([`round_geometry`]), so save → load → save is
//!   byte-stable;
//! - JSON is emitted with sorted keys and no insignificant whitespace ([`canonical_json`]);
//! - unknown fields/types/versions are rejected rather than silently ignored;
//! - `schema_version` lives in the document payload and is migrated on load.

use crate::geometry::{Point, Rect};
use crate::model::{
    Document, EquationBlockObject, EquationNumbering, EquationRow, ImageObject, LineObject,
    ModelError, Object, Page, PageBackground, ShapeObject, StrokeObject, TextBoxObject,
};
use crate::text_model::{
    canonical_style, MathRun, Run, RunStyle, TextBlock, TextBoxContent, TextRun,
};
use crate::units::{pt_to_mm, round_geometry};
use serde_json::{Map, Number, Value};
use std::collections::BTreeMap;
use thiserror::Error;

/// Current persisted schema version.
pub const CURRENT_SCHEMA_VERSION: i64 = 1;

const BOX_TYPES: [&str; 5] = ["textbox", "equation_block", "image", "rect", "ellipse"];
const LINE_TYPES: [&str; 2] = ["line", "arrow"];
const ALL_TYPES: [&str; 8] = [
    "textbox",
    "equation_block",
    "image",
    "rect",
    "ellipse",
    "line",
    "arrow",
    "stroke",
];

/// Malformed or unsupported serialized data.
#[derive(Debug, Error, Clone, PartialEq)]
#[error("{0}")]
pub struct SerializationError(pub String);

impl SerializationError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

// --- helpers -------------------------------------------------------------------------

fn number_value(value: f64, label: &str) -> Result<Value, SerializationError> {
    let rounded = round_geometry(value);
    if !rounded.is_finite() {
        return Err(SerializationError::new(format!("{label} must be finite")));
    }
    Number::from_f64(rounded)
        .map(Value::Number)
        .ok_or_else(|| SerializationError::new(format!("{label} cannot be serialized")))
}

fn number(value: &Value, label: &str) -> Result<f64, SerializationError> {
    if let Value::Number(number) = value {
        if let Some(result) = number.as_f64() {
            if result.is_finite() {
                return Ok(result);
            }
        }
    }
    Err(SerializationError::new(format!("{label} must be a number")))
}

fn integer(value: &Value, label: &str) -> Result<i64, SerializationError> {
    if let Value::Number(number) = value {
        if let Some(result) = number.as_i64() {
            return Ok(result);
        }
    }
    Err(SerializationError::new(format!(
        "{label} must be an integer"
    )))
}

fn optional_bool(value: Option<&Value>, label: &str) -> Result<Option<bool>, SerializationError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        _ => Err(SerializationError::new(format!(
            "{label} must be a boolean"
        ))),
    }
}

fn color(value: &Value, label: &str) -> Result<String, SerializationError> {
    let text = value
        .as_str()
        .ok_or_else(|| SerializationError::new(format!("{label} must be a string")))?;
    crate::text_model::normalize_color(text)
        .map_err(|error| SerializationError::new(format!("{label}: {error}")))
}

fn as_object<'a>(
    value: &'a Value,
    label: &str,
) -> Result<&'a Map<String, Value>, SerializationError> {
    value
        .as_object()
        .ok_or_else(|| SerializationError::new(format!("{label} must be an object")))
}

fn expect_keys(
    data: &Map<String, Value>,
    allowed: &[&str],
    label: &str,
) -> Result<(), SerializationError> {
    let unknown: Vec<&str> = data
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    if unknown.is_empty() {
        Ok(())
    } else {
        let mut sorted = unknown;
        sorted.sort_unstable();
        Err(SerializationError::new(format!(
            "{label} has unknown keys: {sorted:?}"
        )))
    }
}

fn required_string(
    data: &Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<String, SerializationError> {
    data.get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| SerializationError::new(format!("{label} must be a string")))
}

fn optional_string(
    data: &Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<Option<String>, SerializationError> {
    match data.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(SerializationError::new(format!("{label} must be a string"))),
    }
}

fn number_or(
    data: &Map<String, Value>,
    key: &str,
    default: f64,
    label: &str,
) -> Result<f64, SerializationError> {
    match data.get(key) {
        None => Ok(default),
        Some(value) => number(value, label),
    }
}

fn opt_number(
    data: &Map<String, Value>,
    key: &str,
    label: &str,
) -> Result<Option<f64>, SerializationError> {
    match data.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => number(value, label).map(Some),
    }
}

fn round_value(value: f64) -> Value {
    Number::from_f64(round_geometry(value))
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

// --- text ----------------------------------------------------------------------------

/// Serialize a sparse run style.
pub fn style_to_dict(style: &RunStyle) -> Result<Value, SerializationError> {
    if let Some(size) = style.size_pt {
        if !size.is_finite() {
            return Err(SerializationError::new("style.size must be finite"));
        }
    }
    Ok(Value::Object(canonical_style(style)))
}

/// Parse a run style; `None` and `null` yield the default style.
pub fn style_from_dict(data: Option<&Value>, label: &str) -> Result<RunStyle, SerializationError> {
    let Some(data) = data else {
        return Ok(RunStyle::default());
    };
    if data.is_null() {
        return Ok(RunStyle::default());
    }
    let data = as_object(data, label)?;
    expect_keys(
        data,
        &[
            "family",
            "size",
            "bold",
            "italic",
            "underline",
            "color",
            "baseline",
        ],
        label,
    )?;
    Ok(RunStyle {
        family: optional_string(data, "family", &format!("{label}.family"))?,
        size_pt: opt_number(data, "size", &format!("{label}.size"))?,
        bold: optional_bool(data.get("bold"), &format!("{label}.bold"))?,
        italic: optional_bool(data.get("italic"), &format!("{label}.italic"))?,
        underline: optional_bool(data.get("underline"), &format!("{label}.underline"))?,
        color: match data.get("color") {
            None | Some(Value::Null) => None,
            Some(value) => Some(color(value, &format!("{label}.color"))?),
        },
        baseline: optional_string(data, "baseline", &format!("{label}.baseline"))?,
    })
}

/// Serialize a run.
pub fn run_to_dict(run: &Run) -> Result<Value, SerializationError> {
    let mut data = Map::new();
    match run {
        Run::Text(text) => {
            data.insert("kind".to_string(), Value::String("text".to_string()));
            data.insert("text".to_string(), Value::String(text.text.clone()));
            data.insert("style".to_string(), style_to_dict(&text.style)?);
        }
        Run::Math(math) => {
            data.insert("kind".to_string(), Value::String("math".to_string()));
            data.insert("tex".to_string(), Value::String(math.tex.clone()));
            data.insert("display".to_string(), Value::Bool(math.display));
            data.insert("style".to_string(), style_to_dict(&math.style)?);
        }
    }
    Ok(Value::Object(data))
}

/// Parse a run.
pub fn run_from_dict(data: &Value, label: &str) -> Result<Run, SerializationError> {
    let object = as_object(data, label)?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| SerializationError::new(format!("{label}.kind must be 'text' or 'math'")))?;
    let style = style_from_dict(object.get("style"), &format!("{label}.style"))?;
    match kind {
        "text" => {
            expect_keys(object, &["kind", "text", "style"], label)?;
            let text = required_string(object, "text", &format!("{label}.text"))?;
            Ok(Run::Text(TextRun { text, style }))
        }
        "math" => {
            expect_keys(object, &["kind", "tex", "display", "style"], label)?;
            let tex = required_string(object, "tex", &format!("{label}.tex"))?;
            if tex.trim().is_empty() {
                return Err(SerializationError::new(format!(
                    "{label}.tex must be a non-empty string"
                )));
            }
            let display = match object.get("display") {
                None => false,
                Some(Value::Bool(value)) => *value,
                Some(_) => {
                    return Err(SerializationError::new(format!(
                        "{label}.display must be a boolean"
                    )))
                }
            };
            Ok(Run::Math(MathRun {
                tex,
                display,
                style,
            }))
        }
        _ => Err(SerializationError::new(format!(
            "{label}.kind must be 'text' or 'math', got {kind:?}"
        ))),
    }
}

/// Serialize a text block.
pub fn block_to_dict(block: &TextBlock) -> Result<Value, SerializationError> {
    let runs = block
        .runs
        .iter()
        .map(run_to_dict)
        .collect::<Result<Vec<_>, _>>()?;
    let mut data = Map::new();
    data.insert("runs".to_string(), Value::Array(runs));
    data.insert("align".to_string(), Value::String(block.align.clone()));
    data.insert(
        "line_spacing".to_string(),
        number_value(block.line_spacing, "block.line_spacing")?,
    );
    Ok(Value::Object(data))
}

/// Parse a text block.
pub fn block_from_dict(data: &Value, label: &str) -> Result<TextBlock, SerializationError> {
    let object = as_object(data, label)?;
    expect_keys(object, &["runs", "align", "line_spacing"], label)?;
    let runs = match object.get("runs") {
        None => Vec::new(),
        Some(Value::Array(runs)) => runs
            .iter()
            .enumerate()
            .map(|(index, run)| run_from_dict(run, &format!("{label}.runs[{index}]")))
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => {
            return Err(SerializationError::new(format!(
                "{label}.runs must be a list"
            )))
        }
    };
    let align = match object.get("align") {
        None => "left".to_string(),
        Some(value) => value
            .as_str()
            .map(ToString::to_string)
            .ok_or_else(|| SerializationError::new(format!("{label}.align must be a string")))?,
    };
    Ok(TextBlock {
        runs,
        align,
        line_spacing: number_or(
            object,
            "line_spacing",
            1.15,
            &format!("{label}.line_spacing"),
        )?,
    })
}

/// Serialize text-box content.
pub fn content_to_dict(content: &TextBoxContent) -> Result<Value, SerializationError> {
    let blocks = content
        .blocks
        .iter()
        .map(block_to_dict)
        .collect::<Result<Vec<_>, _>>()?;
    let mut data = Map::new();
    data.insert("blocks".to_string(), Value::Array(blocks));
    data.insert(
        "default_style".to_string(),
        style_to_dict(&content.default_style)?,
    );
    data.insert(
        "padding".to_string(),
        number_value(content.padding_pt, "content.padding")?,
    );
    Ok(Value::Object(data))
}

/// Parse text-box content.
pub fn content_from_dict(data: &Value, label: &str) -> Result<TextBoxContent, SerializationError> {
    let object = as_object(data, label)?;
    expect_keys(object, &["blocks", "default_style", "padding"], label)?;
    let blocks = match object.get("blocks") {
        None => Vec::new(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .enumerate()
            .map(|(index, block)| block_from_dict(block, &format!("{label}.blocks[{index}]")))
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => {
            return Err(SerializationError::new(format!(
                "{label}.blocks must be a list"
            )))
        }
    };
    Ok(TextBoxContent {
        blocks,
        default_style: style_from_dict(
            object.get("default_style"),
            &format!("{label}.default_style"),
        )?,
        padding_pt: number_or(object, "padding", 4.0, &format!("{label}.padding"))?,
    })
}

// --- objects -------------------------------------------------------------------------

fn point_to_list(point: Point) -> Result<Value, SerializationError> {
    Ok(Value::Array(vec![
        number_value(point.x, "point.x")?,
        number_value(point.y, "point.y")?,
    ]))
}

fn point_from_list(value: &Value, label: &str) -> Result<Point, SerializationError> {
    let array = value
        .as_array()
        .ok_or_else(|| SerializationError::new(format!("{label} must be [x, y]")))?;
    if array.len() != 2 {
        return Err(SerializationError::new(format!("{label} must be [x, y]")));
    }
    Ok(Point::new(
        number(&array[0], &format!("{label}[0]"))?,
        number(&array[1], &format!("{label}[1]"))?,
    ))
}

fn rect_to_list(rect: &Rect) -> Result<Value, SerializationError> {
    Ok(Value::Array(vec![
        number_value(rect.x, "rect.x")?,
        number_value(rect.y, "rect.y")?,
        number_value(rect.w, "rect.w")?,
        number_value(rect.h, "rect.h")?,
    ]))
}

fn rect_from_list(value: &Value, label: &str) -> Result<Rect, SerializationError> {
    let array = value
        .as_array()
        .ok_or_else(|| SerializationError::new(format!("{label} must be [x, y, w, h]")))?;
    if array.len() != 4 {
        return Err(SerializationError::new(format!(
            "{label} must be [x, y, w, h]"
        )));
    }
    let x = number(&array[0], label)?;
    let y = number(&array[1], label)?;
    let w = number(&array[2], label)?;
    let h = number(&array[3], label)?;
    Rect::try_new(x, y, w, h).map_err(|error| SerializationError::new(format!("{label}: {error}")))
}

fn rows_from_value(
    value: Option<&Value>,
    label: &str,
) -> Result<Vec<EquationRow>, SerializationError> {
    let array = value
        .and_then(Value::as_array)
        .ok_or_else(|| SerializationError::new(format!("{label} must be a non-empty list")))?;
    if array.is_empty() {
        return Err(SerializationError::new(format!(
            "{label} must be a non-empty list"
        )));
    }
    let mut rows = Vec::with_capacity(array.len());
    for (index, row) in array.iter().enumerate() {
        let row = as_object(row, &format!("{label}[{index}]"))?;
        expect_keys(row, &["cells", "tag"], &format!("{label}[{index}]"))?;
        let cells = row
            .get("cells")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                SerializationError::new(format!("{label}[{index}].cells must be a list of strings"))
            })?
            .iter()
            .map(|cell| {
                cell.as_str().map(ToString::to_string).ok_or_else(|| {
                    SerializationError::new(format!(
                        "{label}[{index}].cells must be a list of strings"
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let tag = match row.get("tag") {
            None => String::new(),
            Some(value) => value.as_str().map(ToString::to_string).ok_or_else(|| {
                SerializationError::new(format!("{label}[{index}].tag must be a string"))
            })?,
        };
        rows.push(EquationRow { cells, tag });
    }
    Ok(rows)
}

fn numbering_from_value(
    value: Option<&Value>,
    label: &str,
) -> Result<EquationNumbering, SerializationError> {
    let Some(value) = value else {
        return Ok(EquationNumbering::default());
    };
    if value.is_null() {
        return Ok(EquationNumbering::default());
    }
    let data = as_object(value, label)?;
    expect_keys(data, &["enabled", "start", "format"], label)?;
    let enabled = match data.get("enabled") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(SerializationError::new(format!(
                "{label}.enabled must be a boolean"
            )))
        }
    };
    let start = match data.get("start") {
        None => 1,
        Some(value) => integer(value, &format!("{label}.start"))?,
    };
    let format = match data.get("format") {
        None => "({n})".to_string(),
        Some(value) => value
            .as_str()
            .map(ToString::to_string)
            .ok_or_else(|| SerializationError::new(format!("{label}.format must be a string")))?,
    };
    Ok(EquationNumbering {
        enabled,
        start,
        format,
    })
}

/// Serialize one object.
pub fn object_to_dict(obj: &Object) -> Result<Value, SerializationError> {
    let mut data = Map::new();
    data.insert("id".to_string(), Value::String(obj.id().to_string()));
    data.insert(
        "type".to_string(),
        Value::String(obj.object_type().to_string()),
    );
    data.insert(
        "opacity".to_string(),
        number_value(obj.opacity(), "object.opacity")?,
    );
    match obj {
        Object::TextBox(o) => {
            data.insert("rect".to_string(), rect_to_list(&o.geometry.rect)?);
            data.insert(
                "rotation".to_string(),
                number_value(o.geometry.rotation, "object.rotation")?,
            );
            data.insert("props".to_string(), content_to_dict(&o.content)?);
        }
        Object::EquationBlock(o) => {
            data.insert("rect".to_string(), rect_to_list(&o.geometry.rect)?);
            data.insert(
                "rotation".to_string(),
                number_value(o.geometry.rotation, "object.rotation")?,
            );
            let rows = o
                .rows
                .iter()
                .map(|row| {
                    let mut row_data = Map::new();
                    row_data.insert(
                        "cells".to_string(),
                        Value::Array(
                            row.cells
                                .iter()
                                .map(|cell| Value::String(cell.clone()))
                                .collect(),
                        ),
                    );
                    row_data.insert("tag".to_string(), Value::String(row.tag.clone()));
                    Value::Object(row_data)
                })
                .collect();
            let mut props = Map::new();
            props.insert("rows".to_string(), Value::Array(rows));
            props.insert(
                "font_size".to_string(),
                number_value(o.font_size_pt, "equation.font_size")?,
            );
            props.insert(
                "text_family".to_string(),
                Value::String(o.text_family.clone()),
            );
            props.insert(
                "column_align".to_string(),
                Value::Array(
                    o.column_align
                        .iter()
                        .map(|align| Value::String(align.clone()))
                        .collect(),
                ),
            );
            let mut numbering = Map::new();
            numbering.insert("enabled".to_string(), Value::Bool(o.numbering.enabled));
            numbering.insert(
                "start".to_string(),
                Value::Number(Number::from(o.numbering.start)),
            );
            numbering.insert(
                "format".to_string(),
                Value::String(o.numbering.format.clone()),
            );
            props.insert("numbering".to_string(), Value::Object(numbering));
            data.insert("props".to_string(), Value::Object(props));
        }
        Object::Image(o) => {
            data.insert("rect".to_string(), rect_to_list(&o.geometry.rect)?);
            data.insert(
                "rotation".to_string(),
                number_value(o.geometry.rotation, "object.rotation")?,
            );
            let mut props = Map::new();
            props.insert("asset".to_string(), Value::String(o.asset.clone()));
            props.insert(
                "source_size".to_string(),
                Value::Array(vec![
                    Value::Number(Number::from(o.source_size_px.0)),
                    Value::Number(Number::from(o.source_size_px.1)),
                ]),
            );
            props.insert(
                "crop".to_string(),
                Value::Array(
                    o.crop
                        .iter()
                        .map(|value| number_value(*value, "image.crop"))
                        .collect::<Result<Vec<_>, _>>()?,
                ),
            );
            data.insert("props".to_string(), Value::Object(props));
        }
        Object::Rect(o) | Object::Ellipse(o) => {
            data.insert("rect".to_string(), rect_to_list(&o.geometry.rect)?);
            data.insert(
                "rotation".to_string(),
                number_value(o.geometry.rotation, "object.rotation")?,
            );
            let mut props = Map::new();
            props.insert(
                "stroke_color".to_string(),
                Value::String(o.stroke_color.clone()),
            );
            props.insert(
                "stroke_width".to_string(),
                number_value(o.stroke_width_pt, "shape.stroke_width")?,
            );
            props.insert("fill".to_string(), Value::String(o.fill.clone()));
            props.insert("dash".to_string(), Value::String(o.dash.clone()));
            data.insert("props".to_string(), Value::Object(props));
        }
        Object::Line(o) | Object::Arrow(o) => {
            data.insert("p1".to_string(), point_to_list(o.p1)?);
            data.insert("p2".to_string(), point_to_list(o.p2)?);
            let mut props = Map::new();
            props.insert("color".to_string(), Value::String(o.color.clone()));
            props.insert("width".to_string(), number_value(o.width_pt, "line.width")?);
            props.insert("dash".to_string(), Value::String(o.dash.clone()));
            props.insert(
                "head_start".to_string(),
                Value::String(o.head_start.clone()),
            );
            props.insert("head_end".to_string(), Value::String(o.head_end.clone()));
            data.insert("props".to_string(), Value::Object(props));
        }
        Object::Stroke(o) => {
            data.insert(
                "points".to_string(),
                Value::Array(
                    o.points
                        .iter()
                        .map(|point| point_to_list(*point))
                        .collect::<Result<Vec<_>, _>>()?,
                ),
            );
            let mut props = Map::new();
            props.insert("color".to_string(), Value::String(o.color.clone()));
            props.insert(
                "width".to_string(),
                number_value(o.width_pt, "stroke.width")?,
            );
            data.insert("props".to_string(), Value::Object(props));
        }
    }
    Ok(Value::Object(data))
}

/// Parse one object.
pub fn object_from_dict(data: &Value) -> Result<Object, SerializationError> {
    let object = as_object(data, "object")?;
    let obj_type = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| SerializationError::new("unknown object type"))?;
    if !ALL_TYPES.contains(&obj_type) {
        return Err(SerializationError::new(format!(
            "unknown object type {obj_type:?}"
        )));
    }
    let obj_id = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| SerializationError::new("object id must be a non-empty string"))?
        .to_string();
    let opacity = match object.get("opacity") {
        None => 1.0,
        Some(value) => number(value, &format!("object {obj_id}.opacity"))?,
    };
    let props = match object.get("props") {
        None => Value::Object(Map::new()),
        Some(value) => value.clone(),
    };
    let props_object = as_object(&props, &format!("object {obj_id}.props"))?;

    if BOX_TYPES.contains(&obj_type) {
        expect_keys(
            object,
            &["id", "type", "opacity", "rect", "rotation", "props"],
            &format!("object {obj_id}"),
        )?;
        let rect = rect_from_list(
            object.get("rect").ok_or_else(|| {
                SerializationError::new(format!("object {obj_id}.rect is required"))
            })?,
            &format!("object {obj_id}.rect"),
        )?;
        let rotation = number_or(
            object,
            "rotation",
            0.0,
            &format!("object {obj_id}.rotation"),
        )?;
        let geometry = crate::model::BoxGeometry::new(rect).with_rotation(rotation);
        match obj_type {
            "textbox" => Ok(Object::TextBox(TextBoxObject {
                id: obj_id.clone(),
                opacity,
                geometry,
                content: content_from_dict(&props, &format!("object {obj_id}.props"))?,
            })),
            "equation_block" => {
                expect_keys(
                    props_object,
                    &[
                        "rows",
                        "font_size",
                        "text_family",
                        "column_align",
                        "numbering",
                    ],
                    &format!("object {obj_id}.props"),
                )?;
                let font_size_pt = match props_object.get("font_size") {
                    None => crate::model::DEFAULT_EQUATION_FONT_SIZE_PT,
                    Some(value) => number(value, &format!("object {obj_id}.font_size"))?,
                };
                let text_family = match props_object.get("text_family") {
                    None => crate::model::DEFAULT_EQUATION_FAMILY.to_string(),
                    Some(value) => value.as_str().map(ToString::to_string).ok_or_else(|| {
                        SerializationError::new(format!(
                            "object {obj_id}.text_family must be a string"
                        ))
                    })?,
                };
                let column_align = match props_object.get("column_align") {
                    None => Vec::new(),
                    Some(Value::Array(values)) => values
                        .iter()
                        .map(|value| {
                            value.as_str().map(ToString::to_string).ok_or_else(|| {
                                SerializationError::new(format!(
                                    "object {obj_id}.column_align must be a list of strings"
                                ))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                    Some(_) => {
                        return Err(SerializationError::new(format!(
                            "object {obj_id}.column_align must be a list of strings"
                        )))
                    }
                };
                let rows =
                    rows_from_value(props_object.get("rows"), &format!("object {obj_id}.rows"))?;
                let numbering = numbering_from_value(
                    props_object.get("numbering"),
                    &format!("object {obj_id}.numbering"),
                )?;
                Ok(Object::EquationBlock(EquationBlockObject {
                    id: obj_id.clone(),
                    opacity,
                    geometry,
                    rows,
                    font_size_pt,
                    text_family,
                    column_align,
                    numbering,
                }))
            }
            "image" => {
                expect_keys(
                    props_object,
                    &["asset", "source_size", "crop"],
                    &format!("object {obj_id}.props"),
                )?;
                let asset = match props_object.get("asset") {
                    None => String::new(),
                    Some(value) => value.as_str().map(ToString::to_string).ok_or_else(|| {
                        SerializationError::new(format!("object {obj_id}.asset must be a string"))
                    })?,
                };
                let source_size_px = match props_object.get("source_size") {
                    None => (1, 1),
                    Some(value) => {
                        let array = value.as_array().ok_or_else(|| {
                            SerializationError::new(format!(
                                "object {obj_id}.source_size must be [w, h]"
                            ))
                        })?;
                        if array.len() != 2 {
                            return Err(SerializationError::new(format!(
                                "object {obj_id}.source_size must be [w, h]"
                            )));
                        }
                        (
                            integer(&array[0], &format!("object {obj_id}.source_size[0]"))?,
                            integer(&array[1], &format!("object {obj_id}.source_size[1]"))?,
                        )
                    }
                };
                let crop = match props_object.get("crop") {
                    None => [0.0, 0.0, 1.0, 1.0],
                    Some(value) => {
                        let array = value.as_array().ok_or_else(|| {
                            SerializationError::new(format!(
                                "object {obj_id}.crop must be a 4-tuple"
                            ))
                        })?;
                        if array.len() != 4 {
                            return Err(SerializationError::new(format!(
                                "object {obj_id}.crop must be a 4-tuple"
                            )));
                        }
                        [
                            number(&array[0], &format!("object {obj_id}.crop[0]"))?,
                            number(&array[1], &format!("object {obj_id}.crop[1]"))?,
                            number(&array[2], &format!("object {obj_id}.crop[2]"))?,
                            number(&array[3], &format!("object {obj_id}.crop[3]"))?,
                        ]
                    }
                };
                Ok(Object::Image(ImageObject {
                    id: obj_id.clone(),
                    opacity,
                    geometry,
                    asset,
                    source_size_px,
                    crop,
                }))
            }
            _ => {
                expect_keys(
                    props_object,
                    &["stroke_color", "stroke_width", "fill", "dash"],
                    &format!("object {obj_id}.props"),
                )?;
                let shape = ShapeObject {
                    id: obj_id.clone(),
                    opacity,
                    geometry,
                    stroke_color: match props_object.get("stroke_color") {
                        None => "#000000".to_string(),
                        Some(value) => {
                            value.as_str().map(ToString::to_string).ok_or_else(|| {
                                SerializationError::new(format!(
                                    "object {obj_id}.stroke_color must be a string"
                                ))
                            })?
                        }
                    },
                    stroke_width_pt: number_or(
                        props_object,
                        "stroke_width",
                        1.0,
                        &format!("object {obj_id}.stroke_width"),
                    )?,
                    fill: match props_object.get("fill") {
                        None => "none".to_string(),
                        Some(value) => {
                            value.as_str().map(ToString::to_string).ok_or_else(|| {
                                SerializationError::new(format!(
                                    "object {obj_id}.fill must be a string"
                                ))
                            })?
                        }
                    },
                    dash: match props_object.get("dash") {
                        None => "solid".to_string(),
                        Some(value) => {
                            value.as_str().map(ToString::to_string).ok_or_else(|| {
                                SerializationError::new(format!(
                                    "object {obj_id}.dash must be a string"
                                ))
                            })?
                        }
                    },
                };
                if obj_type == "rect" {
                    Ok(Object::Rect(shape))
                } else {
                    Ok(Object::Ellipse(shape))
                }
            }
        }
    } else if LINE_TYPES.contains(&obj_type) {
        expect_keys(
            object,
            &["id", "type", "opacity", "p1", "p2", "props"],
            &format!("object {obj_id}"),
        )?;
        expect_keys(
            props_object,
            &["color", "width", "dash", "head_start", "head_end"],
            &format!("object {obj_id}.props"),
        )?;
        let p1 = point_from_list(
            object.get("p1").ok_or_else(|| {
                SerializationError::new(format!("object {obj_id}.p1 is required"))
            })?,
            &format!("object {obj_id}.p1"),
        )?;
        let p2 = point_from_list(
            object.get("p2").ok_or_else(|| {
                SerializationError::new(format!("object {obj_id}.p2 is required"))
            })?,
            &format!("object {obj_id}.p2"),
        )?;
        let line = LineObject {
            id: obj_id.clone(),
            opacity,
            p1,
            p2,
            color: match props_object.get("color") {
                None => "#000000".to_string(),
                Some(value) => value.as_str().map(ToString::to_string).ok_or_else(|| {
                    SerializationError::new(format!("object {obj_id}.color must be a string"))
                })?,
            },
            width_pt: number_or(
                props_object,
                "width",
                1.0,
                &format!("object {obj_id}.width"),
            )?,
            dash: match props_object.get("dash") {
                None => "solid".to_string(),
                Some(value) => value.as_str().map(ToString::to_string).ok_or_else(|| {
                    SerializationError::new(format!("object {obj_id}.dash must be a string"))
                })?,
            },
            head_start: match props_object.get("head_start") {
                None => "none".to_string(),
                Some(value) => value.as_str().map(ToString::to_string).ok_or_else(|| {
                    SerializationError::new(format!("object {obj_id}.head_start must be a string"))
                })?,
            },
            head_end: match props_object.get("head_end") {
                None => {
                    if obj_type == "arrow" {
                        "arrow".to_string()
                    } else {
                        "none".to_string()
                    }
                }
                Some(value) => value.as_str().map(ToString::to_string).ok_or_else(|| {
                    SerializationError::new(format!("object {obj_id}.head_end must be a string"))
                })?,
            },
        };
        if obj_type == "line" {
            Ok(Object::Line(line))
        } else {
            Ok(Object::Arrow(line))
        }
    } else {
        expect_keys(
            object,
            &["id", "type", "opacity", "points", "props"],
            &format!("object {obj_id}"),
        )?;
        expect_keys(
            props_object,
            &["color", "width"],
            &format!("object {obj_id}.props"),
        )?;
        let points = object
            .get("points")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                SerializationError::new(format!("stroke {obj_id}.points must be a list"))
            })?
            .iter()
            .map(|point| point_from_list(point, &format!("stroke {obj_id}.points")))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Object::Stroke(StrokeObject {
            id: obj_id,
            opacity,
            points,
            color: match props_object.get("color") {
                None => "#000000".to_string(),
                Some(value) => value
                    .as_str()
                    .map(ToString::to_string)
                    .ok_or_else(|| SerializationError::new("stroke color must be a string"))?,
            },
            width_pt: number_or(props_object, "width", 1.0, "stroke.width")?,
        }))
    }
}

// --- pages and document --------------------------------------------------------------

fn background_to_dict(background: &PageBackground) -> Value {
    let mut data = Map::new();
    if background.kind == "blank" {
        data.insert("kind".to_string(), Value::String("blank".to_string()));
    } else {
        data.insert("kind".to_string(), Value::String("pdf".to_string()));
        data.insert(
            "asset".to_string(),
            Value::String(background.asset.clone().unwrap_or_default()),
        );
        data.insert(
            "source_page".to_string(),
            Value::Number(Number::from(background.source_page)),
        );
        data.insert(
            "page_rotation".to_string(),
            Value::Number(Number::from(background.page_rotation)),
        );
    }
    Value::Object(data)
}

/// Serialize a page.
pub fn page_to_dict(page: &Page) -> Result<Value, SerializationError> {
    let objects = page
        .objects
        .iter()
        .map(object_to_dict)
        .collect::<Result<Vec<_>, _>>()?;
    let mut data = Map::new();
    data.insert("id".to_string(), Value::String(page.id.clone()));
    data.insert(
        "size_mm".to_string(),
        Value::Array(vec![
            number_value(page.size_mm.0, "page.size_mm[0]")?,
            number_value(page.size_mm.1, "page.size_mm[1]")?,
        ]),
    );
    data.insert(
        "background".to_string(),
        background_to_dict(&page.background),
    );
    data.insert("objects".to_string(), Value::Array(objects));
    Ok(Value::Object(data))
}

fn background_from_dict(data: &Value, page_id: &str) -> Result<PageBackground, SerializationError> {
    let object = as_object(data, &format!("page {page_id}.background"))?;
    let kind = match object.get("kind") {
        None => "blank",
        Some(Value::String(kind)) => kind.as_str(),
        Some(_) => {
            return Err(SerializationError::new(format!(
                "page {page_id}.background.kind must be 'blank' or 'pdf'"
            )))
        }
    };
    match kind {
        "blank" => {
            expect_keys(object, &["kind"], &format!("page {page_id}.background"))?;
            Ok(PageBackground::default())
        }
        "pdf" => {
            expect_keys(
                object,
                &["kind", "asset", "source_page", "page_rotation"],
                &format!("page {page_id}.background"),
            )?;
            let asset = match object.get("asset") {
                None => None,
                Some(Value::Null) => None,
                Some(value) => Some(value.as_str().map(ToString::to_string).ok_or_else(|| {
                    SerializationError::new(format!(
                        "page {page_id}.background.asset must be a string"
                    ))
                })?),
            };
            let source_page = match object.get("source_page") {
                None => 0,
                Some(value) => integer(value, &format!("page {page_id}.background.source_page"))?,
            };
            let page_rotation = match object.get("page_rotation") {
                None => 0,
                Some(value) => integer(value, &format!("page {page_id}.background.page_rotation"))?,
            };
            Ok(PageBackground {
                kind: "pdf".to_string(),
                asset,
                source_page,
                page_rotation,
            })
        }
        _ => Err(SerializationError::new(format!(
            "page {page_id}.background.kind must be 'blank' or 'pdf'"
        ))),
    }
}

/// Parse a page.
pub fn page_from_dict(data: &Value) -> Result<Page, SerializationError> {
    let object = as_object(data, "page")?;
    let page_id = object
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| SerializationError::new("page id must be a non-empty string"))?
        .to_string();
    expect_keys(
        object,
        &["id", "size_mm", "background", "objects"],
        &format!("page {page_id}"),
    )?;
    let size = object
        .get("size_mm")
        .and_then(Value::as_array)
        .ok_or_else(|| SerializationError::new(format!("page {page_id}.size_mm must be [w, h]")))?;
    if size.len() != 2 {
        return Err(SerializationError::new(format!(
            "page {page_id}.size_mm must be [w, h]"
        )));
    }
    let size_mm = (
        number(&size[0], &format!("page {page_id}.size_mm[0]"))?,
        number(&size[1], &format!("page {page_id}.size_mm[1]"))?,
    );
    let background = match object.get("background") {
        None => PageBackground::default(),
        Some(value) => background_from_dict(value, &page_id)?,
    };
    let objects = match object.get("objects") {
        None => Vec::new(),
        Some(Value::Array(objects)) => {
            let mut result = Vec::with_capacity(objects.len());
            for object in objects {
                result.push(object_from_dict(object)?);
            }
            result
        }
        Some(_) => {
            return Err(SerializationError::new(format!(
                "page {page_id}.objects must be a list"
            )))
        }
    };
    Ok(Page {
        id: page_id,
        size_mm,
        background,
        objects,
    })
}

/// Serialize a document payload.
pub fn document_to_dict(document: &Document) -> Result<Value, SerializationError> {
    let mut pages = Map::new();
    for page_id in &document.page_order {
        let page = document
            .pages
            .get(page_id)
            .ok_or_else(|| SerializationError::new(format!("unknown page {page_id}")))?;
        pages.insert(page_id.clone(), page_to_dict(page)?);
    }
    let mut data = Map::new();
    data.insert(
        "schema_version".to_string(),
        Value::Number(Number::from(CURRENT_SCHEMA_VERSION)),
    );
    data.insert(
        "page_order".to_string(),
        Value::Array(
            document
                .page_order
                .iter()
                .map(|page_id| Value::String(page_id.clone()))
                .collect(),
        ),
    );
    data.insert("pages".to_string(), Value::Object(pages));
    Ok(Value::Object(data))
}

/// Parse a document payload.
pub fn document_from_dict(data: &Value, validate: bool) -> Result<Document, SerializationError> {
    let payload = migrate_document(data)?;
    let object = as_object(&payload, "document payload")?;
    expect_keys(
        object,
        &["schema_version", "page_order", "pages"],
        "document",
    )?;
    let page_order_values = object
        .get("page_order")
        .and_then(Value::as_array)
        .ok_or_else(|| SerializationError::new("document.page_order must be a list of page ids"))?;
    let mut page_order = Vec::with_capacity(page_order_values.len());
    for value in page_order_values {
        page_order.push(value.as_str().map(ToString::to_string).ok_or_else(|| {
            SerializationError::new("document.page_order must be a list of page ids")
        })?);
    }
    let pages_data = object
        .get("pages")
        .and_then(Value::as_object)
        .ok_or_else(|| SerializationError::new("document.pages must be an object"))?;
    let mut pages = BTreeMap::new();
    for (page_id, page_data) in pages_data {
        let page = page_from_dict(page_data)?;
        if page.id != *page_id {
            return Err(SerializationError::new(
                "document.pages key does not match page id",
            ));
        }
        pages.insert(page_id.clone(), page);
    }
    if pages.keys().collect::<std::collections::BTreeSet<_>>()
        != page_order.iter().collect::<std::collections::BTreeSet<_>>()
    {
        return Err(SerializationError::new(
            "document.page_order and document.pages disagree",
        ));
    }
    let document = Document { pages, page_order };
    if validate {
        document.validate(None).map_err(|error: ModelError| {
            SerializationError::new(format!("invalid document: {error}"))
        })?;
    }
    Ok(document)
}

/// Canonical compact JSON bytes with sorted keys.
pub fn canonical_json(data: &Value) -> Result<Vec<u8>, SerializationError> {
    serde_json::to_vec(data)
        .map_err(|error| SerializationError::new(format!("cannot encode JSON: {error}")))
}

/// Serialize a document to canonical JSON bytes.
pub fn document_bytes(document: &Document) -> Result<Vec<u8>, SerializationError> {
    canonical_json(&document_to_dict(document)?)
}

/// Parse a document from canonical JSON bytes.
pub fn document_from_bytes(data: &[u8]) -> Result<Document, SerializationError> {
    let payload: Value = serde_json::from_slice(data)
        .map_err(|error| SerializationError::new(format!("document JSON is invalid: {error}")))?;
    document_from_dict(&payload, true)
}

// --- migration -----------------------------------------------------------------------

/// Migrate a document payload to [`CURRENT_SCHEMA_VERSION`].
pub fn migrate_document(data: &Value) -> Result<Value, SerializationError> {
    let object = as_object(data, "document payload")?;
    let version = object
        .get("schema_version")
        .ok_or_else(|| SerializationError::new("document.schema_version must be an integer"))?;
    let mut version = integer(version, "document.schema_version")?;
    if version > CURRENT_SCHEMA_VERSION {
        return Err(SerializationError::new(format!(
            "document schema {version} is newer than this application ({CURRENT_SCHEMA_VERSION})"
        )));
    }
    if version < 0 {
        return Err(SerializationError::new(format!(
            "invalid schema version {version}"
        )));
    }
    let mut payload = data.clone();
    while version < CURRENT_SCHEMA_VERSION {
        let migration = migration_for(version).ok_or_else(|| {
            SerializationError::new(format!("no migration from schema {version}"))
        })?;
        payload = migration(&payload)?;
        version += 1;
        if let Some(object) = payload.as_object_mut() {
            object.insert(
                "schema_version".to_string(),
                Value::Number(Number::from(version)),
            );
        }
    }
    Ok(payload)
}

/// A migration function from schema `N` to schema `N + 1`.
pub type Migration = fn(&Value) -> Result<Value, SerializationError>;

/// Migration from schema `version` to `version + 1`, or `None` when unsupported.
///
/// This is the explicit `MIGRATIONS` chain used by [`migrate_document`]. Adding a schema version
/// requires adding a branch here and bumping [`CURRENT_SCHEMA_VERSION`].
#[must_use]
pub fn migration_for(version: i64) -> Option<Migration> {
    match version {
        0 => Some(migrate_0_to_1),
        _ => None,
    }
}

fn migrate_0_to_1(data: &Value) -> Result<Value, SerializationError> {
    let object = as_object(data, "document payload")?;
    let pages_list = object
        .get("pages")
        .and_then(Value::as_array)
        .ok_or_else(|| SerializationError::new("v0 document.pages must be a list"))?;
    let mut pages = Map::new();
    for page in pages_list {
        let page = as_object(page, "v0 page")?;
        let page_id = page
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| SerializationError::new("v0 page needs id and size_pt"))?;
        let size_pt = page
            .get("size_pt")
            .and_then(Value::as_array)
            .ok_or_else(|| SerializationError::new("v0 page needs id and size_pt"))?;
        if size_pt.len() != 2 {
            return Err(SerializationError::new("v0 page needs id and size_pt"));
        }
        let width_pt = number(&size_pt[0], "v0 page.size_pt[0]")?;
        let height_pt = number(&size_pt[1], "v0 page.size_pt[1]")?;
        let mut objects = match page.get("objects") {
            None => Vec::new(),
            Some(Value::Array(objects)) => objects.clone(),
            Some(_) => return Err(SerializationError::new("v0 page.objects must be a list")),
        };
        for object in &mut objects {
            if let Value::Object(object) = object {
                if let Some(angle) = object.remove("angle") {
                    object.insert("rotation".to_string(), angle);
                }
            }
        }
        let mut migrated = Map::new();
        migrated.insert("id".to_string(), Value::String(page_id.to_string()));
        migrated.insert(
            "size_mm".to_string(),
            Value::Array(vec![
                number_value(pt_to_mm(width_pt), "v0 page.size_mm[0]")?,
                number_value(pt_to_mm(height_pt), "v0 page.size_mm[1]")?,
            ]),
        );
        let mut background = Map::new();
        background.insert("kind".to_string(), Value::String("blank".to_string()));
        migrated.insert("background".to_string(), Value::Object(background));
        migrated.insert("objects".to_string(), Value::Array(objects));
        pages.insert(page_id.to_string(), Value::Object(migrated));
    }
    let order = match object.get("pageOrder") {
        Some(Value::Array(values)) => {
            let mut result = Vec::with_capacity(values.len());
            for value in values {
                result.push(
                    value
                        .as_str()
                        .map(|value| Value::String(value.to_string()))
                        .ok_or_else(|| {
                            SerializationError::new("v0 pageOrder disagrees with pages")
                        })?,
                );
            }
            Value::Array(result)
        }
        Some(_) => return Err(SerializationError::new("v0 pageOrder disagrees with pages")),
        None => Value::Array(pages.keys().map(|key| Value::String(key.clone())).collect()),
    };
    let order_set: std::collections::BTreeSet<&str> = order
        .as_array()
        .map(|values| values.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let pages_set: std::collections::BTreeSet<&str> = pages.keys().map(String::as_str).collect();
    if order_set != pages_set {
        return Err(SerializationError::new("v0 pageOrder disagrees with pages"));
    }
    let mut migrated = Map::new();
    migrated.insert(
        "schema_version".to_string(),
        Value::Number(Number::from(CURRENT_SCHEMA_VERSION)),
    );
    migrated.insert("page_order".to_string(), order);
    migrated.insert("pages".to_string(), Value::Object(pages));
    Ok(Value::Object(migrated))
}

// Convenience re-export used by tests and callers that only need round-trip helpers.
/// Round a persisted number to canonical geometry precision.
#[must_use]
pub fn rounded(value: f64) -> f64 {
    round_geometry(value)
}

/// Canonical JSON number as a `serde_json::Value` (rounded, negative zero normalised).
#[must_use]
pub fn rounded_value(value: f64) -> Value {
    round_value(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rect() -> Rect {
        Rect::new(1.00004, 2.00006, 10.00004, 20.00006)
    }

    #[test]
    fn geometry_and_numbers_are_rounded() {
        let obj = Object::rect("r", sample_rect());
        let data = object_to_dict(&obj).unwrap();
        assert_eq!(
            data.get("rect").unwrap(),
            &Value::Array(vec![
                Value::from(1.0),
                Value::from(2.0001),
                Value::from(10.0),
                Value::from(20.0001),
            ])
        );
    }

    #[test]
    fn unknown_fields_and_types_are_rejected() {
        let mut obj = object_to_dict(&Object::rect("r", Rect::new(0.0, 0.0, 1.0, 1.0)))
            .unwrap()
            .as_object()
            .unwrap()
            .clone();
        obj.insert("unexpected".to_string(), Value::from(1));
        assert!(object_from_dict(&Value::Object(obj)).is_err());

        let mut bad = object_to_dict(&Object::rect("r", Rect::new(0.0, 0.0, 1.0, 1.0)))
            .unwrap()
            .as_object()
            .unwrap()
            .clone();
        bad.insert("type".to_string(), Value::String("triangle".to_string()));
        assert!(object_from_dict(&Value::Object(bad)).is_err());

        assert!(style_from_dict(Some(&serde_json::json!({"weight": 700})), "style").is_err());
    }

    #[test]
    fn schema_0_migration() {
        let legacy = serde_json::json!({
            "schema_version": 0,
            "pageOrder": ["legacy-page"],
            "pages": [
                {
                    "id": "legacy-page",
                    "size_pt": [595.2755905511812, 841.8897637795277],
                    "objects": [
                        {
                            "id": "legacy-rect",
                            "type": "rect",
                            "angle": 90,
                            "rect": [10, 10, 100, 50],
                            "opacity": 1,
                            "props": {}
                        }
                    ]
                }
            ]
        });
        let document = document_from_dict(&legacy, true).unwrap();
        let page = document.page("legacy-page").unwrap();
        assert!((page.size_mm.0 - 210.0).abs() <= 1e-4);
        assert!((page.size_mm.1 - 297.0).abs() <= 1e-4);
        match &page.objects[0] {
            Object::Rect(shape) => assert_eq!(shape.geometry.rotation, 90.0),
            other => panic!("unexpected type {}", other.object_type()),
        }
        assert_eq!(document.page_order, vec!["legacy-page".to_string()]);
    }

    #[test]
    fn migration_hook_is_exposed() {
        assert!(migration_for(0).is_some());
        assert!(migration_for(CURRENT_SCHEMA_VERSION).is_none());
    }

    #[test]
    fn future_schema_rejected() {
        let mut data = document_to_dict(&Document::with_blank_page((210.0, 297.0))).unwrap();
        data.as_object_mut().unwrap().insert(
            "schema_version".to_string(),
            Value::from(CURRENT_SCHEMA_VERSION + 1),
        );
        assert!(document_from_dict(&data, true)
            .unwrap_err()
            .to_string()
            .contains("newer"));
    }

    #[test]
    fn canonical_bytes_are_compact_and_sorted() {
        let document = Document::with_blank_page((210.0, 297.0));
        let bytes = document_bytes(&document).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains(' '));
        assert!(text.starts_with(r#"{"page_order":["#));
    }
}
