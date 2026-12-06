//! The supervisor thread: spawns the writer and ffmpeg, drives the
//! control/ready/first-frame polls, watches the child, and settles the
//! final `RecordFinish` once the writer and child have exited.

use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::config::{RECORD_FFMPEG_ENV, RECORD_FFMPEG_HOMEBREW};
#[cfg(feature = "render-diagnostics")]
use super::diagnostics::RecorderDiagnostics;
use super::frames::{BoundedText, RecordError};
use super::log_diagnostic;
use super::queue::{
    close_frame_sender, EncoderControl, EncoderMessage, WriterFrameInfo, WriterReady,
};
use super::recorder::{set_finish_status, RecordFinish, RecorderPermit};
use super::writer::{
    display_record_failure, run_writer, EncoderOutcome, RecordFailure, WriterFiles, WriterInputs,
};

/// Downscale target: the widest output width, never upscaling. Keeps the
/// default 2 fps run well under 500 MB/hour of mostly-static UI.
pub const RECORD_MAX_WIDTH: u32 = 1280;

/// Output file locations the supervisor and its writer share.
pub(super) struct RecordPaths {
    pub(super) mp4_path: Arc<PathBuf>,
    pub(super) sidecar_path: Arc<PathBuf>,
    pub(super) settings_path: Arc<PathBuf>,
}

/// Encoder frame rate and the bounded sidecar and settings headers.
pub(super) struct RecordMeta {
    pub(super) fps: f64,
    pub(super) header: BoundedText<4096>,
    pub(super) settings_header: BoundedText<4096>,
}

/// The frame and control channels the supervisor drives.
pub(super) struct RecordChannels {
    pub(super) receiver: Receiver<EncoderMessage>,
    pub(super) control: Receiver<EncoderControl>,
    pub(super) sender: Arc<Mutex<Option<SyncSender<EncoderMessage>>>>,
}

/// Outcome facts the supervisor shares with the thread that armed it.
pub(super) struct RecordShared {
    pub(super) outcome: Arc<Mutex<RecordFinish>>,
    pub(super) settings_incomplete: Arc<AtomicBool>,
    pub(super) forced_failure: Arc<AtomicBool>,
}

/// The bundled launch inputs the arming thread hands the supervisor.
pub(super) struct SupervisorInputs {
    pub(super) binary: PathBuf,
    pub(super) paths: RecordPaths,
    pub(super) meta: RecordMeta,
    pub(super) channels: RecordChannels,
    pub(super) shared: RecordShared,
    #[cfg(feature = "render-diagnostics")]
    pub(super) diagnostics: Arc<RecorderDiagnostics>,
    pub(super) permit: RecorderPermit,
}

/// Everything the supervisor thread owns: the bundled launch inputs plus
/// the mutable state its poll loop advances.
struct Supervisor {
    binary: PathBuf,
    mp4_path: Arc<PathBuf>,
    fps: f64,
    control: Receiver<EncoderControl>,
    sender: Arc<Mutex<Option<SyncSender<EncoderMessage>>>>,
    outcome: Arc<Mutex<RecordFinish>>,
    forced_failure: Arc<AtomicBool>,
    ready_receiver: Receiver<WriterReady>,
    first_frame_receiver: Receiver<WriterFrameInfo>,
    writer: Option<JoinHandle<Result<EncoderOutcome, RecordFailure>>>,
    stdin_sender: Option<SyncSender<ChildStdin>>,
    writer_ready: bool,
    frame_info: Option<WriterFrameInfo>,
    deadline: Option<Instant>,
    timed_out: bool,
    failed: bool,
    finish_received: bool,
    child: Option<Child>,
    child_status: Option<ExitStatus>,
    writer_result: Option<Result<EncoderOutcome, RecordFailure>>,
    #[cfg(feature = "render-diagnostics")]
    disconnected_at: Option<Instant>,
    #[cfg(feature = "render-diagnostics")]
    diagnostics: Arc<RecorderDiagnostics>,
    _permit: RecorderPermit,
}

pub(super) fn run_supervisor(inputs: SupervisorInputs) {
    let (ready_sender, ready_receiver) = sync_channel(1);
    let (first_frame_sender, first_frame_receiver) = sync_channel(1);
    let (stdin_sender, stdin_receiver) = sync_channel(1);
    let writer_sidecar_path = Arc::clone(&inputs.paths.sidecar_path);
    let writer_settings_path = Arc::clone(&inputs.paths.settings_path);
    let writer_settings_incomplete = Arc::clone(&inputs.shared.settings_incomplete);
    #[cfg(feature = "render-diagnostics")]
    let writer_diagnostics = Arc::clone(&inputs.diagnostics);
    let writer = match thread::Builder::new()
        .name("headed-record-writer".to_string())
        .spawn(move || {
            run_writer(WriterInputs {
                stdin_receiver,
                receiver: inputs.channels.receiver,
                first_frame_ready: first_frame_sender,
                ready: ready_sender,
                files: WriterFiles {
                    sidecar_path: &writer_sidecar_path,
                    settings_path: &writer_settings_path,
                    header: inputs.meta.header,
                    settings_header: inputs.meta.settings_header,
                },
                settings_incomplete: &writer_settings_incomplete,
                #[cfg(feature = "render-diagnostics")]
                diagnostics: writer_diagnostics,
            })
        }) {
        Ok(writer) => writer,
        Err(error) => {
            close_frame_sender(&inputs.channels.sender);
            log_diagnostic(
                api::hostlog::Level::Error,
                format_args!("headed record: writer spawn failed: {error}"),
            );
            set_finish_status(&inputs.shared.outcome, RecordFinish::Failed);
            #[cfg(feature = "render-diagnostics")]
            inputs.diagnostics.finalization_finished(
                RecordFinish::Failed,
                "not_started",
                "not_started",
                "not_started",
                None,
            );
            return;
        }
    };
    Supervisor {
        binary: inputs.binary,
        mp4_path: inputs.paths.mp4_path,
        fps: inputs.meta.fps,
        control: inputs.channels.control,
        sender: inputs.channels.sender,
        outcome: inputs.shared.outcome,
        forced_failure: inputs.shared.forced_failure,
        ready_receiver,
        first_frame_receiver,
        writer: Some(writer),
        stdin_sender: Some(stdin_sender),
        writer_ready: false,
        frame_info: None,
        deadline: None,
        timed_out: false,
        failed: false,
        finish_received: false,
        child: None,
        child_status: None,
        writer_result: None,
        #[cfg(feature = "render-diagnostics")]
        disconnected_at: None,
        #[cfg(feature = "render-diagnostics")]
        diagnostics: inputs.diagnostics,
        _permit: inputs.permit,
    }
    .run();
}

impl Supervisor {
    /// Poll every source until the recording settles.
    fn run(&mut self) {
        loop {
            self.poll_control();
            self.apply_timeout();
            self.poll_writer_ready();
            self.poll_first_frame();
            if self.try_spawn_child() {
                continue;
            }
            self.poll_child_status();
            self.collect_writer_result();
            self.apply_writer_failure();
            self.apply_child_exit();
            if self.settle() {
                return;
            }
            thread::park_timeout(Duration::from_millis(10));
        }
    }

    /// Latch the finish request (or the control channel's disconnect).
    fn poll_control(&mut self) {
        if self.finish_received {
            return;
        }
        match self.control.try_recv() {
            Ok(EncoderControl::Finish {
                deadline: finish_deadline,
            }) => {
                self.deadline = Some(finish_deadline);
                self.finish_received = true;
                // Include disconnect work and supervisor poll granularity.
                #[cfg(feature = "render-diagnostics")]
                {
                    self.disconnected_at = Some(Instant::now());
                }
                close_frame_sender(&self.sender);
            }
            Err(TryRecvError::Disconnected) => {
                self.finish_received = true;
                #[cfg(feature = "render-diagnostics")]
                {
                    self.disconnected_at = Some(Instant::now());
                }
                close_frame_sender(&self.sender);
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    /// Enforce the finish deadline: mark timed out, stop feeding the encoder.
    fn apply_timeout(&mut self) {
        if self.timed_out
            || !self
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return;
        }
        self.timed_out = true;
        set_finish_status(&self.outcome, RecordFinish::TimedOut);
        close_frame_sender(&self.sender);
        self.stdin_sender.take();
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
        }
    }

    /// Latch the writer's readiness report.
    fn poll_writer_ready(&mut self) {
        if self.writer_ready {
            return;
        }
        match self.ready_receiver.try_recv() {
            Ok(WriterReady::Ready) => self.writer_ready = true,
            Ok(WriterReady::Failed) => self.mark_writer_failed(),
            Err(TryRecvError::Disconnected)
                if self.writer.as_ref().is_none_or(JoinHandle::is_finished) =>
            {
                self.mark_writer_failed();
            }
            Err(TryRecvError::Disconnected | TryRecvError::Empty) => {}
        }
    }

    /// Record the failed-writer state shared by both failure arms.
    fn mark_writer_failed(&mut self) {
        self.failed = true;
        close_frame_sender(&self.sender);
        self.stdin_sender.take();
        if !self.timed_out {
            set_finish_status(&self.outcome, RecordFinish::Failed);
        }
    }

    /// Latch the first frame's geometry once.
    fn poll_first_frame(&mut self) {
        if self.frame_info.is_none() {
            if let Ok(info) = self.first_frame_receiver.try_recv() {
                self.frame_info = Some(info);
            }
        }
    }

    /// Spawn ffmpeg once the writer is ready and the first frame arrived.
    /// Returns `true` when the loop must continue immediately (the stdin
    /// hand-off failed), matching the original `continue`.
    fn try_spawn_child(&mut self) -> bool {
        if !(self.writer_ready
            && self.frame_info.is_some()
            && self.child.is_none()
            && !self.timed_out
            && !self.failed)
        {
            return false;
        }
        let info = self
            .frame_info
            .take()
            .expect("checked first-frame metadata");
        match spawn_ffmpeg(
            &self.binary,
            &self.mp4_path,
            self.fps,
            info.width,
            info.height,
        ) {
            Ok(mut spawned_child) => {
                let Some(stdin) = spawned_child.stdin.take() else {
                    self.failed = true;
                    close_frame_sender(&self.sender);
                    self.stdin_sender.take();
                    let _ = spawned_child.kill();
                    self.child = Some(spawned_child);
                    if !self.timed_out {
                        set_finish_status(&self.outcome, RecordFinish::Failed);
                    }
                    return true;
                };
                let sent = self
                    .stdin_sender
                    .take()
                    .is_some_and(|sender| sender.send(stdin).is_ok());
                if !sent {
                    self.failed = true;
                    close_frame_sender(&self.sender);
                    let _ = spawned_child.kill();
                    if !self.timed_out {
                        set_finish_status(&self.outcome, RecordFinish::Failed);
                    }
                }
                self.child = Some(spawned_child);
            }
            Err(error) => {
                log_diagnostic(
                    api::hostlog::Level::Error,
                    format_args!("headed record: ffmpeg spawn failed: {error}"),
                );
                self.failed = true;
                close_frame_sender(&self.sender);
                self.stdin_sender.take();
                if !self.timed_out {
                    set_finish_status(&self.outcome, RecordFinish::Failed);
                }
            }
        }
        false
    }

    /// Reap the child's exit status when available.
    fn poll_child_status(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };
        if self.child_status.is_some() {
            return;
        }
        match child.try_wait() {
            Ok(status) => self.child_status = status,
            Err(error) => {
                if !self.failed && !self.timed_out {
                    log_diagnostic(
                        api::hostlog::Level::Error,
                        format_args!("headed record: ffmpeg status failed: {error}"),
                    );
                    set_finish_status(&self.outcome, RecordFinish::Failed);
                }
                self.failed = true;
                close_frame_sender(&self.sender);
                let _ = child.kill();
            }
        }
    }

    /// Join the writer once it has finished and keep its result.
    fn collect_writer_result(&mut self) {
        if let Some(writer) = self.writer.take_if(|writer| writer.is_finished()) {
            self.writer_result = Some(match writer.join() {
                Ok(result) => result,
                Err(_) => Err(RecordFailure::WriterPanicked),
            });
        }
    }

    /// Propagate a writer failure: log, mark failed, stop the encoder.
    fn apply_writer_failure(&mut self) {
        let Some(Err(error)) = self.writer_result.as_ref() else {
            return;
        };
        if !self.timed_out {
            log_diagnostic(
                api::hostlog::Level::Error,
                format_args!(
                    "headed record: writer failed: {}",
                    display_record_failure(error)
                ),
            );
            if !self.failed {
                set_finish_status(&self.outcome, RecordFinish::Failed);
            }
        }
        self.failed = true;
        close_frame_sender(&self.sender);
        self.stdin_sender.take();
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
        }
    }

    /// Mark the recording failed when the child exited unsuccessfully.
    fn apply_child_exit(&mut self) {
        let Some(status) = self.child_status else {
            return;
        };
        if !status.success() && !self.failed && !self.timed_out {
            set_finish_status(&self.outcome, RecordFinish::Failed);
            self.failed = true;
            close_frame_sender(&self.sender);
        }
    }

    /// Decide the final record finish once the writer result is in.
    /// Returns `true` when the supervisor should return.
    fn settle(&mut self) -> bool {
        if self.writer_result.is_none() {
            return false;
        }
        if self.child.is_none() {
            self.record_settlement(false);
            return true;
        }
        if self.child_status.is_some() {
            self.record_settlement(true);
            return true;
        }
        false
    }

    /// Compute and publish the finish category for a settled recording.
    fn record_settlement(&mut self, exited: bool) {
        let completed = self.settlement_completed(exited);
        let record_finish = if self.timed_out {
            RecordFinish::TimedOut
        } else if completed {
            RecordFinish::Complete
        } else {
            RecordFinish::Failed
        };
        if record_finish == RecordFinish::Complete {
            #[cfg(feature = "render-diagnostics")]
            super::diagnostics::record_finish_completion(self.disconnected_at);
        }
        if !self.timed_out {
            set_finish_status(&self.outcome, record_finish);
        }
        let writer_ok = self.writer_result.as_ref().is_some_and(Result::is_ok);
        #[cfg(feature = "render-diagnostics")]
        self.diagnostics.finalization_finished(
            record_finish,
            "exited",
            if writer_ok { "ok" } else { "error" },
            if exited { "exited" } else { "not_started" },
            if exited {
                self.child_status.as_ref().and_then(|status| status.code())
            } else {
                None
            },
        );
        if exited && writer_ok {
            if let Some(Ok(encoder)) = self.writer_result.as_ref() {
                log_diagnostic(
                    api::hostlog::Level::Info,
                    format_args!(
                        "headed record: encoder wrote {} frames",
                        encoder.frames_written
                    ),
                );
            }
        }
    }

    /// Whether the writer and (once reaped) child both succeeded.
    fn settlement_completed(&self, exited: bool) -> bool {
        let writer_ok = self.writer_result.as_ref().is_some_and(Result::is_ok);
        let child_ok = !exited || self.child_status.is_some_and(|status| status.success());
        writer_ok && child_ok && !self.failed && !self.forced_failure.load(Ordering::Acquire)
    }
}

/// Resolve the ffmpeg binary: explicit `HEADED_RECORD_FFMPEG` override,
/// then the Homebrew path, then `PATH`.
pub(super) fn ffmpeg_candidate() -> String {
    if let Ok(custom) = std::env::var(RECORD_FFMPEG_ENV) {
        if !custom.trim().is_empty() {
            return custom;
        }
    }
    if Path::new(RECORD_FFMPEG_HOMEBREW).exists() {
        return RECORD_FFMPEG_HOMEBREW.to_string();
    }
    "ffmpeg".to_string()
}

/// Probe the binary without spawning a run: absolute paths need to exist;
/// bare names must resolve on `PATH`.
pub(super) fn which_ffmpeg(binary: &str) -> Option<PathBuf> {
    let path = Path::new(binary);
    if path.components().count() > 1 {
        return path.is_file().then(|| path.to_path_buf());
    }
    let paths = std::env::var_os("PATH")?;
    find_on_path(binary, &paths)
}

fn find_on_path(binary: &str, paths: &std::ffi::OsStr) -> Option<PathBuf> {
    std::env::split_paths(paths)
        .map(|dir| dir.join(binary))
        .find(|candidate| candidate.is_file())
}

pub(super) fn checked_child_path(directory: &Path, file: &str) -> Result<PathBuf, RecordError> {
    frontend_core::live::record_output_path(directory, file)
        .map_err(|_| RecordError::MetadataTooLarge)
}

fn spawn_ffmpeg(
    binary: &Path,
    output: &Path,
    fps: f64,
    width: u32,
    height: u32,
) -> std::io::Result<Child> {
    let size = format!("{width}x{height}");
    let fps = format!("{fps}");
    let scale = format!("scale='min({},iw)':-2", RECORD_MAX_WIDTH);
    Command::new(binary)
        .args([
            "-hide_banner",
            "-loglevel",
            "warning",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &size,
            "-framerate",
            &fps,
            "-i",
            "pipe:0",
            "-vf",
            &scale,
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "23",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(output)
        .stdin(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
}
