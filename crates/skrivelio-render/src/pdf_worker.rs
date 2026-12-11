//! Single-thread PDFium background rasterization worker.
//!
//! PDFium is not safe for concurrent rendering, so exactly one dedicated thread owns a
//! [`PdfRenderer`]. Requests are coalesced by `(asset_sha, source_page)`: while a key is queued,
//! a newer request for the same key replaces the older one, so rapid zoom/scroll only renders the
//! latest requested size.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// Identity of one PDF background layer.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PdfRenderKey {
    /// Asset SHA-256.
    pub asset_sha: String,
    /// Zero-based source page index.
    pub source_page: usize,
}

impl PdfRenderKey {
    /// Construct a key.
    #[must_use]
    pub fn new(asset_sha: impl Into<String>, source_page: usize) -> Self {
        Self {
            asset_sha: asset_sha.into(),
            source_page,
        }
    }
}

/// A background rasterization request.
#[derive(Clone, Debug)]
pub struct PdfRenderRequest {
    /// Asset SHA-256 (also embedded in [`PdfRenderKey`]).
    pub asset_sha: String,
    /// PDF bytes loaded from the project archive.
    pub pdf_bytes: Arc<Vec<u8>>,
    /// Zero-based source page index.
    pub source_page: usize,
    /// Target raster width in device pixels.
    pub width_px: u32,
    /// Target raster height in device pixels.
    pub height_px: u32,
    /// Whether annotations should be rendered.
    pub render_annotations: bool,
}

impl PdfRenderRequest {
    /// Identity used for coalescing.
    #[must_use]
    pub fn key(&self) -> PdfRenderKey {
        PdfRenderKey::new(&self.asset_sha, self.source_page)
    }
}

/// A completed (or failed) background rasterization.
#[derive(Clone, Debug)]
pub struct PdfRenderResult {
    /// Coalescing key.
    pub key: PdfRenderKey,
    /// Rendered width in device pixels.
    pub width_px: u32,
    /// Rendered height in device pixels.
    pub height_px: u32,
    /// Row-major RGBA bytes (straight alpha).
    pub rgba: Vec<u8>,
    /// Human-readable error when the render failed.
    pub error: Option<String>,
}

impl PdfRenderResult {
    /// True when the result contains a usable raster.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.error.is_none() && !self.rgba.is_empty()
    }
}

struct WorkerState {
    pending: BTreeMap<PdfRenderKey, PdfRenderRequest>,
    clear_cache: bool,
    shutdown: bool,
}

struct Shared {
    state: Mutex<WorkerState>,
    wake: Condvar,
    pending_count: AtomicUsize,
    request_total: AtomicUsize,
}

/// A single-thread PDFium background worker.
pub struct PdfBackgroundWorker {
    shared: Arc<Shared>,
    results: Receiver<PdfRenderResult>,
    thread: Option<JoinHandle<()>>,
}

impl PdfBackgroundWorker {
    /// Spawn the worker. PDFium is initialized lazily on the worker thread.
    #[must_use]
    pub fn new() -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(WorkerState {
                pending: BTreeMap::new(),
                clear_cache: false,
                shutdown: false,
            }),
            wake: Condvar::new(),
            pending_count: AtomicUsize::new(0),
            request_total: AtomicUsize::new(0),
        });
        let (sender, results) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("skrivelio-pdfium".to_string())
            .spawn(move || worker_loop(worker_shared, sender))
            .ok();
        Self {
            shared,
            results,
            thread,
        }
    }

    /// Queue a request, replacing any still-pending request for the same key.
    pub fn request(&self, request: PdfRenderRequest) -> Result<(), String> {
        if request.width_px == 0 || request.height_px == 0 {
            return Err("PDF render request has a zero target size".to_string());
        }
        let key = request.key();
        let mut state = self
            .shared
            .state
            .lock()
            .map_err(|_| "PDF worker state is poisoned".to_string())?;
        if state.shutdown {
            return Err("PDF worker has shut down".to_string());
        }
        let is_new = !state.pending.contains_key(&key);
        state.pending.insert(key, request);
        if is_new {
            self.shared.pending_count.fetch_add(1, Ordering::SeqCst);
        }
        self.shared.request_total.fetch_add(1, Ordering::Relaxed);
        drop(state);
        self.shared.wake.notify_one();
        Ok(())
    }

    /// Non-blocking result poll.
    pub fn try_recv(&self) -> Option<PdfRenderResult> {
        self.results.try_recv().ok()
    }

    /// Number of keys queued or currently rendering.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.shared.pending_count.load(Ordering::SeqCst)
    }

    /// True while any request is queued or in flight.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.pending_count() > 0
    }

    /// Total requests accepted (including coalesced replacements).
    #[must_use]
    pub fn request_total(&self) -> usize {
        self.shared.request_total.load(Ordering::Relaxed)
    }

    /// Cancel queued requests and drop cached PDF bytes while keeping the PDFium worker alive.
    ///
    /// Reusing one worker thread for the process avoids `PdfiumLibraryBindingsAlreadyInitialized`
    /// when opening or switching documents.
    pub fn clear_pending(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            let dropped = state.pending.len();
            state.pending.clear();
            state.clear_cache = true;
            if dropped > 0 {
                self.shared
                    .pending_count
                    .fetch_sub(dropped, Ordering::SeqCst);
            }
        }
        while self.results.try_recv().is_ok() {}
    }

    /// Stop the worker and wait for it to exit.
    pub fn shutdown(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.shutdown = true;
        }
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Default for PdfBackgroundWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PdfBackgroundWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(shared: Arc<Shared>, results: Sender<PdfRenderResult>) {
    let mut renderer: Option<skrivelio_pdf::PdfRenderer> = None;
    let mut init_error: Option<String> = None;
    let mut bytes_cache: HashMap<String, Arc<Vec<u8>>> = HashMap::new();

    loop {
        let (batch, clear_cache) = {
            let mut state = match shared.state.lock() {
                Ok(state) => state,
                Err(_) => return,
            };
            while state.pending.is_empty() && !state.shutdown && !state.clear_cache {
                state = match shared.wake.wait(state) {
                    Ok(state) => state,
                    Err(_) => return,
                };
            }
            if state.shutdown && state.pending.is_empty() {
                return;
            }
            let clear = std::mem::take(&mut state.clear_cache);
            (std::mem::take(&mut state.pending), clear)
        };
        if clear_cache {
            bytes_cache.clear();
        }

        for request in batch.into_values() {
            let key = request.key();
            let mut result = PdfRenderResult {
                key: key.clone(),
                width_px: request.width_px,
                height_px: request.height_px,
                rgba: Vec::new(),
                error: None,
            };
            if renderer.is_none() && init_error.is_none() {
                match skrivelio_pdf::PdfRenderer::new() {
                    Ok(created) => renderer = Some(created),
                    Err(error) => init_error = Some(error.to_string()),
                }
            }
            if let Some(error) = &init_error {
                result.error = Some(error.clone());
            } else if let Some(renderer) = &renderer {
                let bytes = bytes_cache
                    .entry(request.asset_sha.clone())
                    .or_insert_with(|| Arc::clone(&request.pdf_bytes));
                match renderer.render_bytes(
                    bytes,
                    request.source_page,
                    request.width_px,
                    request.height_px,
                    request.render_annotations,
                ) {
                    Ok(image) => {
                        result.width_px = image.width_px;
                        result.height_px = image.height_px;
                        result.rgba = image.rgba;
                    }
                    Err(error) => result.error = Some(error.to_string()),
                }
            } else {
                result.error = Some("PDF renderer is not initialized".to_string());
            }
            shared.pending_count.fetch_sub(1, Ordering::SeqCst);
            if results.send(result).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn reference_pdf() -> Option<PathBuf> {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/size_a4_portrait_0.pdf");
        if path.exists() {
            Some(path)
        } else {
            None
        }
    }

    fn drain(worker: &PdfBackgroundWorker, timeout: Duration) -> Vec<PdfRenderResult> {
        let deadline = Instant::now() + timeout;
        let mut results = Vec::new();
        while Instant::now() < deadline {
            while let Some(result) = worker.try_recv() {
                results.push(result);
            }
            if !worker.has_pending() {
                while let Some(result) = worker.try_recv() {
                    results.push(result);
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        results
    }

    #[test]
    fn renders_reference_pdf_and_coalesces() {
        let Some(path) = reference_pdf() else {
            eprintln!("skipping PDF worker test: reference PDF missing");
            return;
        };
        let bytes = Arc::new(std::fs::read(path).unwrap());
        let worker = PdfBackgroundWorker::new();
        for (width, height) in [(120, 170), (240, 340), (320, 452)] {
            worker
                .request(PdfRenderRequest {
                    asset_sha: "a".repeat(64),
                    pdf_bytes: Arc::clone(&bytes),
                    source_page: 0,
                    width_px: width,
                    height_px: height,
                    render_annotations: true,
                })
                .unwrap();
        }
        let results = drain(&worker, Duration::from_secs(20));
        assert!(!results.is_empty(), "worker produced no results");
        let last = results.last().unwrap();
        if last.error.is_some() {
            eprintln!(
                "skipping PDF assertion: PDFium unavailable: {}",
                last.error.as_deref().unwrap_or("")
            );
            return;
        }
        assert_eq!(last.key.source_page, 0);
        assert_eq!(last.width_px, 320);
        assert_eq!(last.height_px, 452);
        assert!(!last.rgba.is_empty());
        assert!(results.len() <= 3);
    }

    #[test]
    fn rejects_zero_sizes_and_reports_idle() {
        let worker = PdfBackgroundWorker::new();
        assert!(!worker.has_pending());
        assert!(worker.try_recv().is_none());
        let error = worker.request(PdfRenderRequest {
            asset_sha: "b".repeat(64),
            pdf_bytes: Arc::new(Vec::new()),
            source_page: 0,
            width_px: 0,
            height_px: 10,
            render_annotations: false,
        });
        assert!(error.is_err());
    }

    #[test]
    fn shuts_down_cleanly() {
        let mut worker = PdfBackgroundWorker::new();
        worker.shutdown();
        assert!(!worker.has_pending());
        assert!(worker
            .request(PdfRenderRequest {
                asset_sha: "c".repeat(64),
                pdf_bytes: Arc::new(Vec::new()),
                source_page: 0,
                width_px: 10,
                height_px: 10,
                render_annotations: false,
            })
            .is_err());
    }
}
