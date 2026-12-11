//! Clipboard payload for canonical text content.

use crate::serialize::{canonical_json, content_from_dict, content_to_dict, SerializationError};
use crate::text_model::TextBoxContent;
use serde_json::{json, Value};
use thiserror::Error;

/// MIME type used for copied text content.
pub const MIME_TYPE: &str = "application/x-techdoc-text+json";
/// Payload format name.
pub const FORMAT_NAME: &str = "techdoc-text";
/// Payload version.
pub const VERSION: i64 = 1;

/// Errors raised while encoding/decoding text clipboards.
#[derive(Debug, Error, Clone, PartialEq)]
#[error("{0}")]
pub struct ClipboardError(pub String);

impl ClipboardError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Encode text content into the canonical clipboard payload.
pub fn encode_content(content: &TextBoxContent) -> Result<Vec<u8>, ClipboardError> {
    let content =
        content_to_dict(content).map_err(|error| ClipboardError::new(error.to_string()))?;
    let payload = json!({
        "format": FORMAT_NAME,
        "version": VERSION,
        "content": content,
    });
    canonical_json(&payload)
        .map_err(|error: SerializationError| ClipboardError::new(error.to_string()))
}

/// Decode text content from a clipboard payload.
pub fn decode_content(data: &[u8]) -> Result<TextBoxContent, ClipboardError> {
    let payload: Value = serde_json::from_slice(data)
        .map_err(|error| ClipboardError::new(format!("invalid clipboard JSON: {error}")))?;
    let object = payload
        .as_object()
        .ok_or_else(|| ClipboardError::new("not a TechDoc text payload"))?;
    if object.get("format").and_then(Value::as_str) != Some(FORMAT_NAME) {
        return Err(ClipboardError::new("not a TechDoc text payload"));
    }
    if object.get("version").and_then(Value::as_i64) != Some(VERSION) {
        return Err(ClipboardError::new(format!(
            "unsupported clipboard version {:?}",
            object.get("version")
        )));
    }
    let content = object
        .get("content")
        .filter(|value| value.is_object())
        .ok_or_else(|| ClipboardError::new("clipboard payload has no content"))?;
    content_from_dict(content, "clipboard.content").map_err(|error: SerializationError| {
        ClipboardError::new(format!("invalid clipboard content: {error}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let content = TextBoxContent::default().with_text("Hello");
        let decoded = decode_content(&encode_content(&content).unwrap()).unwrap();
        assert_eq!(decoded.plain_text(), "Hello");
    }

    #[test]
    fn wrong_format_rejected() {
        assert!(decode_content(br#"{"format":"other","version":1,"content":{}}"#).is_err());
    }
}
