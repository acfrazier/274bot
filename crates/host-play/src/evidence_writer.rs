//! Shared background PNG+JSON evidence writer for the live harness.
//!
//! Live-cell evidence captures used to PNG-encode and write files inside the
//! slot's observe hook: `write_teller_png` built a renderer, rasterised a
//! frame, encoded the PNG and wrote it on the slot thread, adding ~90 ms
//! frame hitches that looked like product stalls. This module moves the
//! encode and the file writes to one background thread per cell.
//!
//! The slot thread does only what needs the client: render (or take an
//! already-rendered frame) into native pixmap words, then [`EvidenceWriter::submit`]
//! hands the pixels plus the JSON receipt to the writer. The writer converts,
//! encodes, writes the PNG and its sidecar, fsyncs both, and records the
//! outcome where the hook polls it. At cell end the existing `capture_written`
//! poll loops are the bounded flush: they only observe completion once the
//! files are durable.
//!
//! When the bounded queue is full, `submit` blocks briefly (bounded by
//! [`WriterConfig::submit_wait()`]) and then drops with a counted error rather
//! than stalling the slot: a dropped terminal capture must fail the cell
//! loudly like any other capture error, never stall it silently. Drops,
//! failures and writes are counted ([`EvidenceWriter::stats`]) and logged.

use client::render::backend::ReadbackPermit;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

mod capture;
mod rgba;

/// How many captures may wait for the background thread.
pub const DEFAULT_QUEUE_BOUND: usize = 8;
/// How long `submit` waits for queue space before it drops with an error.
pub const DEFAULT_SUBMIT_WAIT: Duration = Duration::from_secs(2);
/// Default bound for [`EvidenceWriter::flush`] and test-thread captures.
pub const DEFAULT_FLUSH_WAIT: Duration = Duration::from_secs(30);

/// PNG colour layout. Every site uses RGBA except `web_cut_live`, whose
/// historic captures are RGB; the writer preserves each site's layout so
/// file bytes stay identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PngColor {
    Rgba,
    Rgb,
}

/// Records a PNG failure under the site's own receipt key (bank core uses
/// `png_error`, the mage teller uses `image.error`).
pub type ReceiptErrorPatch = Box<dyn Fn(&mut serde_json::Value, &str) + Send>;

pub struct EvidenceSidecar {
    pub path: PathBuf,
    pub receipt: serde_json::Value,
    pub patch_error: Option<ReceiptErrorPatch>,
}

/// One capture handed to the background thread.
pub struct EvidenceRequest {
    pub png_path: PathBuf,
    pub width: u32,
    pub height: u32,
    /// Native pixmap words, row-major. Converted off the slot thread.
    pub pixels: Vec<i32>,
    pub color: PngColor,
    pub sidecar: Option<EvidenceSidecar>,
}

/// The pixels of one RGBA capture: its size and row-major RGBA bytes.
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// One owned RGBA capture handed to the background thread.
pub struct RgbaEvidenceRequest {
    png_path: PathBuf,
    sidecar_path: PathBuf,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    snapshot_json: String,
    #[cfg(feature = "render-diagnostics")]
    diagnostic_label: String,
    #[cfg(feature = "render-diagnostics")]
    pixel_roi: Option<client::render::diagnostics::PixelRoiShotBind>,
    readback_permit: ReadbackPermit,
}

impl RgbaEvidenceRequest {
    /// Create an owned RGBA capture request.
    pub fn new(
        png_path: PathBuf,
        sidecar_path: PathBuf,
        frame: RgbaFrame,
        snapshot_json: String,
        readback_permit: ReadbackPermit,
    ) -> Self {
        let RgbaFrame {
            width,
            height,
            rgba,
        } = frame;
        Self {
            png_path,
            sidecar_path,
            width,
            height,
            rgba,
            snapshot_json,
            #[cfg(feature = "render-diagnostics")]
            diagnostic_label: String::new(),
            #[cfg(feature = "render-diagnostics")]
            pixel_roi: None,
            readback_permit,
        }
    }

    /// Set the diagnostic label and pixel region for this capture.
    #[cfg(feature = "render-diagnostics")]
    pub fn with_diagnostics(
        mut self,
        diagnostic_label: String,
        pixel_roi: Option<client::render::diagnostics::PixelRoiShotBind>,
    ) -> Self {
        self.diagnostic_label = diagnostic_label;
        self.pixel_roi = pixel_roi;
        self
    }
}

/// The finished work for one capture. `error` is `None` only when the PNG
/// (and the sidecar, when present) are written and fsynced.
#[derive(Debug, Clone)]
pub struct EvidenceOutcome {
    width: u32,
    height: u32,
    png_bytes: u64,
    convert_ms: f64,
    encode_ms: f64,
    write_ms: f64,
    sync_ms: f64,
    error: Option<String>,
}

impl EvidenceOutcome {
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn png_bytes(&self) -> u64 {
        self.png_bytes
    }

    pub fn convert_ms(&self) -> f64 {
        self.convert_ms
    }

    pub fn encode_ms(&self) -> f64 {
        self.encode_ms
    }

    pub fn write_ms(&self) -> f64 {
        self.write_ms
    }

    pub fn sync_ms(&self) -> f64 {
        self.sync_ms
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn into_error(self) -> Option<String> {
        self.error
    }
}

/// Queue/drop counters. `dropped` counts queue-full submits; `failed` counts
/// captures the worker could not write.
#[derive(Debug, Clone, Copy, Default)]
pub struct WriterStats {
    pub submitted: u64,
    pub dropped: u64,
    pub failed: u64,
    pub written: u64,
}

#[cfg(test)]
#[derive(Default)]
struct WriteGate {
    entered: std::sync::Mutex<std::collections::HashSet<u64>>,
    entered_cv: std::sync::Condvar,
    released: std::sync::Mutex<std::collections::HashSet<u64>>,
    released_cv: std::sync::Condvar,
}

#[cfg(test)]
impl WriteGate {
    fn wait_before_write(&self, id: u64) {
        {
            let mut entered = self.entered.lock().expect("entered");
            entered.insert(id);
            self.entered_cv.notify_all();
        }
        let mut released = self.released.lock().expect("released");
        while !released.contains(&id) {
            released = self.released_cv.wait(released).expect("wait release");
        }
    }
}

/// Writer tuning. `bound == 0` drops every submit after `submit_wait`.
pub struct WriterConfig {
    bound: usize,
    submit_wait: Duration,
    /// Test-only gate the worker calls with the job id just before
    /// `write_capture`. Absent in non-test builds, so it costs nothing there.
    #[cfg(test)]
    before_write: Option<Arc<WriteGate>>,
}

impl WriterConfig {
    /// Create writer tuning with a queue bound and submit wait.
    pub fn new(bound: usize, submit_wait: Duration) -> Self {
        Self {
            bound,
            submit_wait,
            #[cfg(test)]
            before_write: None,
        }
    }

    pub fn bound(&self) -> usize {
        self.bound
    }

    pub fn submit_wait(&self) -> Duration {
        self.submit_wait
    }
}

impl std::fmt::Debug for WriterConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriterConfig")
            .field("bound", &self.bound)
            .field("submit_wait", &self.submit_wait)
            .finish()
    }
}

impl Default for WriterConfig {
    fn default() -> Self {
        Self::new(DEFAULT_QUEUE_BOUND, DEFAULT_SUBMIT_WAIT)
    }
}

struct JobSlot {
    outcome: parking_lot::Mutex<Option<EvidenceOutcome>>,
    ready: parking_lot::Condvar,
}

/// Handle to one submitted capture. Poll it from the observe hook; the
/// outcome is present only after the files are durable.
#[derive(Clone)]
pub struct EvidenceJob {
    id: u64,
    slot: Arc<JobSlot>,
}

impl EvidenceJob {
    fn completed(id: u64, outcome: EvidenceOutcome) -> Self {
        Self {
            id,
            slot: Arc::new(JobSlot {
                outcome: parking_lot::Mutex::new(Some(outcome)),
                ready: parking_lot::Condvar::new(),
            }),
        }
    }

    fn pending(id: u64) -> Self {
        Self {
            id,
            slot: Arc::new(JobSlot {
                outcome: parking_lot::Mutex::new(None),
                ready: parking_lot::Condvar::new(),
            }),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }
}

#[cfg_attr(
    feature = "render-diagnostics",
    expect(
        clippy::large_enum_variant,
        reason = "The bounded queue charges inline job storage and avoids one allocation per capture"
    )
)]
enum QueuedRequest {
    Native(EvidenceRequest),
    Rgba(RgbaEvidenceRequest),
}

impl QueuedRequest {
    fn png_path(&self) -> &PathBuf {
        match self {
            Self::Native(request) => &request.png_path,
            Self::Rgba(request) => &request.png_path,
        }
    }

    fn width(&self) -> u32 {
        match self {
            Self::Native(request) => request.width,
            Self::Rgba(request) => request.width,
        }
    }

    fn height(&self) -> u32 {
        match self {
            Self::Native(request) => request.height,
            Self::Rgba(request) => request.height,
        }
    }
}

struct QueuedJob {
    job: EvidenceJob,
    request: QueuedRequest,
}

struct WriterState {
    queue: VecDeque<QueuedJob>,
    /// Jobs popped by the worker but not yet finished.
    active: usize,
    next_id: u64,
    /// False once [`EvidenceWriter`] is dropped; the worker drains first.
    alive: bool,
    stats: WriterStats,
}

struct WriterInner {
    state: parking_lot::Mutex<WriterState>,
    changed: parking_lot::Condvar,
    config: WriterConfig,
}

/// One background PNG+JSON evidence writer. Share one per cell across its
/// slots; the worker processes captures FIFO.
pub struct EvidenceWriter {
    inner: Arc<WriterInner>,
    thread: parking_lot::Mutex<Option<JoinHandle<()>>>,
}

impl EvidenceWriter {
    pub fn new(bound: usize) -> Self {
        Self::with_config(WriterConfig::new(bound, DEFAULT_SUBMIT_WAIT))
    }

    pub fn with_config(config: WriterConfig) -> Self {
        let inner = Arc::new(WriterInner {
            state: parking_lot::Mutex::new(WriterState {
                queue: VecDeque::new(),
                active: 0,
                next_id: 0,
                alive: true,
                stats: WriterStats::default(),
            }),
            changed: parking_lot::Condvar::new(),
            config,
        });
        let worker_inner = Arc::clone(&inner);
        let fallback_inner = Arc::clone(&inner);
        let thread = std::thread::Builder::new()
            .name("evidence-writer".into())
            .spawn(move || worker_loop(worker_inner))
            .unwrap_or_else(|_| {
                // The harness runs with threads available; a spawn failure
                // must still leave a usable writer whose submits fail
                // loudly instead of hanging the slot. Fall back to a thread
                // that only marks the writer dead.
                spawn_dead_writer_thread(fallback_inner)
            });
        Self {
            inner,
            thread: parking_lot::Mutex::new(Some(thread)),
        }
    }

    /// Hand native pixmap words plus their JSON receipt to the background thread.
    pub fn submit(&self, request: EvidenceRequest) -> EvidenceJob {
        self.submit_request(QueuedRequest::Native(request))
    }

    /// Hand owned RGBA bytes and their raw JSON sidecar to the background thread.
    pub fn submit_rgba(&self, request: RgbaEvidenceRequest) -> EvidenceJob {
        self.submit_request(QueuedRequest::Rgba(request))
    }

    fn submit_request(&self, request: QueuedRequest) -> EvidenceJob {
        let mut state = self.inner.state.lock();
        self.wait_for_queue_slot(&mut state);
        if !state.alive || state.queue.len() >= self.inner.config.bound {
            return self.drop_full_request(request, state);
        }
        self.enqueue_request(state, request)
    }

    /// Block until a queue slot frees or `submit_wait` elapses.
    fn wait_for_queue_slot(&self, state: &mut parking_lot::MutexGuard<'_, WriterState>) {
        let deadline = Instant::now() + self.inner.config.submit_wait;
        while state.alive && state.queue.len() >= self.inner.config.bound {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            self.inner.changed.wait_for(state, deadline - now);
        }
    }

    /// Queue is full (or the writer is dead): record the drop and hand back a
    /// completed job carrying the failure, releasing the request's buffers.
    fn drop_full_request(
        &self,
        request: QueuedRequest,
        mut state: parking_lot::MutexGuard<'_, WriterState>,
    ) -> EvidenceJob {
        state.stats.submitted += 1;
        state.stats.dropped += 1;
        let dropped = state.stats.dropped;
        let id = state.next_id;
        state.next_id += 1;
        let width = request.width();
        let height = request.height();
        let bound = self.inner.config.bound;
        let png_path = request.png_path().clone();
        drop(state);
        let message = format!(
            "evidence queue full (bound {}); capture {} dropped (dropped={dropped})",
            bound,
            png_path.display(),
        );
        println!(
            "evidence-dropped png={} dropped={dropped}",
            png_path.display()
        );
        complete_dropped_request(request, id, width, height, message)
    }

    /// Assign the next id, enqueue the request and wake the worker.
    fn enqueue_request(
        &self,
        mut state: parking_lot::MutexGuard<'_, WriterState>,
        request: QueuedRequest,
    ) -> EvidenceJob {
        let id = state.next_id;
        state.next_id += 1;
        state.stats.submitted += 1;
        let job = EvidenceJob::pending(id);
        state.queue.push_back(QueuedJob {
            job: job.clone(),
            request,
        });
        drop(state);
        self.inner.changed.notify_one();
        job
    }

    /// Non-blocking outcome check for the observe hook.
    pub fn poll(&self, job: &EvidenceJob) -> Option<EvidenceOutcome> {
        job.slot.outcome.try_lock()?.clone()
    }

    /// Bounded wait for one capture, for test-thread callers.
    pub fn wait(&self, job: &EvidenceJob, timeout: Duration) -> Option<EvidenceOutcome> {
        let mut outcome = job.slot.outcome.lock();
        let deadline = Instant::now() + timeout;
        while outcome.is_none() {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            job.slot.ready.wait_for(&mut outcome, deadline - now);
        }
        outcome.clone()
    }

    pub fn stats(&self) -> WriterStats {
        self.inner.state.lock().stats
    }
}

impl Drop for EvidenceWriter {
    fn drop(&mut self) {
        {
            let mut state = self.inner.state.lock();
            state.alive = false;
        }
        self.inner.changed.notify_all();
        let thread = self.thread.lock().take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }
}

/// Spawn the fallback writer thread used when the primary spawn fails: it
/// only marks the writer dead so submits fail loudly instead of hanging.
fn spawn_dead_writer_thread(inner: Arc<WriterInner>) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("evidence-writer-dead".into())
        .spawn(move || {
            inner.state.lock().alive = false;
            inner.changed.notify_all();
        })
        .expect("evidence writer fallback thread spawns")
}

/// Build the completed job for a request dropped because the queue was full,
/// releasing the request's pixel buffer and readback permit.
fn complete_dropped_request(
    request: QueuedRequest,
    id: u64,
    width: u32,
    height: u32,
    message: String,
) -> EvidenceJob {
    let outcome = EvidenceOutcome {
        width,
        height,
        png_bytes: 0,
        convert_ms: 0.0,
        encode_ms: 0.0,
        write_ms: 0.0,
        sync_ms: 0.0,
        error: Some(message),
    };
    match request {
        QueuedRequest::Native(request) => {
            drop(request);
            EvidenceJob::completed(id, outcome)
        }
        QueuedRequest::Rgba(RgbaEvidenceRequest {
            rgba,
            readback_permit,
            ..
        }) => {
            drop(rgba);
            let job = EvidenceJob::completed(id, outcome);
            drop(readback_permit);
            job
        }
    }
}

fn worker_loop(inner: Arc<WriterInner>) {
    loop {
        let queued = {
            let mut state = inner.state.lock();
            while state.alive && state.queue.is_empty() {
                inner.changed.wait(&mut state);
            }
            if state.queue.is_empty() {
                // Shutdown: the writer drains the queue before it exits.
                state.alive = false;
                inner.changed.notify_all();
                return;
            }
            state.active += 1;
            state.queue.pop_front().expect("queue checked non-empty")
        };
        // A freed slot must wake a submitter blocked on a full queue;
        // without this the submit stalls until `submit_wait`.
        inner.changed.notify_all();
        let QueuedJob { job, request } = queued;
        #[cfg(test)]
        if let Some(gate) = inner.config.before_write.as_ref() {
            gate.wait_before_write(job.id);
        }
        let (outcome, png_path, readback_permit) = match request {
            QueuedRequest::Native(request) => {
                let outcome = capture::write_capture(job.id, &request);
                (outcome, request.png_path, None)
            }
            QueuedRequest::Rgba(request) => {
                let (outcome, png_path, permit) = rgba::write_rgba_capture(job.id, request);
                (outcome, png_path, Some(permit))
            }
        };
        capture::record_capture_outcome(&inner, &job, &outcome, readback_permit);
        capture::log_capture_result(job.id, &png_path, &outcome);
    }
}

/// fsync a file just written. Opened for writing (never truncating): on
/// Windows `FlushFileBuffers` needs a handle with write access, and a
/// read-only `File::open` fails it with "Access is denied" (os error 5).
fn sync_file(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .sync_all()
}

/// PNG-failure variant: patch the receipt's error key, then write the
/// sidecar so failure receipts keep their historic shape. The slot thread
/// calls this only on the render-failure path (the worker handles its own
/// failures internally); both are failure-only, never a frame hitch.
pub fn write_failure_sidecar(sidecar: EvidenceSidecar, error: &str) -> String {
    let mut receipt = sidecar.receipt;
    if let Some(patch) = sidecar.patch_error {
        patch(&mut receipt, error);
    }
    let message = error.to_owned();
    match serde_json::to_vec_pretty(&receipt) {
        Ok(bytes) => {
            if let Err(error) = std::fs::write(&sidecar.path, &bytes) {
                return format!(
                    "write {}: {error} (capture failed: {message})",
                    sidecar.path.display()
                );
            }
            let _ = sync_file(&sidecar.path);
        }
        Err(error) => {
            return format!(
                "encode {}: {error} (capture failed: {message})",
                sidecar.path.display()
            );
        }
    }
    message
}
