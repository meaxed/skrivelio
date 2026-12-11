//! Project archive: versioned ZIP with canonical JSON and content-addressed assets.
//!
//! Layout:
//!
//! ```text
//! manifest.json          format, schema, timestamps, page order, asset table
//! document.json          canonical document model
//! assets/<sha256>.<ext>  original image/PDF bytes, stored uncompressed
//! ```
//!
//! Writes are atomic (temp + fsync + replace) and keep one `.bak` generation. Autosave writes the
//! same format to a sidecar `<name>.autosave`. Archives written by the reference Python application
//! (`"format": "techdoc"`) are accepted on load.

use crate::model::Document;
use crate::serialize::{
    canonical_json, document_from_dict, document_to_dict, CURRENT_SCHEMA_VERSION,
};
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// Format name written by Skrivelio.
pub const FORMAT_NAME: &str = "skrivelio";
/// Legacy format name accepted on load.
pub const LEGACY_FORMAT_NAME: &str = "techdoc";
/// Application name stored in new manifests.
pub const APP_NAME: &str = "Skrivelio";
/// Application version stored in new manifests.
pub const APP_VERSION: &str = "0.1.0";
/// Autosave sidecar suffix.
pub const AUTOSAVE_SUFFIX: &str = ".autosave";
/// Backup suffix.
pub const BACKUP_SUFFIX: &str = ".bak";
/// Default file extension for new projects.
pub const DEFAULT_EXTENSION: &str = ".skrivelio";

/// A ZIP timestamp of 1980-01-01 00:00:00.
const ZIP_DATE: (u16, u8, u8, u8, u8, u8) = (1980, 1, 1, 0, 0, 0);

/// Supported asset extensions per kind.
fn asset_extension_allowed(kind: &str, extension: &str) -> bool {
    let allowed: &[&str] = match kind {
        "image" => &["png", "jpg", "jpeg", "webp", "bmp", "gif"],
        "pdf" => &["pdf"],
        _ => return false,
    };
    allowed.contains(&extension)
}

/// Archive could not be read/written or is inconsistent.
#[derive(Debug, Error, Clone, PartialEq)]
#[error("{0}")]
pub struct ProjectError(pub String);

impl ProjectError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// A content-addressed asset stored in the archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// SHA-256 hex digest.
    pub sha256: String,
    /// Lowercase extension without a leading dot.
    pub extension: String,
    /// Asset kind (`image` or `pdf`).
    pub kind: String,
    /// Raw bytes.
    pub data: Vec<u8>,
}

impl Asset {
    /// Byte length.
    #[must_use]
    pub fn size(&self) -> usize {
        self.data.len()
    }

    /// Archive entry filename.
    #[must_use]
    pub fn filename(&self) -> String {
        format!("{}.{}", self.sha256, self.extension)
    }
}

/// Current UTC timestamp in RFC 3339 seconds resolution (`+00:00` suffix).
#[must_use]
pub fn utc_timestamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false)
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    format!("{:x}", hasher.finalize())
}

fn validate_asset_meta(extension: &str, kind: &str) -> Result<(), ProjectError> {
    if kind != "image" && kind != "pdf" {
        return Err(ProjectError::new(format!(
            "unsupported asset kind {kind:?}"
        )));
    }
    let valid_extension = (1..=8).contains(&extension.len())
        && extension
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
    if !valid_extension {
        return Err(ProjectError::new(format!(
            "invalid asset extension {extension:?}"
        )));
    }
    if !asset_extension_allowed(kind, extension) {
        return Err(ProjectError::new(format!(
            "extension {extension:?} is not valid for kind {kind:?}"
        )));
    }
    Ok(())
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn zip_datetime() -> Result<DateTime, ProjectError> {
    DateTime::from_date_and_time(
        ZIP_DATE.0, ZIP_DATE.1, ZIP_DATE.2, ZIP_DATE.3, ZIP_DATE.4, ZIP_DATE.5,
    )
    .map_err(|_| ProjectError::new("cannot build deterministic ZIP timestamp"))
}

/// A document plus its assets and optional on-disk path.
#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    /// Document model.
    pub document: Document,
    /// Assets keyed by SHA-256.
    pub assets: BTreeMap<String, Asset>,
    /// Path last saved to/loaded from.
    pub path: Option<PathBuf>,
    /// Creation timestamp.
    pub created: Option<String>,
    /// Last modification timestamp.
    pub modified: Option<String>,
}

impl Default for Project {
    fn default() -> Self {
        Self::new((210.0, 297.0))
    }
}

impl Project {
    /// Construct an empty project with no pages.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            document: Document::default(),
            assets: BTreeMap::new(),
            path: None,
            created: None,
            modified: None,
        }
    }

    /// Construct a project with one blank page.
    #[must_use]
    pub fn new(size_mm: (f64, f64)) -> Self {
        Self {
            document: Document::with_blank_page(size_mm),
            ..Self::empty()
        }
    }

    /// Default archive extension.
    #[must_use]
    pub fn default_extension() -> &'static str {
        DEFAULT_EXTENSION
    }

    // -- assets -----------------------------------------------------------------------

    /// Add an asset, deduplicating by SHA-256; returns the digest.
    pub fn add_asset(
        &mut self,
        data: &[u8],
        extension: &str,
        kind: &str,
    ) -> Result<String, ProjectError> {
        let extension = extension.trim_start_matches('.').to_ascii_lowercase();
        validate_asset_meta(&extension, kind)?;
        if data.is_empty() {
            return Err(ProjectError::new("asset data is empty"));
        }
        let sha = sha256_hex(data);
        if let Some(existing) = self.assets.get(&sha) {
            if existing.kind != kind {
                return Err(ProjectError::new(format!(
                    "asset {sha} was already added as {}",
                    existing.kind
                )));
            }
            return Ok(sha);
        }
        self.assets.insert(
            sha.clone(),
            Asset {
                sha256: sha.clone(),
                extension,
                kind: kind.to_string(),
                data: data.to_vec(),
            },
        );
        Ok(sha)
    }

    /// Look up an asset.
    pub fn asset(&self, sha: &str) -> Result<&Asset, ProjectError> {
        self.assets
            .get(sha)
            .ok_or_else(|| ProjectError::new(format!("unknown asset {sha}")))
    }

    /// Validate the document against the asset table.
    pub fn validate(&self) -> Result<(), ProjectError> {
        let asset_ids: HashSet<String> = self.assets.keys().cloned().collect();
        self.document
            .validate(Some(&asset_ids))
            .map_err(|error| ProjectError::new(format!("document is invalid: {error}")))
    }

    // -- saving -----------------------------------------------------------------------

    /// Save the project, returning the written path.
    pub fn save(
        &mut self,
        path: Option<&Path>,
        timestamp: Option<&str>,
        backup: bool,
    ) -> Result<PathBuf, ProjectError> {
        let target = match path {
            Some(path) => path.to_path_buf(),
            None => self
                .path
                .clone()
                .ok_or_else(|| ProjectError::new("save needs a path"))?,
        };
        self.validate()?;
        let timestamp = timestamp.map_or_else(utc_timestamp, ToString::to_string);
        if self.created.is_none() {
            self.created = Some(timestamp.clone());
        }
        self.modified = Some(timestamp);

        let payload = self.archive_bytes()?;
        let parent = target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        fs::create_dir_all(&parent).map_err(|error| {
            ProjectError::new(format!("cannot write {}: {error}", target.display()))
        })?;
        let file_name = target.file_name().map_or_else(
            || "project".to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let temp = target.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            let mut handle = File::create(&temp)?;
            handle.write_all(&payload)?;
            handle.flush()?;
            handle.sync_all()?;
            if backup && target.exists() {
                fs::copy(
                    &target,
                    target.with_file_name(format!("{file_name}{BACKUP_SUFFIX}")),
                )?;
            }
            fs::rename(&temp, &target)?;
            Ok(())
        })();
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(ProjectError::new(format!(
                "cannot write {}: {error}",
                target.display()
            )));
        }
        self.path = Some(target.clone());
        Ok(target)
    }

    /// Save to a new path, keeping the creation timestamp.
    pub fn save_as(
        &mut self,
        path: &Path,
        timestamp: Option<&str>,
    ) -> Result<PathBuf, ProjectError> {
        self.save(Some(path), timestamp, true)
    }

    fn archive_bytes(&self) -> Result<Vec<u8>, ProjectError> {
        let document_data = document_to_dict(&self.document)
            .map_err(|error| ProjectError::new(error.to_string()))?;
        let assets: Vec<Value> = self
            .assets
            .values()
            .map(|asset| {
                json!({
                    "sha256": asset.sha256,
                    "size": asset.size(),
                    "extension": asset.extension,
                    "kind": asset.kind,
                })
            })
            .collect();
        let manifest = json!({
            "format": FORMAT_NAME,
            "schema_version": CURRENT_SCHEMA_VERSION,
            "app": APP_NAME,
            "app_version": APP_VERSION,
            "created": self.created,
            "modified": self.modified,
            "page_order": self.document.page_order,
            "assets": assets,
        });
        let manifest_data =
            canonical_json(&manifest).map_err(|error| ProjectError::new(error.to_string()))?;
        let document_bytes =
            canonical_json(&document_data).map_err(|error| ProjectError::new(error.to_string()))?;

        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(zip_datetime()?);
        let deflated = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(zip_datetime()?);
        writer
            .start_file("manifest.json", deflated)
            .map_err(zip_write_error)?;
        writer.write_all(&manifest_data).map_err(io_write_error)?;
        writer
            .start_file("document.json", deflated)
            .map_err(zip_write_error)?;
        writer.write_all(&document_bytes).map_err(io_write_error)?;
        for asset in self.assets.values() {
            // BTreeMap iteration is sorted by sha256, matching the reference archive ordering.
            writer
                .start_file(format!("assets/{}", asset.filename()), stored)
                .map_err(zip_write_error)?;
            writer.write_all(&asset.data).map_err(io_write_error)?;
        }
        let cursor = writer.finish().map_err(zip_write_error)?;
        Ok(cursor.into_inner())
    }

    // -- autosave ---------------------------------------------------------------------

    /// Sidecar path used for autosave.
    #[must_use]
    pub fn autosave_path(path: &Path) -> PathBuf {
        let name = path.file_name().map_or_else(
            || "project".to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        path.with_file_name(format!("{name}{AUTOSAVE_SUFFIX}"))
    }

    /// Write an autosave sidecar for the current path.
    pub fn write_autosave(&mut self, timestamp: Option<&str>) -> Result<PathBuf, ProjectError> {
        let original = self
            .path
            .clone()
            .ok_or_else(|| ProjectError::new("autosave needs a saved project path"))?;
        let target = Self::autosave_path(&original);
        self.save(Some(&target), timestamp, false)?;
        self.path = Some(original);
        Ok(target)
    }

    /// Load a newer sidecar and attach it to the original document path.
    pub fn recover(path: &Path, timestamp: Option<&str>) -> Result<Project, ProjectError> {
        let sidecar = Self::autosave_path(path);
        if !sidecar.exists() {
            return Err(ProjectError::new(format!(
                "no autosave found for {}",
                path.file_name()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
            )));
        }
        let mut project = Self::load(&sidecar)?;
        project.path = Some(path.to_path_buf());
        if timestamp.is_some() {
            project.modified = timestamp.map(ToString::to_string);
        }
        Ok(project)
    }

    /// True when the autosave sidecar exists and is newer than the document.
    #[must_use]
    pub fn has_newer_autosave(path: &Path) -> bool {
        let sidecar = Self::autosave_path(path);
        let Ok(sidecar_metadata) = fs::metadata(&sidecar) else {
            return false;
        };
        let Ok(original_metadata) = fs::metadata(path) else {
            return false;
        };
        let sidecar_modified = sidecar_metadata
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let original_modified = original_metadata
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH);
        sidecar_modified > original_modified
    }

    // -- loading ----------------------------------------------------------------------

    /// Load a project archive (`.skrivelio` or legacy `.techdoc`).
    pub fn load(path: &Path) -> Result<Project, ProjectError> {
        if !path.exists() {
            return Err(ProjectError::new(format!(
                "file not found: {}",
                path.display()
            )));
        }
        let file = File::open(path).map_err(|error| {
            ProjectError::new(format!("cannot read {}: {error}", path.display()))
        })?;
        let mut archive = ZipArchive::new(file).map_err(|_| {
            ProjectError::new(format!("{} is not a valid archive", file_name(path)))
        })?;

        let manifest_data = read_entry(&mut archive, "manifest.json")?;
        let document_data = read_entry(&mut archive, "document.json")?;
        let manifest: Value = serde_json::from_slice(&manifest_data).map_err(|error| {
            ProjectError::new(format!("{} has invalid JSON: {error}", file_name(path)))
        })?;
        let manifest = manifest
            .as_object()
            .ok_or_else(|| ProjectError::new("manifest is not an object"))?;
        let format = manifest.get("format").and_then(Value::as_str);
        if format != Some(FORMAT_NAME) && format != Some(LEGACY_FORMAT_NAME) {
            return Err(ProjectError::new(format!(
                "not a TechDoc project (format={format:?})"
            )));
        }
        let manifest_schema = manifest
            .get("schema_version")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                ProjectError::new(format!(
                    "manifest schema is not supported (max {CURRENT_SCHEMA_VERSION})"
                ))
            })?;
        if manifest_schema > CURRENT_SCHEMA_VERSION {
            return Err(ProjectError::new(format!(
                "manifest schema {manifest_schema} is not supported (max {CURRENT_SCHEMA_VERSION})"
            )));
        }

        let mut assets = BTreeMap::new();
        let asset_entries = match manifest.get("assets") {
            None => Vec::new(),
            Some(Value::Array(entries)) => entries.clone(),
            Some(_) => return Err(ProjectError::new("manifest asset entry is not an object")),
        };
        for entry in asset_entries {
            let entry = entry
                .as_object()
                .ok_or_else(|| ProjectError::new("manifest asset entry is not an object"))?;
            let sha = entry.get("sha256").and_then(Value::as_str);
            let extension = entry.get("extension").and_then(Value::as_str);
            let kind = entry.get("kind").and_then(Value::as_str);
            let (Some(sha), Some(extension), Some(kind)) = (sha, extension, kind) else {
                return Err(ProjectError::new("manifest asset entry has invalid fields"));
            };
            if !is_sha256(sha) {
                return Err(ProjectError::new("manifest asset entry has invalid fields"));
            }
            validate_asset_meta(extension, kind)?;
            let name = format!("assets/{sha}.{extension}");
            let data = read_entry(&mut archive, &name)?;
            if sha256_hex(&data) != sha {
                return Err(ProjectError::new(format!(
                    "asset checksum mismatch: {name}"
                )));
            }
            assets.insert(
                sha.to_string(),
                Asset {
                    sha256: sha.to_string(),
                    extension: extension.to_string(),
                    kind: kind.to_string(),
                    data,
                },
            );
        }

        let document_value: Value = serde_json::from_slice(&document_data).map_err(|error| {
            ProjectError::new(format!("{} has invalid JSON: {error}", file_name(path)))
        })?;
        let document = document_from_dict(&document_value, true)
            .map_err(|error| ProjectError::new(format!("{}: {error}", file_name(path))))?;

        let manifest_order = manifest.get("page_order").and_then(Value::as_array);
        let order_matches = manifest_order.is_some_and(|values| {
            values.len() == document.page_order.len()
                && values
                    .iter()
                    .zip(&document.page_order)
                    .all(|(value, expected)| value.as_str() == Some(expected.as_str()))
        });
        if !order_matches {
            return Err(ProjectError::new(
                "manifest page_order disagrees with document.json",
            ));
        }

        let project = Project {
            document,
            assets,
            path: Some(path.to_path_buf()),
            created: optional_manifest_string(manifest, "created")?,
            modified: optional_manifest_string(manifest, "modified")?,
        };
        project.validate()?;
        Ok(project)
    }

    /// Alias for [`Project::load`].
    pub fn open(path: &Path) -> Result<Project, ProjectError> {
        Self::load(path)
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn optional_manifest_string(
    manifest: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ProjectError> {
    match manifest.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(ProjectError::new(format!(
            "manifest {key} must be a string"
        ))),
    }
}

fn zip_write_error(error: zip::result::ZipError) -> ProjectError {
    ProjectError::new(format!("cannot write archive: {error}"))
}

fn io_write_error(error: std::io::Error) -> ProjectError {
    ProjectError::new(format!("cannot write archive: {error}"))
}

fn read_entry(archive: &mut ZipArchive<File>, name: &str) -> Result<Vec<u8>, ProjectError> {
    let mut entry = archive
        .by_name(name)
        .map_err(|_| ProjectError::new(format!("archive is missing {name}")))?;
    let mut data = Vec::new();
    entry
        .read_to_end(&mut data)
        .map_err(|error| ProjectError::new(format!("cannot read {name}: {error}")))?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;
    use crate::model::{Object, Page};

    const FIXED: &str = "2026-01-02T03:04:05+00:00";

    fn sample_project() -> Project {
        let mut project = Project::empty();
        let pdf_sha = project
            .add_asset(b"%PDF-1.4\n% Skrivelio test fixture\n", "pdf", "pdf")
            .unwrap();
        let image_sha = project
            .add_asset(b"\x89PNG\r\n\x1a\nfixture-image", "png", "image")
            .unwrap();
        let mut page = Page::with_id("page-1", (210.0, 297.0));
        page.objects.push(Object::image(
            "obj-image",
            Rect::new(300.0, 340.0, 120.0, 90.0),
            image_sha,
            (800, 600),
            [0.1, 0.0, 0.9, 1.0],
        ));
        let mut pdf_page = Page::with_id("page-2", (297.0, 210.0));
        pdf_page.background = crate::model::PageBackground {
            kind: "pdf".to_string(),
            asset: Some(pdf_sha),
            source_page: 1,
            page_rotation: 90,
        };
        project.document = Document {
            pages: BTreeMap::from([
                ("page-1".to_string(), page),
                ("page-2".to_string(), pdf_page),
            ]),
            page_order: vec!["page-1".to_string(), "page-2".to_string()],
        };
        project
    }

    #[test]
    fn assets_are_deduplicated() {
        let mut project = Project::new((210.0, 297.0));
        let first = project.add_asset(b"same-bytes", "png", "image").unwrap();
        let second = project.add_asset(b"same-bytes", "png", "image").unwrap();
        assert_eq!(first, second);
        assert_eq!(project.assets.len(), 1);
        assert!(project.add_asset(b"same-bytes", "pdf", "pdf").is_err());
        assert!(project.add_asset(b"", "png", "image").is_err());
        assert!(project.add_asset(b"data", "exe", "image").is_err());
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.skrivelio");
        let mut project = sample_project();
        project.save(Some(&path), Some(FIXED), false).unwrap();
        let loaded = Project::load(&path).unwrap();
        assert_eq!(loaded.path, Some(path.clone()));
        assert_eq!(loaded.created.as_deref(), Some(FIXED));
        assert_eq!(loaded.modified.as_deref(), Some(FIXED));
        assert_eq!(loaded.assets.len(), 2);
        assert_eq!(loaded.document, project.document);
    }

    #[test]
    fn archive_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.skrivelio");
        let second = dir.path().join("second.skrivelio");
        let mut project = sample_project();
        project.save(Some(&first), Some(FIXED), false).unwrap();
        project.save(Some(&second), Some(FIXED), false).unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
    }

    #[test]
    fn backup_generation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.skrivelio");
        let mut project = sample_project();
        project.save(Some(&path), Some(FIXED), false).unwrap();
        let original = fs::read(&path).unwrap();
        project
            .document
            .add_object(
                "page-1",
                Object::rect("added", Rect::new(1.0, 1.0, 2.0, 2.0)),
                None,
            )
            .unwrap();
        project
            .save(Some(&path), Some("2026-01-02T03:05:00+00:00"), true)
            .unwrap();
        assert_eq!(
            fs::read(path.with_file_name("doc.skrivelio.bak")).unwrap(),
            original
        );
        let loaded = Project::load(&path).unwrap();
        assert!(loaded.document.find_object("added").is_some());
    }

    #[test]
    fn corrupt_and_foreign_files_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let corrupt = dir.path().join("corrupt.skrivelio");
        fs::write(&corrupt, b"not a zip").unwrap();
        assert!(Project::load(&corrupt)
            .unwrap_err()
            .to_string()
            .contains("not a valid archive"));
        assert!(Project::load(&dir.path().join("missing.skrivelio"))
            .unwrap_err()
            .to_string()
            .contains("file not found"));
    }

    #[test]
    fn autosave_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.skrivelio");
        let mut project = sample_project();
        project.save(Some(&path), Some(FIXED), false).unwrap();
        project
            .document
            .add_object(
                "page-1",
                Object::rect("autosaved", Rect::new(3.0, 3.0, 4.0, 4.0)),
                None,
            )
            .unwrap();
        let sidecar = project
            .write_autosave(Some("2026-01-02T03:06:00+00:00"))
            .unwrap();
        assert!(sidecar.exists());
        assert!(sidecar.to_string_lossy().ends_with(".autosave"));

        let future = SystemTime::now() + std::time::Duration::from_secs(10);
        let times = fs::FileTimes::new().set_modified(future);
        fs::File::open(&sidecar).unwrap().set_times(times).unwrap();
        assert!(Project::has_newer_autosave(&path));

        let recovered = Project::recover(&path, None).unwrap();
        assert_eq!(recovered.path, Some(path.clone()));
        assert!(recovered.document.find_object("autosaved").is_some());
        assert_eq!(Project::autosave_path(&path), sidecar);
    }

    #[test]
    fn missing_asset_reference_fails_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut project = sample_project();
        if let Some((_, obj, _)) = project.document.find_object("obj-image") {
            let mut replacement = obj.clone();
            if let Object::Image(image) = &mut replacement {
                image.asset = "f".repeat(64);
            }
            project
                .replace_object_for_test("obj-image", replacement)
                .unwrap();
        }
        assert!(project
            .save(Some(&dir.path().join("bad.skrivelio")), Some(FIXED), false)
            .is_err());
    }

    trait ReplaceForTest {
        fn replace_object_for_test(
            &mut self,
            object_id: &str,
            obj: Object,
        ) -> Result<(), crate::model::ModelError>;
    }

    impl ReplaceForTest for Project {
        fn replace_object_for_test(
            &mut self,
            object_id: &str,
            obj: Object,
        ) -> Result<(), crate::model::ModelError> {
            self.document.replace_object(object_id, obj)
        }
    }
}
