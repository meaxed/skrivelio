//! Content-addressed SVG cache: bounded memory LRU plus an optional disk directory.

use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

/// Default in-memory entry limit.
pub const DEFAULT_MEMORY_LIMIT: usize = 512;

/// Content-addressed SVG cache.
#[derive(Debug)]
pub struct MathCache {
    root: Option<PathBuf>,
    memory_limit: usize,
    memory: HashMap<String, String>,
    order: VecDeque<String>,
    /// Number of cache hits.
    pub hits: u64,
    /// Number of cache misses.
    pub misses: u64,
}

impl MathCache {
    /// Create a cache. `root` is an optional disk-cache directory.
    #[must_use]
    pub fn new(root: Option<PathBuf>, memory_limit: usize) -> Self {
        let root = root.filter(|root| fs::create_dir_all(root).is_ok());
        Self {
            root,
            memory_limit: memory_limit.max(1),
            memory: HashMap::new(),
            order: VecDeque::new(),
            hits: 0,
            misses: 0,
        }
    }

    /// Cache using the default disk directory and memory limit.
    #[must_use]
    pub fn default_location() -> Self {
        Self::new(Some(default_cache_dir()), DEFAULT_MEMORY_LIMIT)
    }

    /// Cache without a disk directory.
    #[must_use]
    pub fn memory_only(memory_limit: usize) -> Self {
        Self::new(None, memory_limit)
    }

    /// Content key: SHA-256 of the canonical `(tex, display)` pair.
    #[must_use]
    pub fn key(tex: &str, display: bool) -> String {
        let payload = serde_json::json!({ "tex": tex, "display": display });
        let bytes = serde_json::to_vec(&payload).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        format!("{:x}", hasher.finalize())
    }

    /// Look up a key in memory, then on disk.
    pub fn get(&mut self, key: &str) -> Option<String> {
        if let Some(svg) = self.memory.get(key).cloned() {
            self.touch(key);
            self.hits += 1;
            return Some(svg);
        }
        if let Some(root) = &self.root {
            if let Ok(svg) = fs::read_to_string(root.join(format!("{key}.svg"))) {
                if !svg.is_empty() {
                    self.remember(key, &svg);
                    self.hits += 1;
                    return Some(svg);
                }
            }
        }
        self.misses += 1;
        None
    }

    /// Store an SVG in memory and on disk.
    pub fn put(&mut self, key: &str, svg: &str) {
        self.remember(key, svg);
        let Some(root) = &self.root else {
            return;
        };
        let path = root.join(format!("{key}.svg"));
        let temp = root.join(format!(".{key}.tmp"));
        if fs::write(&temp, svg).is_ok() {
            let _ = fs::rename(&temp, &path);
        }
    }

    /// Number of in-memory entries.
    #[must_use]
    pub fn memory_size(&self) -> usize {
        self.memory.len()
    }

    /// Optional disk-cache directory.
    #[must_use]
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    fn touch(&mut self, key: &str) {
        self.order.retain(|entry| entry != key);
        self.order.push_back(key.to_string());
    }

    fn remember(&mut self, key: &str, svg: &str) {
        self.memory.insert(key.to_string(), svg.to_string());
        self.touch(key);
        while self.memory.len() > self.memory_limit {
            if let Some(oldest) = self.order.pop_front() {
                self.memory.remove(&oldest);
            }
        }
    }
}

/// Default disk cache directory.
#[must_use]
pub fn default_cache_dir() -> PathBuf {
    if let Ok(base) = std::env::var("XDG_CACHE_HOME") {
        if !base.is_empty() {
            return PathBuf::from(base).join("skrivelio").join("math");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join(".cache")
        .join("skrivelio")
        .join("math")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_deterministic_and_include_display() {
        let a = MathCache::key(r"\sum M", false);
        let b = MathCache::key(r"\sum M", false);
        let c = MathCache::key(r"\sum M", true);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 64);
    }

    #[test]
    fn memory_lru_is_bounded() {
        let mut cache = MathCache::memory_only(2);
        cache.put("a", "A");
        cache.put("b", "B");
        assert_eq!(cache.get("a").as_deref(), Some("A"));
        cache.put("c", "C");
        assert_eq!(cache.memory_size(), 2);
        assert_eq!(cache.get("b"), None);
        assert_eq!(cache.get("a").as_deref(), Some("A"));
        assert_eq!(cache.get("c").as_deref(), Some("C"));
    }

    #[test]
    fn disk_cache_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = MathCache::new(Some(dir.path().to_path_buf()), 2);
        cache.put("key", "<svg/>");
        assert!(dir.path().join("key.svg").exists());
        let mut second = MathCache::new(Some(dir.path().to_path_buf()), 2);
        assert_eq!(second.get("key").as_deref(), Some("<svg/>"));
        assert_eq!(second.hits, 1);
    }
}
