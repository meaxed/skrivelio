//! Clipboard payload for selected document objects.

use crate::model::Object;
use crate::serialize::{canonical_json, object_from_dict, object_to_dict, SerializationError};
use serde_json::{json, Value};
use thiserror::Error;

/// MIME type used for copied objects.
pub const MIME_TYPE: &str = "application/x-techdoc-objects+json";
/// Payload format name.
pub const FORMAT_NAME: &str = "techdoc-objects";
/// Payload version.
pub const VERSION: i64 = 1;

/// Errors raised while encoding/decoding object clipboards.
#[derive(Debug, Error, Clone, PartialEq)]
#[error("{0}")]
pub struct ObjectClipboardError(pub String);

impl ObjectClipboardError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Encode objects into the canonical clipboard payload.
pub fn encode_objects(objects: &[Object]) -> Result<Vec<u8>, ObjectClipboardError> {
    let objects = objects
        .iter()
        .map(object_to_dict)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| ObjectClipboardError::new(error.to_string()))?;
    let payload = json!({
        "format": FORMAT_NAME,
        "version": VERSION,
        "objects": objects,
    });
    canonical_json(&payload)
        .map_err(|error: SerializationError| ObjectClipboardError::new(error.to_string()))
}

/// Decode objects from a clipboard payload.
pub fn decode_objects(data: &[u8]) -> Result<Vec<Object>, ObjectClipboardError> {
    let payload: Value = serde_json::from_slice(data).map_err(|error| {
        ObjectClipboardError::new(format!("invalid object clipboard JSON: {error}"))
    })?;
    let object = payload
        .as_object()
        .ok_or_else(|| ObjectClipboardError::new("not a TechDoc object payload"))?;
    if object.get("format").and_then(Value::as_str) != Some(FORMAT_NAME) {
        return Err(ObjectClipboardError::new("not a TechDoc object payload"));
    }
    if object.get("version").and_then(Value::as_i64) != Some(VERSION) {
        return Err(ObjectClipboardError::new(format!(
            "unsupported object clipboard version {:?}",
            object.get("version")
        )));
    }
    let objects = object
        .get("objects")
        .and_then(Value::as_array)
        .ok_or_else(|| ObjectClipboardError::new("object clipboard payload is empty"))?;
    if objects.is_empty() {
        return Err(ObjectClipboardError::new(
            "object clipboard payload is empty",
        ));
    }
    objects
        .iter()
        .map(|item| {
            object_from_dict(item).map_err(|error: SerializationError| {
                ObjectClipboardError::new(format!("invalid object payload: {error}"))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;

    #[test]
    fn round_trip() {
        let objects = vec![Object::rect("a", Rect::new(1.0, 2.0, 3.0, 4.0))];
        let decoded = decode_objects(&encode_objects(&objects).unwrap()).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].bounds().as_tuple(), (1.0, 2.0, 3.0, 4.0));
    }

    #[test]
    fn empty_payload_rejected() {
        let payload = br#"{"format":"techdoc-objects","version":1,"objects":[]}"#;
        assert!(decode_objects(payload).is_err());
    }
}
