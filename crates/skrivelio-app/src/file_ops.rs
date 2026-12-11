//! Atomic save, autosave sidecars and recovery helpers (headless).

use skrivelio_core::project::AUTOSAVE_SUFFIX;
#[cfg(test)]
use skrivelio_core::project::BACKUP_SUFFIX;
use skrivelio_core::Project;
use std::fmt;
use std::path::{Path, PathBuf};

/// Error raised by file lifecycle helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOpsError(pub String);

impl fmt::Display for FileOpsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FileOpsError {}

/// Sidecar path for a project, or the XDG state fallback for an untitled document.
#[must_use]
pub fn autosave_path_for(project_path: Option<&Path>) -> PathBuf {
    if let Some(path) = project_path {
        return Project::autosave_path(path);
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .unwrap_or_else(std::env::temp_dir);
    state
        .join("skrivelio")
        .join(format!("untitled.skrivelio{AUTOSAVE_SUFFIX}"))
}

/// Return the untitled autosave sidecar path when it exists on disk.
#[must_use]
pub fn has_untitled_autosave() -> Option<PathBuf> {
    let sidecar = autosave_path_for(None);
    sidecar.exists().then_some(sidecar)
}

/// Save a project atomically (with one `.bak` generation) and remove its autosave sidecar.
pub fn save_project_atomic(
    project: &mut Project,
    target_path: &Path,
) -> Result<PathBuf, FileOpsError> {
    project
        .save(Some(target_path), None, true)
        .map_err(|error| FileOpsError(error.to_string()))?;
    clear_autosave(Some(target_path));
    Ok(project
        .path
        .clone()
        .unwrap_or_else(|| target_path.to_path_buf()))
}

/// Write an autosave sidecar without mutating the live project's path or timestamps.
pub fn write_autosave(
    project: &Project,
    target_path: Option<&Path>,
) -> Result<PathBuf, FileOpsError> {
    let sidecar = autosave_path_for(target_path);
    if let Some(parent) = sidecar.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            FileOpsError(format!("cannot create {}: {error}", parent.display()))
        })?;
    }
    let mut copy = project.clone();
    copy.save(Some(&sidecar), None, false)
        .map_err(|error| FileOpsError(error.to_string()))?;
    Ok(sidecar)
}

/// Return the autosave sidecar when it exists and is newer than the project file.
#[must_use]
pub fn has_newer_autosave(path: &Path) -> Option<PathBuf> {
    let sidecar = Project::autosave_path(path);
    let sidecar_meta = std::fs::metadata(&sidecar).ok()?;
    let Ok(project_meta) = std::fs::metadata(path) else {
        return Some(sidecar);
    };
    let sidecar_time = sidecar_meta.modified().ok()?;
    let project_time = project_meta.modified().ok()?;
    (sidecar_time > project_time).then_some(sidecar)
}

/// Remove the autosave sidecar for a path (or the untitled fallback).
pub fn clear_autosave(project_path: Option<&Path>) {
    let sidecar = autosave_path_for(project_path);
    let _ = std::fs::remove_file(sidecar);
}

/// Backup sidecar path used by the core atomic save.
#[must_use]
#[cfg(test)]
pub fn backup_path_for(path: &Path) -> PathBuf {
    let name = path.file_name().map_or_else(
        || "project".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    path.with_file_name(format!("{name}{BACKUP_SUFFIX}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrivelio_core::geometry::Rect;
    use skrivelio_core::model::Object;

    fn sample() -> Project {
        let mut project = Project::new((210.0, 297.0));
        let page_id = project.document.page_order[0].clone();
        project
            .document
            .add_object(
                &page_id,
                Object::rect("first", Rect::new(1.0, 2.0, 3.0, 4.0)),
                None,
            )
            .unwrap();
        project
    }

    #[test]
    fn atomic_save_backup_autosave_and_recovery_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.skrivelio");
        let mut project = sample();
        save_project_atomic(&mut project, &path).unwrap();
        assert!(path.exists());
        let original = std::fs::read(&path).unwrap();

        let page_id = project.document.page_order[0].clone();
        project
            .document
            .add_object(
                &page_id,
                Object::rect("second", Rect::new(5.0, 6.0, 7.0, 8.0)),
                None,
            )
            .unwrap();
        save_project_atomic(&mut project, &path).unwrap();
        assert_eq!(
            std::fs::read(backup_path_for(&path)).unwrap(),
            original,
            "second atomic save keeps one .bak generation"
        );

        project
            .document
            .add_object(
                &page_id,
                Object::rect("autosaved", Rect::new(9.0, 10.0, 11.0, 12.0)),
                None,
            )
            .unwrap();
        let before_path = project.path.clone();
        let sidecar = write_autosave(&project, Some(&path)).unwrap();
        assert_eq!(project.path, before_path);
        assert!(sidecar.exists());
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
        let times = std::fs::FileTimes::new().set_modified(future);
        std::fs::File::open(&sidecar)
            .unwrap()
            .set_times(times)
            .unwrap();
        assert_eq!(has_newer_autosave(&path), Some(sidecar.clone()));

        let recovered = Project::recover(&path, None).unwrap();
        assert!(recovered.document.find_object("autosaved").is_some());
        save_project_atomic(&mut project, &path).unwrap();
        assert!(!sidecar.exists(), "saving clears the autosave sidecar");
    }

    #[test]
    fn loaded_project_keeps_path_and_saves_in_place_with_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opened.techdoc");
        let mut project = sample();
        save_project_atomic(&mut project, &path).unwrap();
        let original = std::fs::read(&path).unwrap();

        let mut loaded = Project::load(&path).unwrap();
        assert_eq!(
            loaded.path.as_deref(),
            Some(path.as_path()),
            "opening a document preserves its on-disk path for direct Ctrl+S"
        );
        let page_id = loaded.document.page_order[0].clone();
        loaded
            .document
            .add_object(
                &page_id,
                Object::rect("after-open", Rect::new(20.0, 20.0, 10.0, 10.0)),
                None,
            )
            .unwrap();
        let direct_path = loaded.path.clone().unwrap();
        save_project_atomic(&mut loaded, &direct_path).unwrap();
        assert_eq!(loaded.path.as_deref(), Some(path.as_path()));
        assert!(
            backup_path_for(&path).exists(),
            "saving in place keeps the .bak generation"
        );
        assert_eq!(std::fs::read(backup_path_for(&path)).unwrap(), original);
        let reloaded = Project::load(&path).unwrap();
        assert!(reloaded.document.find_object("after-open").is_some());
    }

    #[test]
    fn untitled_autosave_path_is_under_state_directory() {
        let path = autosave_path_for(None);
        assert!(path
            .to_string_lossy()
            .ends_with("untitled.skrivelio.autosave"));
        assert!(path.to_string_lossy().contains("skrivelio"));
    }
}
