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

/// Insert the selected game-data pack identity once, when the host creates its scenario runner.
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
