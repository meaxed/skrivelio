//! Persistent MathJax worker client speaking JSON lines over stdio.
//!
//! The child process is restarted automatically after an unexpected exit, requests have a
//! configurable timeout, and successful SVGs pass through a content-addressed cache.

use crate::cache::MathCache;
use crate::error::MathError;
use crate::metrics::{expression_from_svg, inner_svg};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// MathJax version expected by the protocol.
pub const MATHJAX_VERSION: &str = "3.2.2";
/// Default request/startup timeout.
pub const DEFAULT_TIMEOUT_SECS: f64 = 20.0;
/// Maximum number of automatic restarts before requests fail.
const MAX_RESTARTS: u32 = 3;

/// A rendered expression: self-contained SVG plus metrics.
#[derive(Clone, Debug, PartialEq)]
pub struct MathExpression {
    /// Authoritative LaTeX source.
    pub tex: String,
    /// Whether the expression was requested in display mode.
    pub display: bool,
    /// Self-contained MathJax SVG.
    pub svg: String,
    /// Parsed metrics.
    pub metrics: crate::MathMetrics,
    /// SHA-256 content key.
    pub key: String,
    /// MathJax error message when the TeX was invalid.
    pub error: Option<String>,
}

impl MathExpression {
    /// Return the SVG with `currentColor` replaced by `hex_color`.
    ///
    /// Black (`#000`, `#000000`, `black`, empty) is left unchanged, matching the reference client.
    #[must_use]
    pub fn colored(&self, hex_color: &str) -> String {
        if matches!(
            hex_color.to_ascii_lowercase().as_str(),
            "#000" | "#000000" | "black" | ""
        ) {
            return self.svg.clone();
        }
        self.svg.replace("currentColor", hex_color)
    }
}

enum ReaderMessage {
    Line(String),
    Eof(String),
}

#[derive(Debug)]
enum ReadError {
    Timeout,
    Eof(String),
}

struct Worker {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    lines: Receiver<ReaderMessage>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Worker {
    fn read_response(&mut self, request_id: u64, timeout: Duration) -> Result<Value, ReadError> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ReadError::Timeout);
            }
            match self.lines.recv_timeout(remaining) {
                Ok(ReaderMessage::Line(line)) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                        continue;
                    };
                    if value.get("id").and_then(Value::as_u64) == Some(request_id) {
                        return Ok(value);
                    }
                }
                Ok(ReaderMessage::Eof(message)) => return Err(ReadError::Eof(message)),
                Err(RecvTimeoutError::Timeout) => return Err(ReadError::Timeout),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ReadError::Eof("reader thread stopped".to_string()))
                }
            }
        }
    }
}

/// Persistent MathJax client with cache and automatic restart.
pub struct MathClient {
    script: PathBuf,
    node: String,
    timeout: Duration,
    cache: MathCache,
    memory_limit: usize,
    worker: Option<Worker>,
    next_id: u64,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    mathjax_version: Option<String>,
    /// Number of child processes spawned.
    pub spawn_count: u64,
    /// Number of successful service round-trips.
    pub request_count: u64,
    /// Number of automatic restarts attempted.
    pub restarts: u32,
}

impl Default for MathClient {
    fn default() -> Self {
        Self::new()
    }
}

impl MathClient {
    /// Create a client using the default script, Node executable and cache location.
    #[must_use]
    pub fn new() -> Self {
        let script = std::env::var("SKRIVELIO_MATHSVC_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|_| default_script_path());
        Self {
            script,
            node: "node".to_string(),
            timeout: Duration::from_secs_f64(DEFAULT_TIMEOUT_SECS),
            cache: MathCache::default_location(),
            memory_limit: crate::cache::DEFAULT_MEMORY_LIMIT,
            worker: None,
            next_id: 1,
            stderr_tail: Arc::new(Mutex::new(VecDeque::new())),
            mathjax_version: None,
            spawn_count: 0,
            request_count: 0,
            restarts: 0,
        }
    }

    /// Override the `mathsvc.mjs` path.
    #[must_use]
    pub fn with_script(mut self, path: impl Into<PathBuf>) -> Self {
        self.script = path.into();
        self
    }

    /// Override the Node executable.
    #[must_use]
    pub fn with_node(mut self, node: impl Into<String>) -> Self {
        self.node = node.into();
        self
    }

    /// Override the request/startup timeout.
    #[must_use]
    pub fn with_timeout_secs(mut self, seconds: f64) -> Self {
        self.timeout = Duration::from_secs_f64(seconds);
        self
    }

    /// Override the disk-cache directory (`None` disables the disk cache).
    #[must_use]
    pub fn with_cache_dir(mut self, directory: Option<PathBuf>) -> Self {
        self.cache = MathCache::new(directory, self.memory_limit);
        self
    }

    /// Disable the disk cache.
    #[must_use]
    pub fn without_disk_cache(self) -> Self {
        self.with_cache_dir(None)
    }

    /// Override the in-memory cache limit.
    #[must_use]
    pub fn with_memory_limit(mut self, limit: usize) -> Self {
        self.memory_limit = limit.max(1);
        self.cache = MathCache::new(self.cache.root().map(Path::to_path_buf), self.memory_limit);
        self
    }

    /// Configured service script.
    #[must_use]
    pub fn script(&self) -> &Path {
        &self.script
    }

    /// Number of cache hits.
    #[must_use]
    pub fn cache_hits(&self) -> u64 {
        self.cache.hits
    }

    /// Number of cache misses.
    #[must_use]
    pub fn cache_misses(&self) -> u64 {
        self.cache.misses
    }

    /// MathJax version reported at startup, if the worker has started.
    #[must_use]
    pub fn mathjax_version(&self) -> Option<&str> {
        self.mathjax_version.as_deref()
    }

    /// Whether a live child process exists.
    #[must_use]
    pub fn is_running(&mut self) -> bool {
        match &mut self.worker {
            Some(worker) => matches!(worker.child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Last stderr lines from the worker (most recent last).
    #[must_use]
    pub fn stderr_tail(&self) -> String {
        let tail = self
            .stderr_tail
            .lock()
            .map(|lines| lines.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        tail.join(" | ")
    }

    /// Start the worker if it is not already running.
    pub fn start(&mut self) -> Result<(), MathError> {
        self.ensure_worker()
    }

    /// Resolve an expression through the cache or the MathJax worker.
    pub fn expression(&mut self, tex: &str, display: bool) -> Result<MathExpression, MathError> {
        if tex.trim().is_empty() {
            return Err(MathError::EmptySource);
        }
        let key = MathCache::key(tex, display);
        if let Some(svg) = self.cache.get(&key) {
            return expression_from_svg(tex, &svg, display, &key);
        }
        let svg = self.request_svg(tex, display)?;
        self.cache.put(&key, &svg);
        expression_from_svg(tex, &svg, display, &key)
    }

    /// Request a raw inner SVG from the worker.
    pub fn request_svg(&mut self, tex: &str, display: bool) -> Result<String, MathError> {
        if tex.trim().is_empty() {
            return Err(MathError::EmptySource);
        }
        let request_id = self.next_id;
        self.next_id += 1;
        for _attempt in 0..2 {
            self.ensure_worker()?;
            let request = json!({ "id": request_id, "tex": tex, "display": display });
            let mut line = serde_json::to_vec(&request)
                .map_err(|error| MathError::Protocol(error.to_string()))?;
            line.push(b'\n');
            let write_result = {
                let Some(worker) = self.worker.as_mut() else {
                    return Err(MathError::NotRunning(String::new()));
                };
                worker
                    .stdin
                    .write_all(&line)
                    .and_then(|()| worker.stdin.flush())
            };
            if let Err(error) = write_result {
                self.kill_worker();
                return Err(MathError::Write(error.to_string()));
            }
            let outcome = {
                let Some(worker) = self.worker.as_mut() else {
                    return Err(MathError::NotRunning(String::new()));
                };
                worker.read_response(request_id, self.timeout)
            };
            match outcome {
                Ok(value) => {
                    if let Some(error) = value.get("error") {
                        let message = error
                            .as_str()
                            .map_or_else(|| error.to_string(), ToString::to_string);
                        return Err(MathError::Mathjax(message));
                    }
                    let svg = value
                        .get("svg")
                        .and_then(Value::as_str)
                        .ok_or_else(|| MathError::Protocol("response has no svg".to_string()))?;
                    self.request_count += 1;
                    return inner_svg(svg);
                }
                Err(ReadError::Timeout) => {
                    self.kill_worker();
                    return Err(MathError::Timeout);
                }
                Err(ReadError::Eof(_message)) => {
                    self.kill_worker();
                    self.restarts += 1;
                    if self.restarts > MAX_RESTARTS {
                        let detail = self.stderr_tail();
                        return Err(MathError::NotRunning(if detail.is_empty() {
                            String::new()
                        } else {
                            format!(": {detail}")
                        }));
                    }
                }
            }
        }
        let detail = self.stderr_tail();
        Err(MathError::NotRunning(if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        }))
    }

    /// Stop the worker.
    pub fn close(&mut self) {
        self.kill_worker();
    }

    fn kill_worker(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            let _ = worker.child.kill();
            let _ = worker.child.wait();
        }
    }

    fn ensure_worker(&mut self) -> Result<(), MathError> {
        if let Some(worker) = &mut self.worker {
            if matches!(worker.child.try_wait(), Ok(None)) {
                return Ok(());
            }
            self.kill_worker();
            self.restarts += 1;
            if self.restarts > MAX_RESTARTS {
                let detail = self.stderr_tail();
                return Err(MathError::NotRunning(if detail.is_empty() {
                    String::new()
                } else {
                    format!(": {detail}")
                }));
            }
        }
        let (worker, ready) = spawn_worker(
            &self.script,
            &self.node,
            self.timeout,
            Arc::clone(&self.stderr_tail),
        )?;
        self.mathjax_version = ready
            .get("mathjax")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        self.worker = Some(worker);
        self.spawn_count += 1;
        Ok(())
    }
}

impl Drop for MathClient {
    fn drop(&mut self) {
        self.kill_worker();
    }
}

/// Resolve the default `mathsvc.mjs` location (installed share dir or workspace checkout).
#[must_use]
pub fn default_script_path() -> PathBuf {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(prefix) = exe.parent().and_then(Path::parent) {
            candidates.push(prefix.join("share/skrivelio/mathsvc/mathsvc.mjs"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(PathBuf::from(home).join(".local/share/skrivelio/mathsvc/mathsvc.mjs"));
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let workspace_script = workspace.join("mathsvc/mathsvc.mjs");
    candidates.push(workspace_script.clone());
    candidates.push(PathBuf::from("mathsvc/mathsvc.mjs"));

    for candidate in candidates {
        if candidate.is_file() {
            return candidate;
        }
    }
    workspace_script
}

fn spawn_worker(
    script: &Path,
    node: &str,
    timeout: Duration,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
) -> Result<(Worker, Value), MathError> {
    if !script.exists() {
        return Err(MathError::ScriptNotFound(script.display().to_string()));
    }
    if !script
        .parent()
        .map(|parent| parent.join("node_modules").join("mathjax-full").exists())
        .unwrap_or(false)
    {
        return Err(MathError::MathjaxNotInstalled);
    }
    let mut command = Command::new(node);
    command
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(parent) = script.parent() {
        command.current_dir(parent);
    }
    let mut child = command
        .spawn()
        .map_err(|error| MathError::Io(error.to_string()))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| MathError::Io("child stdin unavailable".to_string()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| MathError::Io("child stdout unavailable".to_string()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| MathError::Io("child stderr unavailable".to_string()))?;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(line) => {
                    if sender.send(ReaderMessage::Line(line)).is_err() {
                        return;
                    }
                }
                Err(error) => {
                    let _ = sender.send(ReaderMessage::Eof(error.to_string()));
                    return;
                }
            }
        }
        let _ = sender.send(ReaderMessage::Eof("stdout closed".to_string()));
    });
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines() {
            let Ok(line) = line else {
                return;
            };
            if let Ok(mut tail) = stderr_tail.lock() {
                tail.push_back(line);
                while tail.len() > 50 {
                    tail.pop_front();
                }
            }
        }
    });
    let mut worker = Worker {
        child,
        stdin: BufWriter::new(stdin),
        lines: receiver,
    };
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let _ = worker.child.kill();
            let _ = worker.child.wait();
            return Err(MathError::NotReady);
        }
        match worker.lines.recv_timeout(remaining) {
            Ok(ReaderMessage::Line(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if value.get("ready").and_then(Value::as_bool) == Some(true) {
                    return Ok((worker, value));
                }
            }
            Ok(ReaderMessage::Eof(message)) => {
                let _ = worker.child.kill();
                let _ = worker.child.wait();
                return Err(MathError::NotRunning(message));
            }
            Err(RecvTimeoutError::Timeout) => {
                let _ = worker.child.kill();
                let _ = worker.child.wait();
                return Err(MathError::NotReady);
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = worker.child.kill();
                let _ = worker.child.wait();
                return Err(MathError::NotRunning("reader thread stopped".to_string()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_script() -> Option<PathBuf> {
        let path = default_script_path();
        if path.exists()
            && path
                .parent()
                .unwrap()
                .join("node_modules/mathjax-full")
                .exists()
        {
            Some(path)
        } else {
            None
        }
    }

    #[test]
    fn live_round_trip_and_cache_hits() {
        let Some(script) = reference_script() else {
            eprintln!("skipping live math test: reference mathsvc not available");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut client = MathClient::new()
            .with_script(script)
            .with_cache_dir(Some(dir.path().to_path_buf()));
        client.start().expect("start worker");
        assert_eq!(client.mathjax_version(), Some(MATHJAX_VERSION));
        let expressions = [
            "x",
            r"\frac{a}{b}",
            r"\int_0^\infty e^{-x^2}\,dx",
            r"\sum M_{i,A}=0",
            r"\alpha + \beta",
        ];
        let mut first = Vec::new();
        for tex in expressions {
            let expr = client.expression(tex, false).expect("render");
            assert!(expr.metrics.view_w > 0.0);
            assert!(expr.metrics.view_h > 0.0);
            assert!(expr.error.is_none());
            first.push(expr);
        }
        assert_eq!(client.request_count, 5);
        assert_eq!(client.spawn_count, 1);
        let mut second = Vec::new();
        for tex in expressions {
            let expr = client.expression(tex, false).expect("cached render");
            second.push(expr);
        }
        assert_eq!(client.request_count, 5, "cache hits must not invoke Node");
        for (left, right) in first.iter().zip(&second) {
            assert_eq!(left.key, right.key);
            assert_eq!(left.metrics, right.metrics);
            assert_eq!(left.svg, right.svg);
        }
    }

    #[test]
    fn live_invalid_tex_returns_structured_error() {
        let Some(script) = reference_script() else {
            eprintln!("skipping live math test: reference mathsvc not available");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut client = MathClient::new()
            .with_script(script)
            .with_cache_dir(Some(dir.path().to_path_buf()));
        // MathJax renders a missing brace as an mmerror node carrying data-mjx-error.
        let expr = client
            .expression(r"\frac{", false)
            .expect("MathJax error node");
        assert!(expr.error.is_some(), "expected a MathJax error message");
        assert!(expr.svg.contains("data-mjx-error"));
        assert!(expr.metrics.view_w > 0.0);

        // Unknown control words are rendered as red literal text by MathJax v3.2.2, not errors.
        let literal = client
            .expression(r"\invalidcmd", false)
            .expect("unknown command renders as text");
        assert!(literal.svg.contains("fill=\"red\""));
    }

    #[test]
    fn empty_source_is_rejected_without_spawning() {
        let mut client = MathClient::new().with_script("/nonexistent/mathsvc.mjs");
        assert!(matches!(
            client.expression("   ", false),
            Err(MathError::EmptySource)
        ));
        assert_eq!(client.spawn_count, 0);
    }

    #[test]
    fn missing_script_is_reported() {
        let mut client = MathClient::new().with_script("/nonexistent/mathsvc.mjs");
        assert!(matches!(client.start(), Err(MathError::ScriptNotFound(_))));
    }
}
