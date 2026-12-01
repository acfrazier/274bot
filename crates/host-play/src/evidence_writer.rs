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
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// Add the build's source commit and worktree state to a live-test receipt.
#[cfg(any(test, feature = "test-support"))]
pub fn record_source_identity(receipt: &mut serde_json::Value) {
    let build_stamp::SourceIdentity {
        commit: host_commit,
        worktree_dirty: host_dirty,
    } = build_stamp::HOST;
    let build_stamp::SourceIdentity {
        commit: client_commit,
        worktree_dirty: client_dirty,
    } = build_stamp::CLIENT;
    if !receipt.is_object() {
        *receipt = serde_json::json!({});
    }
    receipt["commit"] = serde_json::json!(host_commit);
    receipt["worktree_dirty"] = serde_json::json!(host_dirty);
    let object = receipt.as_object_mut().expect("receipt object");
    let manifest = object
        .entry("manifest")
        .or_insert_with(|| serde_json::json!({}));
    if !manifest.is_object() {
        *manifest = serde_json::json!({});
    }
    let sources = manifest
        .as_object_mut()
        .expect("manifest object")
        .entry("sources")
        .or_insert_with(|| serde_json::json!({}));
    if !sources.is_object() {
        *sources = serde_json::json!({});
    }
    sources["host"] = serde_json::json!({
        "commit": host_commit,
        "worktree_dirty": host_dirty,
    });
    sources["client"] = serde_json::json!({
        "commit": client_commit,
        "worktree_dirty": client_dirty,
    });
}

/// Insert build identities once, when the host creates its scenario runner.
#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
pub fn record_scenario_sources(runner: &mut scenario::ScenarioRunner, revision: Option<i32>) {
    let Some(manifest) = runner.receipt_manifest_mut() else {
        return;
    };
    for (name, identity) in [("host", build_stamp::HOST), ("client", build_stamp::CLIENT)] {
        manifest.sources.insert(
            name.into(),
            serde_json::to_value(identity).expect("build identity serializes"),
        );
    }
    if let Some(identity) = revision.and_then(api::build_info::game_data_pack) {
        manifest.sources.insert(
            "game_data".into(),
            serde_json::to_value(identity).expect("pack identity serializes"),
        );
    }
}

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
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        snapshot_json: String,
        readback_permit: ReadbackPermit,
    ) -> Self {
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

    /// Drop the guard before asserting so a timeout does not poison the worker.
    fn wait_entered(&self, id: u64, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut entered = self.entered.lock().expect("entered");
        while !entered.contains(&id) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let (guard, _) = self
                .entered_cv
                .wait_timeout(entered, deadline - now)
                .expect("wait entered");
            entered = guard;
        }
        let seen = entered.contains(&id);
        drop(entered);
        assert!(seen, "job {id} never entered write gate");
    }

    fn release(&self, id: u64) {
        self.released.lock().expect("released").insert(id);
        self.released_cv.notify_all();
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

    /// Install a unit-test gate before the worker writes a capture.
    #[cfg(test)]
    fn with_before_write(mut self, before_write: Arc<WriteGate>) -> Self {
        self.before_write = Some(before_write);
        self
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
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    artifacts: parking_lot::Mutex<Vec<WrittenArtifact>>,
}

#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
struct WrittenArtifact {
    path: PathBuf,
    bytes: u64,
    sha256: String,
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
                #[cfg(any(
                    test,
                    feature = "live-harness",
                    feature = "test-support",
                    feature = "memory-profile"
                ))]
                artifacts: parking_lot::Mutex::new(Vec::new()),
            }),
        }
    }

    fn pending(id: u64) -> Self {
        Self {
            id,
            slot: Arc::new(JobSlot {
                outcome: parking_lot::Mutex::new(None),
                ready: parking_lot::Condvar::new(),
                #[cfg(any(
                    test,
                    feature = "live-harness",
                    feature = "test-support",
                    feature = "memory-profile"
                ))]
                artifacts: parking_lot::Mutex::new(Vec::new()),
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
                std::thread::Builder::new()
                    .name("evidence-writer-dead".into())
                    .spawn(move || {
                        fallback_inner.state.lock().alive = false;
                        fallback_inner.changed.notify_all();
                    })
                    .expect("evidence writer fallback thread spawns")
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
        let deadline = Instant::now() + self.inner.config.submit_wait;
        while state.alive && state.queue.len() >= self.inner.config.bound {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            self.inner.changed.wait_for(&mut state, deadline - now);
        }
        if !state.alive || state.queue.len() >= self.inner.config.bound {
            state.stats.submitted += 1;
            state.stats.dropped += 1;
            let dropped = state.stats.dropped;
            let id = state.next_id;
            state.next_id += 1;
            let width = request.width();
            let height = request.height();
            drop(state);
            let message = format!(
                "evidence queue full (bound {}); capture {} dropped (dropped={dropped})",
                self.inner.config.bound,
                request.png_path().display(),
            );
            println!(
                "evidence-dropped png={} dropped={dropped}",
                request.png_path().display()
            );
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
            return match request {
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
            };
        }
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

    /// Bounded wait until the queue is empty and no capture is in flight.
    /// True when everything submitted so far is durable.
    pub fn flush(&self, timeout: Duration) -> bool {
        let mut state = self.inner.state.lock();
        let deadline = Instant::now() + timeout;
        while state.alive && !(state.queue.is_empty() && state.active == 0) {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            self.inner.changed.wait_for(&mut state, deadline - now);
        }
        state.queue.is_empty() && state.active == 0
    }

    /// Flush this run's jobs and transfer durable file identities to its manifest.
    /// Call only from the host driver, never from a client-cycle observer.
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    pub fn record_artifacts(
        &self,
        jobs: &[EvidenceJob],
        directory: &std::path::Path,
        manifest: &mut scenario::evidence::ReceiptManifest,
    ) -> Result<(), String> {
        let result = (|| {
            if !self.flush(DEFAULT_FLUSH_WAIT) {
                return Err("evidence writer flush timed out".into());
            }
            let mut capture_error = None;
            for job in jobs {
                let outcome = job.slot.outcome.lock();
                let outcome = outcome.as_ref().ok_or("capture has not completed")?;
                if capture_error.is_none() {
                    capture_error = outcome.error.clone();
                }
                let artifacts = job.slot.artifacts.lock();
                for artifact in artifacts.iter() {
                    let relative = artifact.path.strip_prefix(directory).map_err(|_| {
                        format!(
                            "artifact {} is outside the evidence directory",
                            artifact.path.display()
                        )
                    })?;
                    if relative.as_os_str().is_empty()
                        || relative
                            .components()
                            .any(|part| !matches!(part, std::path::Component::Normal(_)))
                        || relative.to_str().is_none()
                    {
                        return Err(format!("invalid artifact path {}", relative.display()));
                    }
                }
            }
            for job in jobs {
                for artifact in job.slot.artifacts.lock().drain(..) {
                    let relative = artifact
                        .path
                        .strip_prefix(directory)
                        .expect("validated path");
                    manifest.artifacts.push(serde_json::json!({
                        "path": relative.to_str().expect("validated UTF-8 path"),
                        "bytes": artifact.bytes,
                        "sha256": artifact.sha256,
                    }));
                }
            }
            capture_error.map_or(Ok(()), Err)
        })();
        if result.is_err() {
            manifest.complete = false;
        }
        result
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
        if let Some(thread) = self.thread.lock().take() {
            let _ = thread.join();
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
                let outcome = write_capture(&job, &request);
                (outcome, request.png_path, None)
            }
            QueuedRequest::Rgba(request) => {
                let (outcome, png_path, permit) = write_rgba_capture(job.id, request);
                (outcome, png_path, Some(permit))
            }
        };
        {
            let mut state = inner.state.lock();
            state.active -= 1;
            if outcome.error.is_some() {
                state.stats.failed += 1;
            } else {
                state.stats.written += 1;
            }
            let mut job_outcome = job.slot.outcome.lock();
            *job_outcome = Some(outcome.clone());
            drop(readback_permit);
            drop(job_outcome);
            job.slot.ready.notify_all();
            // Wake flush waiters (and any submitter rechecking state):
            // completion changes `active`/stats observed under `changed`.
            inner.changed.notify_all();
        }
        if outcome.error.is_some() {
            println!(
                "evidence-failed id={} png={} error={}",
                job.id,
                png_path.display(),
                outcome.error.as_deref().unwrap_or("unknown"),
            );
        } else {
            println!(
                "evidence-written id={} png={} {}x{} bytes={} convert_ms={:.1} encode_ms={:.1} write_ms={:.1} sync_ms={:.1}",
                job.id,
                png_path.display(),
                outcome.width,
                outcome.height,
                outcome.png_bytes,
                outcome.convert_ms,
                outcome.encode_ms,
                outcome.write_ms,
                outcome.sync_ms,
            );
        }
    }
}

#[derive(Default)]
struct CaptureTimings {
    convert_ms: f64,
    encode_ms: f64,
    write_ms: f64,
    sync_ms: f64,
}

fn write_capture(job: &EvidenceJob, request: &EvidenceRequest) -> EvidenceOutcome {
    let id = job.id;
    let mut timings = CaptureTimings::default();
    let pixel_count = (request.width as usize)
        .checked_mul(request.height as usize)
        .filter(|count| *count > 0)
        .unwrap_or(0);
    if pixel_count == 0 || request.pixels.len() < pixel_count {
        let error = format!(
            "id={id}: rendered frame has invalid dimensions/data: {}x{}, {} pixels",
            request.width,
            request.height,
            request.pixels.len()
        );
        return finish_with_sidecar(request, error, 0, timings, None, job);
    }
    let convert_start = Instant::now();
    let bytes_per_pixel = match request.color {
        PngColor::Rgba => 4,
        PngColor::Rgb => 3,
    };
    let mut raw = Vec::with_capacity(pixel_count * bytes_per_pixel);
    for pixel in request.pixels.iter().take(pixel_count) {
        let red = ((pixel >> 16) & 0xff) as u8;
        let green = ((pixel >> 8) & 0xff) as u8;
        let blue = (pixel & 0xff) as u8;
        match request.color {
            PngColor::Rgba => raw.extend_from_slice(&[red, green, blue, u8::MAX]),
            PngColor::Rgb => raw.extend_from_slice(&[red, green, blue]),
        }
    }
    timings.convert_ms = convert_start.elapsed().as_secs_f64() * 1000.0;
    let encode_start = Instant::now();
    let mut encoded = Vec::new();
    let encode_error = {
        let mut encoder = png::Encoder::new(&mut encoded, request.width, request.height);
        encoder.set_color(match request.color {
            PngColor::Rgba => png::ColorType::Rgba,
            PngColor::Rgb => png::ColorType::Rgb,
        });
        encoder.set_depth(png::BitDepth::Eight);
        match encoder.write_header() {
            Ok(mut writer) => writer
                .write_image_data(&raw)
                .err()
                .map(|error| error.to_string()),
            Err(error) => Some(error.to_string()),
        }
    };
    timings.encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0;
    if let Some(error) = encode_error {
        let error = format!("id={id}: encode {}: {error}", request.png_path.display());
        return finish_with_sidecar(request, error, 0, timings, None, job);
    }
    let write_start = Instant::now();
    let write_error = std::fs::write(&request.png_path, &encoded)
        .err()
        .map(|error| error.to_string());
    timings.write_ms = write_start.elapsed().as_secs_f64() * 1000.0;
    if let Some(error) = write_error {
        let _ = std::fs::remove_file(&request.png_path);
        let error = format!("id={id}: write {}: {error}", request.png_path.display());
        return finish_with_sidecar(request, error, 0, timings, None, job);
    }
    let sync_start = Instant::now();
    let sync_error = sync_file(&request.png_path)
        .err()
        .map(|error| error.to_string());
    timings.sync_ms = sync_start.elapsed().as_secs_f64() * 1000.0;
    if let Some(error) = sync_error {
        let error = format!("id={id}: fsync {}: {error}", request.png_path.display());
        return finish_with_sidecar(request, error, encoded.len() as u64, timings, None, job);
    }
    let sha256 = format!("{:x}", Sha256::digest(&encoded));
    let outcome = finish_with_sidecar(
        request,
        String::new(),
        encoded.len() as u64,
        timings,
        Some(&sha256),
        job,
    );
    #[cfg(any(
        test,
        feature = "live-harness",
        feature = "test-support",
        feature = "memory-profile"
    ))]
    job.slot.artifacts.lock().push(WrittenArtifact {
        path: request.png_path.clone(),
        bytes: encoded.len() as u64,
        sha256,
    });
    outcome
}

struct RgbaPngResult {
    png_bytes: u64,
    encode_ms: f64,
    write_ms: f64,
    sync_ms: f64,
    error: Option<String>,
    remove_partial: bool,
}

impl Default for RgbaPngResult {
    fn default() -> Self {
        Self {
            png_bytes: 0,
            encode_ms: 0.0,
            write_ms: 0.0,
            sync_ms: 0.0,
            error: None,
            remove_partial: false,
        }
    }
}

fn create_rgba_parent_dirs(
    id: u64,
    png_path: &std::path::Path,
    sidecar_path: &std::path::Path,
) -> Option<String> {
    let png_parent = png_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let sidecar_parent = sidecar_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let mut error = None;
    if let Some(parent) = png_parent {
        if let Err(dir_error) = std::fs::create_dir_all(parent) {
            error = Some(format!(
                "id={id}: create directory {}: {dir_error}",
                parent.display()
            ));
        }
    }
    if sidecar_parent != png_parent {
        if let Some(parent) = sidecar_parent {
            if let Err(dir_error) = std::fs::create_dir_all(parent) {
                let detail = format!(
                    "id={id}: create directory {}: {dir_error}",
                    parent.display()
                );
                error = Some(match error {
                    Some(png_error) => format!("{png_error} ({detail})"),
                    None => detail,
                });
            }
        }
    }
    error
}

fn write_rgba_capture(
    id: u64,
    request: RgbaEvidenceRequest,
) -> (EvidenceOutcome, PathBuf, ReadbackPermit) {
    let png_path = request.png_path;
    let sidecar_path = request.sidecar_path;
    let width = request.width;
    let height = request.height;
    let rgba = request.rgba;
    let snapshot_json = request.snapshot_json;
    #[cfg(feature = "render-diagnostics")]
    let diagnostic_label = request.diagnostic_label;
    #[cfg(feature = "render-diagnostics")]
    let pixel_roi = request.pixel_roi;
    let readback_permit = request.readback_permit;
    let mut error = create_rgba_parent_dirs(id, &png_path, &sidecar_path);
    if error.is_none() {
        error = validate_rgba_request(id, width, height, &rgba, &readback_permit);
    }
    let mut png_write = RgbaPngResult::default();
    if error.is_none() {
        png_write = write_rgba_png(&png_path, width, height, &rgba);
        if let Some(png_error) = png_write.error.take() {
            if png_write.remove_partial {
                let _ = std::fs::remove_file(&png_path);
            }
            error = Some(format!("id={id}: {png_error}"));
        }
    }
    if let Err(sidecar_error) = std::fs::write(&sidecar_path, snapshot_json.as_bytes())
        .and_then(|()| sync_file(&sidecar_path))
    {
        let detail = format!("id={id}: write {}: {sidecar_error}", sidecar_path.display());
        error = Some(match error {
            Some(png_error) => format!("{png_error} ({detail})"),
            None => detail,
        });
    }
    #[cfg(feature = "render-diagnostics")]
    if error.is_none() {
        client::render::diagnostics::dump_png_slot(
            &rgba,
            width as i32,
            height as i32,
            &diagnostic_label,
            true,
            pixel_roi.as_ref(),
        );
    }
    #[cfg(feature = "render-diagnostics")]
    drop(pixel_roi);
    #[cfg(feature = "render-diagnostics")]
    drop(diagnostic_label);
    drop(rgba);
    drop(snapshot_json);
    (
        EvidenceOutcome {
            width,
            height,
            png_bytes: png_write.png_bytes,
            convert_ms: 0.0,
            encode_ms: png_write.encode_ms,
            write_ms: png_write.write_ms,
            sync_ms: png_write.sync_ms,
            error,
        },
        png_path,
        readback_permit,
    )
}

fn validate_rgba_request(
    id: u64,
    width: u32,
    height: u32,
    rgba: &[u8],
    permit: &ReadbackPermit,
) -> Option<String> {
    let expected_bytes = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(4))
        .filter(|bytes| *bytes > 0);
    let Some(expected_bytes) = expected_bytes else {
        return Some(format!(
            "id={id}: RGBA frame has invalid dimensions/data: {width}x{height}, {} bytes",
            rgba.len()
        ));
    };
    let geometry = permit.geometry();
    if geometry.width() != width || geometry.height() != height {
        return Some(format!(
            "id={id}: RGBA frame dimensions {width}x{height} do not match readback permit {}x{}",
            geometry.width(),
            geometry.height()
        ));
    }
    if permit.raw_bytes() != expected_bytes {
        return Some(format!(
            "id={id}: RGBA frame byte count {expected_bytes} does not match readback permit {}",
            permit.raw_bytes()
        ));
    }
    if rgba.len() != expected_bytes {
        return Some(format!(
            "id={id}: RGBA frame has invalid byte count: {}x{height} requires {expected_bytes} bytes, got {}",
            width,
            rgba.len()
        ));
    }
    None
}

fn write_rgba_png(path: &std::path::Path, width: u32, height: u32, rgba: &[u8]) -> RgbaPngResult {
    let file = match std::fs::File::create(path) {
        Ok(file) => file,
        Err(error) => {
            return RgbaPngResult {
                error: Some(format!("write {}: {error}", path.display())),
                ..RgbaPngResult::default()
            };
        }
    };
    let mut buffered = BufWriter::new(file);
    let encode_start = Instant::now();
    let encode_error = {
        let mut encoder = png::Encoder::new(&mut buffered, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        match encoder.write_header() {
            Ok(mut writer) => writer
                .write_image_data(rgba)
                .err()
                .map(|error| error.to_string()),
            Err(error) => Some(error.to_string()),
        }
    };
    let encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0;
    if let Some(error) = encode_error {
        return RgbaPngResult {
            encode_ms,
            error: Some(format!("encode {}: {error}", path.display())),
            remove_partial: true,
            ..RgbaPngResult::default()
        };
    }
    let write_start = Instant::now();
    if let Err(error) = buffered.flush() {
        return RgbaPngResult {
            encode_ms,
            write_ms: write_start.elapsed().as_secs_f64() * 1000.0,
            error: Some(format!("write {}: {error}", path.display())),
            remove_partial: true,
            ..RgbaPngResult::default()
        };
    }
    let write_ms = write_start.elapsed().as_secs_f64() * 1000.0;
    let png_bytes = match buffered.get_ref().metadata() {
        Ok(metadata) => metadata.len(),
        Err(error) => {
            return RgbaPngResult {
                encode_ms,
                write_ms,
                error: Some(format!("write {}: {error}", path.display())),
                remove_partial: true,
                ..RgbaPngResult::default()
            };
        }
    };
    drop(buffered);
    let sync_start = Instant::now();
    if let Err(error) = sync_file(path) {
        return RgbaPngResult {
            png_bytes,
            encode_ms,
            write_ms,
            sync_ms: sync_start.elapsed().as_secs_f64() * 1000.0,
            error: Some(format!("fsync {}: {error}", path.display())),
            ..RgbaPngResult::default()
        };
    }
    RgbaPngResult {
        png_bytes,
        encode_ms,
        write_ms,
        sync_ms: sync_start.elapsed().as_secs_f64() * 1000.0,
        ..RgbaPngResult::default()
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

/// Complete one capture: patch the receipt's error key on failure, write
/// and fsync the sidecar when present, then report. An empty `error` means
/// the PNG (and sidecar) are durable.
fn finish_with_sidecar(
    request: &EvidenceRequest,
    error: String,
    png_bytes: u64,
    timings: CaptureTimings,
    png_sha256: Option<&str>,
    _job: &EvidenceJob,
) -> EvidenceOutcome {
    let CaptureTimings {
        convert_ms,
        encode_ms,
        write_ms,
        sync_ms,
    } = timings;
    let failed = !error.is_empty();
    if let Some(sidecar) = request.sidecar.as_ref() {
        // Sites whose historic receipts record the PNG error (bank core,
        // mage teller) still land their sidecar on failure, patched. Sites
        // that wrote nothing on an encode failure pass no patch and keep
        // that shape: no sidecar, just the error.
        if failed && sidecar.patch_error.is_none() {
            return EvidenceOutcome {
                width: request.width,
                height: request.height,
                png_bytes,
                convert_ms,
                encode_ms,
                write_ms,
                sync_ms,
                error: Some(error),
            };
        }
        let mut receipt = sidecar.receipt.clone();
        if failed {
            if let Some(patch) = sidecar.patch_error.as_ref() {
                patch(&mut receipt, &error);
            }
        }
        if let Some(sha256) = png_sha256.filter(|_| !failed) {
            if !receipt.is_object() {
                receipt = serde_json::json!({});
            }
            let manifest = receipt
                .as_object_mut()
                .expect("receipt object")
                .entry("manifest")
                .or_insert_with(|| serde_json::json!({}));
            if !manifest.is_object() {
                *manifest = serde_json::json!({});
            }
            let artifacts = manifest
                .as_object_mut()
                .expect("manifest object")
                .entry("artifacts")
                .or_insert_with(|| serde_json::json!([]));
            if !artifacts.is_array() {
                *artifacts = serde_json::json!([]);
            }
            artifacts
                .as_array_mut()
                .expect("artifact array")
                .push(serde_json::json!({
                    "path": request.png_path.to_string_lossy(),
                    "bytes": png_bytes,
                    "sha256": sha256,
                    "kind": "png",
                }));
        }
        let sidecar_error = match serde_json::to_vec_pretty(&receipt) {
            Ok(bytes) => {
                let result =
                    std::fs::write(&sidecar.path, &bytes).and_then(|()| sync_file(&sidecar.path));
                match result {
                    Ok(()) => {
                        #[cfg(any(
                            test,
                            feature = "live-harness",
                            feature = "test-support",
                            feature = "memory-profile"
                        ))]
                        _job.slot.artifacts.lock().push(WrittenArtifact {
                            path: sidecar.path.clone(),
                            bytes: bytes.len() as u64,
                            sha256: format!("{:x}", Sha256::digest(&bytes)),
                        });
                        None
                    }
                    Err(error) => Some(error.to_string()),
                }
            }
            Err(error) => Some(error.to_string()),
        };
        if let Some(sidecar_error) = sidecar_error {
            let detail = if failed {
                format!(
                    "{error} (sidecar {}: {sidecar_error})",
                    sidecar.path.display()
                )
            } else {
                format!("write {}: {sidecar_error}", sidecar.path.display())
            };
            return EvidenceOutcome {
                width: request.width,
                height: request.height,
                png_bytes,
                convert_ms,
                encode_ms,
                write_ms,
                sync_ms,
                error: Some(detail),
            };
        }
    }
    EvidenceOutcome {
        width: request.width,
        height: request.height,
        png_bytes,
        convert_ms,
        encode_ms,
        write_ms,
        sync_ms,
        error: if failed { Some(error) } else { None },
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use client::render::backend::{CaptureGeometry, ReadbackBudget};

    #[test]
    fn poll_does_not_wait_for_a_worker_outcome_lock() {
        let writer = EvidenceWriter::new(1);
        let job = EvidenceJob::pending(0);
        let outcome = job.slot.outcome.lock();
        assert!(
            writer.poll(&job).is_none(),
            "a contended outcome cell must defer to the next UI pass"
        );
        drop(outcome);
        assert!(writer.poll(&job).is_none());
    }

    static READBACK_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn readback_permit(width: u32, height: u32) -> ReadbackPermit {
        ReadbackBudget::process()
            .try_acquire(
                CaptureGeometry::new(width, height),
                Instant::now() + Duration::from_secs(3600),
            )
            .expect("readback permit")
    }

    #[test]
    fn scenario_sources_include_the_selected_core_pack() {
        let mut runner = scenario::ScenarioRunner::with_world(
            scenario::get("cook_377").expect("registered Cook scenario"),
            None,
        );
        record_scenario_sources(&mut runner, Some(377));
        let manifest = runner.receipt_manifest_mut().unwrap();
        for name in ["host", "client"] {
            assert!(manifest.sources[name]["commit"].is_string());
            assert!(manifest.sources[name]["worktree_dirty"].is_boolean());
        }
        if let Some(pack) = api::build_info::game_data_pack(377) {
            assert_eq!(manifest.sources["game_data"]["revision"], 377);
            assert_eq!(manifest.sources["game_data"]["sha256"], pack.sha256);
            assert!(pack.bytes > 0);
        } else {
            assert!(!manifest.sources.contains_key("game_data"));
        }
    }

    #[test]
    fn scenario_manifest_records_all_durable_writer_files() {
        let directory = std::env::temp_dir().join(format!(
            "274bot-scenario-writer-manifest-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let writer = EvidenceWriter::new(2);
        let mut jobs = Vec::new();
        for name in ["frame", "frame-with-sidecar"] {
            jobs.push(writer.submit(EvidenceRequest {
                png_path: directory.join(format!("{name}.png")),
                width: 4,
                height: 3,
                pixels: test_pixels(4, 3),
                color: PngColor::Rgba,
                sidecar: (name == "frame-with-sidecar").then(|| EvidenceSidecar {
                    path: directory.join("frame.json"),
                    receipt: serde_json::json!({"scenario": "manifest"}),
                    patch_error: None,
                }),
            }));
        }
        let mut receipt = scenario::evidence::RunReceipt::default();
        writer
            .record_artifacts(&jobs, &directory, &mut receipt.manifest)
            .unwrap();
        assert_eq!(receipt.manifest.artifacts.len(), 3);
        for artifact in &receipt.manifest.artifacts {
            let path = artifact["path"].as_str().unwrap();
            assert!(!std::path::Path::new(path).is_absolute());
            let bytes = std::fs::read(directory.join(path)).unwrap();
            assert_eq!(artifact["bytes"], bytes.len());
            assert_eq!(artifact["sha256"], format!("{:x}", Sha256::digest(&bytes)));
        }
        writer
            .record_artifacts(&jobs, &directory, &mut receipt.manifest)
            .unwrap();
        assert_eq!(receipt.manifest.artifacts.len(), 3, "transfer is one-shot");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn scenario_manifest_rejects_failed_and_outside_captures() {
        let directory = std::env::temp_dir().join(format!(
            "274bot-scenario-writer-errors-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let writer = EvidenceWriter::new(1);
        for name in ["frame.png", "missing/frame.png"] {
            let job = writer.submit(EvidenceRequest {
                png_path: directory.join(name),
                width: 1,
                height: 1,
                pixels: test_pixels(1, 1),
                color: PngColor::Rgba,
                sidecar: None,
            });
            let mut receipt = scenario::evidence::RunReceipt::default();
            assert!(writer
                .record_artifacts(
                    std::slice::from_ref(&job),
                    &directory.join("different-root"),
                    &mut receipt.manifest,
                )
                .is_err());
            assert!(!receipt.manifest.complete);
            assert!(receipt.manifest.artifacts.is_empty());
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    fn test_pixels(width: u32, height: u32) -> Vec<i32> {
        (0..width * height)
            .map(|index| 0xff00_0000u32 as i32 | index as i32 | (((index * 7) & 0xff) as i32) << 8)
            .collect()
    }

    fn direct_encode(width: u32, height: u32, pixels: &[i32]) -> Vec<u8> {
        let mut raw = Vec::with_capacity(pixels.len() * 4);
        for pixel in pixels {
            raw.extend_from_slice(&[
                ((pixel >> 16) & 0xff) as u8,
                ((pixel >> 8) & 0xff) as u8,
                (pixel & 0xff) as u8,
                u8::MAX,
            ]);
        }
        let mut encoded = Vec::new();
        let mut encoder = png::Encoder::new(&mut encoded, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .expect("header")
            .write_image_data(&raw)
            .expect("pixels");
        encoded
    }

    #[test]
    fn writer_bytes_match_direct_encode_and_sidecar_is_exact() {
        let dir =
            std::env::temp_dir().join(format!("274bot-evidence-writer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let png_path = dir.join("01-final.png");
        let json_path = dir.join("01-final.json");
        let receipt = serde_json::json!({
            "scenario": "unit",
            "png": "01-final.png",
            "png_error": null,
            "manifest": {
                "name": "preserved",
                "artifacts": [{"path": "existing.bin", "kind": "input"}]
            }
        });
        let writer = EvidenceWriter::new(8);
        let job = writer.submit(EvidenceRequest {
            png_path: png_path.clone(),
            width: 16,
            height: 9,
            pixels: test_pixels(16, 9),
            color: PngColor::Rgba,
            sidecar: Some(EvidenceSidecar {
                path: json_path.clone(),
                receipt: receipt.clone(),
                patch_error: None,
            }),
        });
        let outcome = writer
            .wait(&job, Duration::from_secs(60))
            .expect("capture completes");
        assert!(
            outcome.error().is_none(),
            "unexpected: {:?}",
            outcome.error()
        );
        assert!(writer.flush(Duration::from_secs(60)));
        let on_disk = std::fs::read(&png_path).expect("png");
        assert_eq!(on_disk, direct_encode(16, 9, &test_pixels(16, 9)));
        let sidecar = std::fs::read(&json_path).expect("json");
        let mut expected = receipt.clone();
        expected["manifest"]["artifacts"]
            .as_array_mut()
            .expect("artifact list")
            .push(serde_json::json!({
                "path": png_path.to_string_lossy(),
                "bytes": on_disk.len(),
                "sha256": format!("{:x}", Sha256::digest(&on_disk)),
                "kind": "png",
            }));
        assert_eq!(
            sidecar,
            serde_json::to_vec_pretty(&expected).expect("receipt")
        );
        let stats = writer.stats();
        assert_eq!(
            (stats.submitted, stats.written, stats.failed, stats.dropped),
            (1, 1, 0, 0)
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn png_write_failure_receipt_does_not_claim_artifact() {
        let dir = std::env::temp_dir().join(format!(
            "274bot-evidence-write-failure-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("scratch");
        let png_path = dir.join("missing").join("shot.png");
        let json_path = dir.join("failure.json");
        let writer = EvidenceWriter::new(8);
        let job = writer.submit(EvidenceRequest {
            png_path,
            width: 2,
            height: 2,
            pixels: test_pixels(2, 2),
            color: PngColor::Rgba,
            sidecar: Some(EvidenceSidecar {
                path: json_path.clone(),
                receipt: serde_json::json!({"manifest": {"artifacts": [{"kind": "input"}]}}),
                patch_error: Some(Box::new(|receipt, error| {
                    receipt["png_error"] = serde_json::Value::String(error.to_owned());
                })),
            }),
        });
        let outcome = writer
            .wait(&job, Duration::from_secs(60))
            .expect("capture completes");
        assert!(outcome.error.is_some(), "PNG write must fail");
        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&json_path).expect("failure receipt"))
                .expect("receipt parses");
        assert_eq!(
            receipt["manifest"]["artifacts"],
            serde_json::json!([{"kind": "input"}])
        );
        assert!(receipt["png_error"].is_string());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn source_identity_records_host_and_client_in_manifest() {
        let mut receipt = serde_json::json!({
            "manifest": {"sources": {"existing": {"keep": true}}},
            "commit": "old",
            "worktree_dirty": false
        });
        record_source_identity(&mut receipt);
        let sources = &receipt["manifest"]["sources"];
        for name in ["host", "client"] {
            assert!(sources[name]["commit"].is_string(), "{name}: {sources}");
            assert!(
                sources[name]["worktree_dirty"].is_boolean(),
                "{name}: {sources}"
            );
        }
        assert_eq!(receipt["commit"], sources["host"]["commit"]);
        assert_eq!(receipt["worktree_dirty"], sources["host"]["worktree_dirty"]);
        assert_eq!(sources["existing"], serde_json::json!({"keep": true}));
    }

    #[test]
    fn rgb_capture_decodes_with_rgb_layout() {
        let dir = std::env::temp_dir().join(format!("274bot-evidence-rgb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let png_path = dir.join("shot.png");
        let writer = EvidenceWriter::new(8);
        let job = writer.submit(EvidenceRequest {
            png_path: png_path.clone(),
            width: 4,
            height: 3,
            pixels: test_pixels(4, 3),
            color: PngColor::Rgb,
            sidecar: None,
        });
        let outcome = writer
            .wait(&job, Duration::from_secs(60))
            .expect("capture completes");
        assert!(
            outcome.error().is_none(),
            "unexpected: {:?}",
            outcome.error()
        );
        let file = std::io::BufReader::new(std::fs::File::open(&png_path).expect("png"));
        let mut decoder = png::Decoder::new(file);
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().expect("info");
        let mut pixels = vec![0; reader.output_buffer_size().expect("png buffer size")];
        let info = reader.next_frame(&mut pixels).expect("frame");
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert_eq!((info.width, info.height), (4, 3));
        assert_eq!(pixels.len(), 4 * 3 * 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rgba_capture_preserves_pixels_dimensions_and_raw_json() {
        let _readback_test_lock = READBACK_TEST_LOCK.lock().expect("readback test lock");
        let dir = std::env::temp_dir().join(format!(
            "274bot-evidence-rgba-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock after epoch")
                .as_nanos()
        ));
        let png_path = dir.join("shot.png");
        let sidecar_path = dir.join("shot.json");
        let rgba = vec![255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 17, 34, 51, 68];
        let snapshot_json = "{ \"capture\" : [ 1, 2 ], \"raw\" : true }\n".to_owned();
        let writer = EvidenceWriter::new(1);
        let request = RgbaEvidenceRequest::new(
            png_path.clone(),
            sidecar_path.clone(),
            2,
            2,
            rgba.clone(),
            snapshot_json.clone(),
            readback_permit(2, 2),
        );
        #[cfg(feature = "render-diagnostics")]
        let request = request.with_diagnostics("shot".to_owned(), None);
        let job = writer.submit_rgba(request);
        let outcome = writer
            .wait(&job, Duration::from_secs(60))
            .expect("capture completes");
        assert!(
            outcome.error().is_none(),
            "unexpected: {:?}",
            outcome.error()
        );
        let file = std::io::BufReader::new(std::fs::File::open(&png_path).expect("png"));
        let decoder = png::Decoder::new(file);
        let mut reader = decoder.read_info().expect("PNG info");
        let mut decoded = vec![0; reader.output_buffer_size().expect("PNG buffer size")];
        let info = reader.next_frame(&mut decoded).expect("PNG frame");
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(decoded, rgba);
        assert_eq!(
            std::fs::read(&sidecar_path).expect("raw sidecar"),
            snapshot_json.as_bytes()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn malformed_rgba_capture_fails_without_writing_a_png() {
        let _readback_test_lock = READBACK_TEST_LOCK.lock().expect("readback test lock");
        let dir =
            std::env::temp_dir().join(format!("274bot-evidence-rgba-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let png_path = dir.join("bad.png");
        let sidecar_path = dir.join("bad.json");
        let snapshot_json = "{ \"valid\" : false }\n".to_owned();
        let writer = EvidenceWriter::new(1);
        let request = RgbaEvidenceRequest::new(
            png_path.clone(),
            sidecar_path.clone(),
            2,
            2,
            vec![0; 15],
            snapshot_json.clone(),
            readback_permit(2, 2),
        );
        #[cfg(feature = "render-diagnostics")]
        let request = request.with_diagnostics("bad".to_owned(), None);
        let job = writer.submit_rgba(request);
        let outcome = writer
            .wait(&job, Duration::from_secs(60))
            .expect("capture completes");
        assert!(outcome.error().is_some(), "malformed RGBA must fail");
        assert!(!png_path.exists(), "malformed RGBA must not write a PNG");
        assert_eq!(
            std::fs::read(&sidecar_path).expect("raw sidecar"),
            snapshot_json.as_bytes()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rgba_permit_covers_gated_write_and_releases_after_publication() {
        let _readback_test_lock = READBACK_TEST_LOCK.lock().expect("readback test lock");
        let dir =
            std::env::temp_dir().join(format!("274bot-evidence-rgba-gate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let gate = Arc::new(WriteGate::default());
        let writer = EvidenceWriter::with_config(
            WriterConfig::new(1, Duration::ZERO).with_before_write(Arc::clone(&gate)),
        );
        let request = RgbaEvidenceRequest::new(
            dir.join("gated.png"),
            dir.join("gated.json"),
            2,
            2,
            vec![64; 16],
            "{}".to_owned(),
            readback_permit(2, 2),
        );
        #[cfg(feature = "render-diagnostics")]
        let request = request.with_diagnostics("gated".to_owned(), None);
        let job = writer.submit_rgba(request);
        gate.wait_entered(job.id(), Duration::from_secs(60));
        assert!(matches!(
            ReadbackBudget::process().try_acquire(
                CaptureGeometry::new(2, 2),
                Instant::now() + Duration::from_secs(60)
            ),
            Err(client::render::backend::ReadbackError::Busy)
        ));
        gate.release(job.id());
        let outcome = writer
            .wait(&job, Duration::from_secs(60))
            .expect("capture completes");
        assert!(
            outcome.error().is_none(),
            "unexpected: {:?}",
            outcome.error()
        );
        drop(readback_permit(2, 2));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejected_rgba_capture_releases_its_readback_permit() {
        let _readback_test_lock = READBACK_TEST_LOCK.lock().expect("readback test lock");
        let writer = EvidenceWriter::with_config(WriterConfig::new(0, Duration::ZERO));
        let request = RgbaEvidenceRequest::new(
            PathBuf::from("never-rgba.png"),
            PathBuf::from("never-rgba.json"),
            2,
            2,
            vec![0; 16],
            "{}".to_owned(),
            readback_permit(2, 2),
        );
        #[cfg(feature = "render-diagnostics")]
        let request = request.with_diagnostics("refused".to_owned(), None);
        let job = writer.submit_rgba(request);
        assert!(
            writer
                .poll(&job)
                .is_some_and(|outcome| outcome.error().is_some()),
            "queue refusal completes with an error"
        );
        drop(readback_permit(2, 2));
    }

    #[test]
    fn invalid_dimensions_fail_without_a_png_and_patch_the_receipt() {
        let dir = std::env::temp_dir().join(format!("274bot-evidence-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let png_path = dir.join("bad.png");
        let json_path = dir.join("bad.json");
        let writer = EvidenceWriter::new(8);
        let job = writer.submit(EvidenceRequest {
            png_path: png_path.clone(),
            width: 0,
            height: 0,
            pixels: Vec::new(),
            color: PngColor::Rgba,
            sidecar: Some(EvidenceSidecar {
                path: json_path.clone(),
                receipt: serde_json::json!({"png_error": null}),
                patch_error: Some(Box::new(|receipt, error| {
                    receipt["png_error"] = serde_json::Value::String(error.to_owned());
                })),
            }),
        });
        let outcome = writer
            .wait(&job, Duration::from_secs(60))
            .expect("capture completes");
        assert!(outcome.error().is_some(), "invalid frame must fail");
        assert!(!png_path.exists(), "no PNG is left behind on failure");
        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&json_path).expect("failure receipt"))
                .expect("receipt parses");
        assert!(
            receipt["png_error"].is_string(),
            "failure receipt carries the patched error: {receipt}"
        );
        let stats = writer.stats();
        assert_eq!((stats.failed, stats.written), (1, 0));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn full_queue_drops_with_a_counted_error() {
        let writer = EvidenceWriter::with_config(WriterConfig::new(0, Duration::from_millis(1)));
        let job = writer.submit(EvidenceRequest {
            png_path: PathBuf::from("never.png"),
            width: 2,
            height: 2,
            pixels: test_pixels(2, 2),
            color: PngColor::Rgba,
            sidecar: None,
        });
        let outcome = writer.poll(&job).expect("drop completes inline");
        assert!(outcome.error().is_some(), "drop must carry an error");
        assert_eq!(writer.stats().dropped, 1);
    }

    #[test]
    fn full_queue_submit_wakes_when_worker_pops() {
        let dir =
            std::env::temp_dir().join(format!("274bot-evidence-wakeup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let gate = Arc::new(WriteGate::default());
        let writer = Arc::new(EvidenceWriter::with_config(
            WriterConfig::new(1, Duration::from_secs(60)).with_before_write(Arc::clone(&gate)),
        ));
        let request = |name: &str| EvidenceRequest {
            png_path: dir.join(name),
            width: 2,
            height: 2,
            pixels: test_pixels(2, 2),
            color: PngColor::Rgba,
            sidecar: None,
        };

        // 1. Submit A and wait until the worker gates on it.
        let job_a = writer.submit(request("w0.png"));
        let id_a = job_a.id();
        gate.wait_entered(id_a, Duration::from_secs(60));

        // 2. B queues behind the gated A.
        let job_b = writer.submit(request("w1.png"));
        let id_b = job_b.id();
        assert!(writer.poll(&job_b).is_none(), "B must queue, not drop");

        // 3. C blocks on the full queue.
        let (tx, rx) = std::sync::mpsc::channel();
        let writer_c = Arc::clone(&writer);
        let request_c = request("w2.png");
        std::thread::spawn(move || {
            let job_c = writer_c.submit(request_c);
            tx.send(job_c).expect("send C");
        });
        // Let the C thread park inside `submit` while the queue is full.
        std::thread::sleep(Duration::from_millis(300));

        // 4. Release A; the worker completes it, pops B, and gates on B.
        gate.release(id_a);
        gate.wait_entered(id_b, Duration::from_secs(60));

        // 5. The pop must have woken C even though B is still gated.
        let job_c = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("submit blocked on a full queue must enqueue once the worker pops");
        assert!(
            writer.poll(&job_c).is_none(),
            "woken submit must be pending, not dropped"
        );
        assert_eq!(writer.stats().dropped, 0);

        // 6. Drain.
        let id_c = job_c.id();
        gate.release(id_b);
        gate.release(id_c);
        for job in [&job_a, &job_b, &job_c] {
            let outcome = writer
                .wait(job, Duration::from_secs(60))
                .expect("capture completes");
            assert!(
                outcome.error().is_none(),
                "unexpected: {:?}",
                outcome.error()
            );
        }
        assert!(writer.flush(Duration::from_secs(60)));
        assert_eq!(writer.stats().dropped, 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
