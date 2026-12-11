//! Persistent recent-document list for the File menu (GTK-free).

use std::env;
use std::path::{Path, PathBuf};

/// Maximum number of remembered documents.
pub const MAX_RECENT: usize = 10;

/// Recently opened/saved project paths, newest first.
#[derive(Clone, Debug, Default)]
pub struct RecentFiles {
    entries: Vec<PathBuf>,
}

impl RecentFiles {
    /// Load the recent list, falling back to an empty list on missing/corrupt data.
    #[must_use]
    pub fn load() -> Self {
        match Self::load_from(&Self::config_path()) {
            Ok(recent) => recent,
            Err(error) => {
                eprintln!("recent documents: {error}");
                Self::default()
            }
        }
    }

    fn load_from(path: &Path) -> Result<Self, String> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(Self::default());
        }
        let mut entries: Vec<PathBuf> = serde_json::from_slice(&bytes)
            .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
        entries.truncate(MAX_RECENT);
        Ok(Self { entries })
    }

    /// Path to `$XDG_CONFIG_HOME/skrivelio/recent.json` with a `~/.config` fallback.
    #[must_use]
    pub fn config_path() -> PathBuf {
        if let Some(config_home) = env::var_os("XDG_CONFIG_HOME") {
            if !config_home.is_empty() {
                return PathBuf::from(config_home)
                    .join("skrivelio")
                    .join("recent.json");
            }
        }
        if let Some(home) = env::var_os("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home)
                    .join(".config")
                    .join("skrivelio")
                    .join("recent.json");
            }
        }
        PathBuf::from(".config")
            .join("skrivelio")
            .join("recent.json")
    }

    /// Persist the list atomically.
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::config_path())
    }

    fn save_to(&self, path: &Path) -> Result<(), String> {
        let parent = path
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        let json = serde_json::to_string_pretty(&self.entries)
            .map_err(|error| format!("cannot serialise recent documents: {error}"))?;
        let file_name = path.file_name().map_or_else(
            || "recent.json".to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let temporary = parent.join(format!(".{file_name}.tmp.{}", std::process::id()));
        std::fs::write(&temporary, json)
            .map_err(|error| format!("cannot write {}: {error}", temporary.display()))?;
        std::fs::rename(&temporary, path).map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            format!("cannot replace {}: {error}", path.display())
        })
    }

    /// Remember a document path, moving it to the front and deduplicating.
    pub fn record(&mut self, path: &Path) {
        if is_autosave_sidecar(path) {
            return;
        }
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.entries.retain(|entry| entry != &path);
        self.entries.insert(0, path);
        self.entries.truncate(MAX_RECENT);
    }

    /// Current entries that still exist on disk, newest first.
    #[must_use]
    pub fn existing_entries(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter(|entry| entry.is_file())
            .cloned()
            .collect()
    }

    /// Forget every remembered document.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

fn is_autosave_sidecar(path: &Path) -> bool {
    path.file_name()
        .map(|name| {
            name.to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".autosave")
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"x").unwrap();
        path
    }

    #[test]
    fn record_deduplicates_and_moves_to_front() {
        let directory = tempfile::tempdir().unwrap();
        let a = touch(directory.path(), "a.skrivelio");
        let b = touch(directory.path(), "b.skrivelio");
        let mut recent = RecentFiles::default();
        recent.record(&a);
        recent.record(&b);
        recent.record(&a);
        assert_eq!(
            recent.existing_entries(),
            vec![a.canonicalize().unwrap(), b.canonicalize().unwrap()]
        );
    }

    #[test]
    fn record_truncates_to_ten_and_ignores_autosave_sidecars() {
        let directory = tempfile::tempdir().unwrap();
        let mut recent = RecentFiles::default();
        for index in 0..12 {
            let path = touch(directory.path(), &format!("doc{index}.skrivelio"));
            recent.record(&path);
        }
        assert_eq!(recent.existing_entries().len(), MAX_RECENT);
        let names: Vec<String> = recent
            .existing_entries()
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.first().map(String::as_str), Some("doc11.skrivelio"));
        assert_eq!(names.last().map(String::as_str), Some("doc2.skrivelio"));
        recent.record(&directory.path().join("ignored.skrivelio.autosave"));
        assert_eq!(recent.entries.len(), MAX_RECENT);
    }

    #[test]
    fn json_save_load_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("recent.json");
        let first = touch(directory.path(), "first.skrivelio");
        let second = touch(directory.path(), "second.techdoc");
        let mut recent = RecentFiles::default();
        recent.record(&first);
        recent.record(&second);
        recent.save_to(&config).unwrap();
        let loaded = RecentFiles::load_from(&config).unwrap();
        assert_eq!(
            loaded.existing_entries(),
            vec![
                second.canonicalize().unwrap(),
                first.canonicalize().unwrap()
            ]
        );
    }

    #[test]
    fn existing_entries_filter_missing_files() {
        let directory = tempfile::tempdir().unwrap();
        let present = touch(directory.path(), "present.skrivelio");
        let missing = directory.path().join("missing.skrivelio");
        let mut recent = RecentFiles::default();
        recent.record(&missing);
        recent.record(&present);
        assert_eq!(
            recent.existing_entries(),
            vec![present.canonicalize().unwrap()]
        );
        recent.clear();
        assert!(recent.existing_entries().is_empty());
    }

    #[test]
    fn corrupt_or_missing_config_loads_empty() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("none.json");
        assert!(RecentFiles::load_from(&missing)
            .unwrap()
            .existing_entries()
            .is_empty());
        let corrupt = directory.path().join("bad.json");
        fs::write(&corrupt, b"not json").unwrap();
        assert!(RecentFiles::load_from(&corrupt).is_err());
    }
}
