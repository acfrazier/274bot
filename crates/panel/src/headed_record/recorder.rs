//! The UI-facing recorder owner: the enabled/cadence config, the active
//! recording's bounded queue pushes, the arming sequence that starts the
//! writer/supervisor pair, and the asynchronous finish state machine.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "render-diagnostics")]
use std::sync::mpsc::TrySendError;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
#[cfg(feature = "render-diagnostics")]
use std::sync::TryLockError;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::config::{HeadedRecordConfig, RecordPacer, RECORD_QUEUE};
#[cfg(feature = "render-diagnostics")]
use super::diagnostics::{DiagnosticMessageKind, QueueSendStatus, RecorderDiagnostics};
#[cfg(feature = "render-diagnostics")]
use super::frames::RecordingStamp;
use super::frames::{
    checked_raw_frame_bytes, BoundedText, EncoderFrame, RecordError, RecordFrame, StepInfo,
};
use super::log_diagnostic;
use super::queue::{EncoderControl, EncoderMessage};
use super::sidecar::{
    bounded_settings_header, bounded_sidecar_header, bounded_sidecar_line, SettingState,
    SettingsTracker, RECORD_MP4_NAME, RECORD_SETTINGS_NAME, RECORD_SIDECAR_NAME,
};
use super::supervisor::{run_supervisor, RecordChannels, RecordMeta, RecordPaths, RecordShared};

/// Nonblocking UI-visible state of the recorder owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordFinish {
    Idle,
    Finalizing,
    Complete,
    TimedOut,
    Failed,
}

pub(super) struct RecorderPermit {
    occupied: &'static AtomicBool,
}

static RECORDER_OCCUPIED: AtomicBool = AtomicBool::new(false);

impl RecorderPermit {
    fn try_acquire() -> Result<Self, RecordError> {
        RECORDER_OCCUPIED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self {
                occupied: &RECORDER_OCCUPIED,
            })
            .map_err(|_| RecordError::RecorderBusy)
    }
}

impl Drop for RecorderPermit {
    fn drop(&mut self) {
        self.occupied.store(false, Ordering::Release);
    }
}

pub(super) fn set_finish_status(outcome: &Mutex<RecordFinish>, status: RecordFinish) {
    *outcome.lock().unwrap_or_else(|error| error.into_inner()) = status;
}

struct ActiveRecording {
    sender: Arc<Mutex<Option<SyncSender<EncoderMessage>>>>,
    control: SyncSender<EncoderControl>,
    supervisor: Option<JoinHandle<()>>,
    outcome: Arc<Mutex<RecordFinish>>,
    mp4_path: Arc<PathBuf>,
    fps: f64,
    width: u32,
    height: u32,
    started: Instant,
    settings: SettingsTracker,
    settings_incomplete: Arc<AtomicBool>,
    failure: Arc<AtomicBool>,
    finish_timeout: Duration,
    queued: u64,
    dropped: u64,
    size_mismatch: u64,
    #[cfg(feature = "render-diagnostics")]
    diagnostics: Arc<RecorderDiagnostics>,
}

impl ActiveRecording {
    /// Queue one already-validated frame without waiting for the writer.
    #[cfg(not(feature = "render-diagnostics"))]
    fn push(&mut self, frame: EncoderFrame) -> bool {
        let sent = match self.sender.try_lock() {
            Ok(sender) => sender
                .as_ref()
                .is_some_and(|sender| sender.try_send(EncoderMessage::Frame(frame)).is_ok()),
            Err(_) => false,
        };
        if sent {
            self.queued = self.queued.saturating_add(1);
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
        sent
    }

    /// Queue one already-validated frame and record the actual channel result.
    #[cfg(feature = "render-diagnostics")]
    fn push(&mut self, frame: EncoderFrame) -> bool {
        let RecordingStamp::Window { paint_sequence } = frame.stamp;
        let sent = match self.sender.try_lock() {
            Ok(sender) => match sender.as_ref() {
                Some(sender) => {
                    let ticket = self.diagnostics.begin_send(Some(paint_sequence));
                    match sender.try_send(EncoderMessage::Frame(frame)) {
                        Ok(()) => {
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Frame,
                                QueueSendStatus::Accepted,
                            );
                            true
                        }
                        Err(TrySendError::Full(message)) => {
                            drop(message);
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Frame,
                                QueueSendStatus::Full,
                            );
                            false
                        }
                        Err(TrySendError::Disconnected(message)) => {
                            drop(message);
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Frame,
                                QueueSendStatus::Disconnected,
                            );
                            false
                        }
                    }
                }
                None => {
                    self.diagnostics.record_unattempted_send(
                        DiagnosticMessageKind::Frame,
                        QueueSendStatus::NoSender,
                        Some(paint_sequence),
                    );
                    false
                }
            },
            Err(TryLockError::WouldBlock) => {
                self.diagnostics.record_unattempted_send(
                    DiagnosticMessageKind::Frame,
                    QueueSendStatus::LockContended,
                    Some(paint_sequence),
                );
                false
            }
            Err(TryLockError::Poisoned(_)) => {
                self.diagnostics.record_unattempted_send(
                    DiagnosticMessageKind::Frame,
                    QueueSendStatus::LockPoisoned,
                    Some(paint_sequence),
                );
                false
            }
        };
        if sent {
            self.queued = self.queued.saturating_add(1);
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
        sent
    }

    #[cfg(not(feature = "render-diagnostics"))]
    fn push_setting(&mut self, line: BoundedText<4096>) -> bool {
        if self.width == 0 {
            self.settings_incomplete.store(true, Ordering::Release);
            return false;
        }
        let sent = match self.sender.try_lock() {
            Ok(sender) => sender
                .as_ref()
                .is_some_and(|sender| sender.try_send(EncoderMessage::Setting(line)).is_ok()),
            Err(_) => false,
        };
        if !sent {
            self.settings_incomplete.store(true, Ordering::Release);
        }
        sent
    }

    #[cfg(feature = "render-diagnostics")]
    fn push_setting(&mut self, line: BoundedText<4096>) -> bool {
        if self.width == 0 {
            self.settings_incomplete.store(true, Ordering::Release);
            self.diagnostics.record_unattempted_send(
                DiagnosticMessageKind::Setting,
                QueueSendStatus::WriterNotReady,
                None,
            );
            return false;
        }
        let sent = match self.sender.try_lock() {
            Ok(sender) => match sender.as_ref() {
                Some(sender) => {
                    let ticket = self.diagnostics.begin_send(None);
                    match sender.try_send(EncoderMessage::Setting(line)) {
                        Ok(()) => {
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Setting,
                                QueueSendStatus::Accepted,
                            );
                            true
                        }
                        Err(TrySendError::Full(message)) => {
                            drop(message);
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Setting,
                                QueueSendStatus::Full,
                            );
                            false
                        }
                        Err(TrySendError::Disconnected(message)) => {
                            drop(message);
                            self.diagnostics.finish_send(
                                ticket,
                                DiagnosticMessageKind::Setting,
                                QueueSendStatus::Disconnected,
                            );
                            false
                        }
                    }
                }
                None => {
                    self.diagnostics.record_unattempted_send(
                        DiagnosticMessageKind::Setting,
                        QueueSendStatus::NoSender,
                        None,
                    );
                    false
                }
            },
            Err(TryLockError::WouldBlock) => {
                self.diagnostics.record_unattempted_send(
                    DiagnosticMessageKind::Setting,
                    QueueSendStatus::LockContended,
                    None,
                );
                false
            }
            Err(TryLockError::Poisoned(_)) => {
                self.diagnostics.record_unattempted_send(
                    DiagnosticMessageKind::Setting,
                    QueueSendStatus::LockPoisoned,
                    None,
                );
                false
            }
        };
        if !sent {
            self.settings_incomplete.store(true, Ordering::Release);
        }
        sent
    }
}

struct FinalizingRecording {
    outcome: Arc<Mutex<RecordFinish>>,
    supervisor: Option<JoinHandle<()>>,
    mp4_path: Arc<PathBuf>,
    queued: u64,
    dropped: u64,
    size_mismatch: u64,
    reported: Option<RecordFinish>,
}

/// The validated preparation for one armed recording: metadata, output
/// paths, encoder binary, permit, channels, and shared outcome state.
struct ArmPreparation {
    fps: f64,
    header: BoundedText<4096>,
    settings_header: BoundedText<4096>,
    mp4_path: Arc<PathBuf>,
    sidecar_path: Arc<PathBuf>,
    settings_path: Arc<PathBuf>,
    binary: PathBuf,
    permit: RecorderPermit,
    control_sender: SyncSender<EncoderControl>,
    frame_receiver: Receiver<EncoderMessage>,
    control_receiver: Receiver<EncoderControl>,
    sender: Arc<Mutex<Option<SyncSender<EncoderMessage>>>>,
    outcome: Arc<Mutex<RecordFinish>>,
    settings_incomplete: Arc<AtomicBool>,
    failure: Arc<AtomicBool>,
    finish_timeout: Duration,
    #[cfg(feature = "render-diagnostics")]
    diagnostics: Arc<RecorderDiagnostics>,
}

/// The state the armed recording keeps after its supervisor is spawned.
struct ActiveParts {
    sender: Arc<Mutex<Option<SyncSender<EncoderMessage>>>>,
    control: SyncSender<EncoderControl>,
    outcome: Arc<Mutex<RecordFinish>>,
    mp4_path: Arc<PathBuf>,
    fps: f64,
    settings_incomplete: Arc<AtomicBool>,
    failure: Arc<AtomicBool>,
    finish_timeout: Duration,
    #[cfg(feature = "render-diagnostics")]
    diagnostics: Arc<RecorderDiagnostics>,
}

/// Spawn the supervisor thread for a prepared recording, keeping the
/// shared state the active recording needs.
fn spawn_supervisor(
    preparation: ArmPreparation,
) -> Result<(JoinHandle<()>, ActiveParts), RecordError> {
    let task_mp4_path = Arc::clone(&preparation.mp4_path);
    let supervisor_sender = Arc::clone(&preparation.sender);
    let supervisor_outcome = Arc::clone(&preparation.outcome);
    let supervisor_settings_incomplete = Arc::clone(&preparation.settings_incomplete);
    let supervisor_failure = Arc::clone(&preparation.failure);
    #[cfg(feature = "render-diagnostics")]
    let supervisor_diagnostics = Arc::clone(&preparation.diagnostics);
    let supervisor = thread::Builder::new()
        .name("headed-record-supervisor".to_string())
        .spawn(move || {
            run_supervisor(super::supervisor::SupervisorInputs {
                binary: preparation.binary,
                paths: RecordPaths {
                    mp4_path: task_mp4_path,
                    sidecar_path: preparation.sidecar_path,
                    settings_path: preparation.settings_path,
                },
                meta: RecordMeta {
                    fps: preparation.fps,
                    header: preparation.header,
                    settings_header: preparation.settings_header,
                },
                channels: RecordChannels {
                    receiver: preparation.frame_receiver,
                    control: preparation.control_receiver,
                    sender: supervisor_sender,
                },
                shared: RecordShared {
                    outcome: supervisor_outcome,
                    settings_incomplete: supervisor_settings_incomplete,
                    forced_failure: supervisor_failure,
                },
                #[cfg(feature = "render-diagnostics")]
                diagnostics: supervisor_diagnostics,
                permit: preparation.permit,
            })
        })
        .map_err(|_| {
            #[cfg(feature = "render-diagnostics")]
            preparation.diagnostics.finalization_finished(
                RecordFinish::Failed,
                "not_started",
                "not_started",
                "not_started",
                None,
            );
            RecordError::WorkerStart
        })?;
    Ok((
        supervisor,
        ActiveParts {
            sender: preparation.sender,
            control: preparation.control_sender,
            outcome: preparation.outcome,
            mp4_path: preparation.mp4_path,
            fps: preparation.fps,
            settings_incomplete: preparation.settings_incomplete,
            failure: preparation.failure,
            finish_timeout: preparation.finish_timeout,
            #[cfg(feature = "render-diagnostics")]
            diagnostics: preparation.diagnostics,
        },
    ))
}

/// Build the active recording from the post-spawn shared state.
fn active_recording(parts: ActiveParts, supervisor: JoinHandle<()>) -> ActiveRecording {
    ActiveRecording {
        sender: parts.sender,
        control: parts.control,
        supervisor: Some(supervisor),
        outcome: parts.outcome,
        mp4_path: parts.mp4_path,
        fps: parts.fps,
        width: 0,
        height: 0,
        started: Instant::now(),
        settings: SettingsTracker::default(),
        settings_incomplete: parts.settings_incomplete,
        failure: parts.failure,
        finish_timeout: parts.finish_timeout,
        queued: 0,
        dropped: 0,
        size_mismatch: 0,
        #[cfg(feature = "render-diagnostics")]
        diagnostics: parts.diagnostics,
    }
}

/// Opt-in headed recorder with bounded asynchronous capture and finalization.
/// Drop requests termination without joining.
pub struct HeadedRecord {
    config: HeadedRecordConfig,
    pacer: RecordPacer,
    active: Option<ActiveRecording>,
    finalizing: Option<FinalizingRecording>,
    done: bool,
}

impl HeadedRecord {
    /// Read the switch, cadence, and deadline overrides from the environment.
    pub fn from_env() -> Self {
        let config = HeadedRecordConfig::from_env();
        let interval = config.interval();
        Self {
            config,
            pacer: RecordPacer::new(interval),
            active: None,
            finalizing: None,
            done: false,
        }
    }

    /// Recording requested and neither armed nor finished.
    pub fn needs_arm(&self) -> bool {
        self.config.enabled && self.active.is_none() && self.finalizing.is_none() && !self.done
    }

    /// True while accepting frames.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Whether recording was requested and passed process activation.
    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    /// Deadline for a capture opportunity using configured policy.
    pub fn readback_deadline(&self, now: Instant) -> Option<Instant> {
        self.config.readback_deadline(now)
    }

    /// Keep a sleeping UI on the configured capture cadence. Finalization
    /// polls at that same cadence without waiting for the supervisor.
    pub fn next_ui_deadline(&self, now: Instant) -> Option<Instant> {
        if self.is_active() {
            Some(self.pacer.next.unwrap_or(now))
        } else if self.is_finalizing() {
            now.checked_add(self.pacer.interval)
        } else {
            None
        }
    }

    /// Give up recording for this run without arming.
    pub fn abandon(&mut self) {
        self.config.enabled = false;
        self.done = true;
    }

    /// Queue one saved-setting transition without performing file I/O.
    pub fn note_setting(&mut self, setting: &str, state: SettingState, error: &str) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let t_secs = active.started.elapsed().as_secs_f64();
        let lines = match active.settings.lines_for(t_secs, setting, state, error) {
            Ok(lines) => lines,
            Err(_) => {
                active.settings_incomplete.store(true, Ordering::Release);
                return;
            }
        };
        for line in lines.into_iter().flatten() {
            active.push_setting(line);
        }
    }

    /// True after a finish request has transferred ownership to the supervisor.
    pub fn is_finalizing(&self) -> bool {
        self.finalizing.is_some()
    }

    /// Count recorder opportunities refused before a readback was accepted.
    pub fn note_capture_drops(&mut self, count: u64) {
        if let Some(active) = self.active.as_mut() {
            active.dropped = active.dropped.saturating_add(count);
        }
    }

    pub fn note_capture_drop(&mut self) {
        self.note_capture_drops(1);
    }

    /// Mark the settings sidecar incomplete after an event queue overflow.
    pub fn note_settings_incomplete(&mut self) {
        if let Some(active) = self.active.as_ref() {
            active.settings_incomplete.store(true, Ordering::Release);
        }
    }

    /// Start the bounded writer/supervisor pair after validating metadata.
    /// No encoder or file work is performed on the UI thread.
    pub fn arm(&mut self, shot_dir: &Path, scenario: &str) -> Result<(), RecordError> {
        if !self.needs_arm() {
            return Ok(());
        }
        let result = self.arm_inner(shot_dir, scenario);
        if result.is_err() {
            self.config.enabled = false;
            self.done = true;
        }
        result
    }

    fn arm_inner(&mut self, shot_dir: &Path, scenario: &str) -> Result<(), RecordError> {
        let preparation = self.prepare_arm(shot_dir, scenario)?;
        let (supervisor, parts) = spawn_supervisor(preparation)?;
        log_diagnostic(
            api::hostlog::Level::Info,
            format_args!(
                "headed record: {scenario} -> {} @ {} fps",
                parts.mp4_path.display(),
                parts.fps
            ),
        );
        self.active = Some(active_recording(parts, supervisor));
        Ok(())
    }

    fn prepare_arm(&self, shot_dir: &Path, scenario: &str) -> Result<ArmPreparation, RecordError> {
        self.config.validate_policy(Instant::now())?;
        let header = bounded_sidecar_header(scenario, self.config.fps)?;
        let settings_header = bounded_settings_header(scenario)?;
        let mp4_path = Arc::new(super::supervisor::checked_child_path(
            shot_dir,
            RECORD_MP4_NAME,
        )?);
        let sidecar_path = Arc::new(super::supervisor::checked_child_path(
            shot_dir,
            RECORD_SIDECAR_NAME,
        )?);
        let settings_path = Arc::new(super::supervisor::checked_child_path(
            shot_dir,
            RECORD_SETTINGS_NAME,
        )?);
        let binary_name = super::supervisor::ffmpeg_candidate();
        let binary =
            super::supervisor::which_ffmpeg(&binary_name).ok_or(RecordError::EncoderUnavailable)?;
        let permit = RecorderPermit::try_acquire()?;
        let (frame_sender, frame_receiver) = sync_channel::<EncoderMessage>(RECORD_QUEUE);
        let (control_sender, control_receiver) = sync_channel::<EncoderControl>(1);
        #[cfg(feature = "render-diagnostics")]
        let diagnostics = Arc::new(RecorderDiagnostics::new(RECORD_QUEUE));
        Ok(ArmPreparation {
            fps: self.config.fps,
            header,
            settings_header,
            mp4_path,
            sidecar_path,
            settings_path,
            binary,
            permit,
            control_sender,
            frame_receiver,
            control_receiver,
            sender: Arc::new(Mutex::new(Some(frame_sender))),
            outcome: Arc::new(Mutex::new(RecordFinish::Idle)),
            settings_incomplete: Arc::new(AtomicBool::new(false)),
            failure: Arc::new(AtomicBool::new(false)),
            finish_timeout: self.config.finish_timeout,
            #[cfg(feature = "render-diagnostics")]
            diagnostics,
        })
    }

    /// True when a capture is due this frame (only while armed).
    pub fn is_due(&mut self, now: Instant) -> bool {
        self.is_active() && self.pacer.poll(now)
    }

    /// Move readback frames into the bounded writer queue.
    pub fn pump_frames(
        &mut self,
        frames: Vec<RecordFrame>,
        step: &StepInfo,
    ) -> Result<(), RecordError> {
        self.pump_frames_inner(frames, step)
    }

    fn pump_frames_inner(
        &mut self,
        frames: Vec<RecordFrame>,
        step: &StepInfo,
    ) -> Result<(), RecordError> {
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        for frame in frames {
            let Some(expected_bytes) = checked_raw_frame_bytes(frame.width, frame.height) else {
                active.size_mismatch = active.size_mismatch.saturating_add(1);
                continue;
            };
            if frame.pixels.rgba_bytes().len() != expected_bytes {
                active.size_mismatch = active.size_mismatch.saturating_add(1);
                continue;
            }
            if active.width == 0 {
                active.width = frame.width;
                active.height = frame.height;
            }
            if frame.width != active.width || frame.height != active.height {
                active.size_mismatch = active.size_mismatch.saturating_add(1);
                continue;
            }
            let frame_index = active.queued;
            let sidecar_line = bounded_sidecar_line(super::sidecar::SidecarLineFacts {
                t_secs: frame_index as f64 / active.fps,
                frame: frame_index,
                step: step.step,
                total: step.total,
                tick: step.tick,
                stamp: frame.stamp,
                name: &step.name,
            })
            .inspect_err(|_| {
                active.failure.store(true, Ordering::Release);
            })?;
            active.push(EncoderFrame {
                width: frame.width,
                height: frame.height,
                pixels: frame.pixels,
                sidecar_line,
                stamp: frame.stamp,
            });
            // Only now has this raw image transferred to one of the eight
            // queue slots (or been destroyed by explicit queue refusal).
            drop(frame.readback_permit);
        }
        Ok(())
    }

    /// Request finalization without waiting on a writer, process, or disk.
    pub fn request_finish(&mut self, now: Instant) {
        if self.done {
            return;
        }
        self.done = true;
        let Some(mut active) = self.active.take() else {
            return;
        };
        // Overflow is conservatively immediate so finalization remains bounded.
        let deadline = now.checked_add(active.finish_timeout).unwrap_or(now);
        {
            let mut outcome = active
                .outcome
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if *outcome == RecordFinish::Idle {
                *outcome = RecordFinish::Finalizing;
            }
        }
        #[cfg(feature = "render-diagnostics")]
        let request_stamp = active.diagnostics.begin_finalization_request();
        let control_result = active.control.try_send(EncoderControl::Finish { deadline });
        #[cfg(feature = "render-diagnostics")]
        {
            let control_status = match &control_result {
                Ok(()) => "accepted",
                Err(TrySendError::Full(_)) => "full",
                Err(TrySendError::Disconnected(_)) => "disconnected",
            };
            active
                .diagnostics
                .finish_finalization_request(request_stamp, control_status);
        }
        let _ = control_result;
        self.finalizing = Some(FinalizingRecording {
            outcome: active.outcome,
            supervisor: active.supervisor.take(),
            mp4_path: active.mp4_path,
            queued: active.queued,
            dropped: active.dropped,
            size_mismatch: active.size_mismatch,
            reported: None,
        });
    }

    /// Request supervisor shutdown; completion remains asynchronous.
    pub fn finish(&mut self) {
        self.request_finish(Instant::now());
    }

    /// Read completion state and join only after the supervisor has exited.
    pub fn poll_finish(&mut self, _now: Instant) -> RecordFinish {
        let Some(finalizing) = self.finalizing.as_mut() else {
            return RecordFinish::Idle;
        };
        let mut status = *finalizing
            .outcome
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let worker_finished = finalizing
            .supervisor
            .as_ref()
            .is_none_or(JoinHandle::is_finished);
        if !worker_finished && status != RecordFinish::TimedOut {
            status = RecordFinish::Finalizing;
        }
        if matches!(
            status,
            RecordFinish::Complete | RecordFinish::TimedOut | RecordFinish::Failed
        ) && finalizing.reported != Some(status)
        {
            let level = if status == RecordFinish::Complete {
                api::hostlog::Level::Info
            } else {
                api::hostlog::Level::Error
            };
            log_diagnostic(
                level,
                format_args!(
                    "headed record: {} ({status:?}, {} queued, {} dropped, {} resized)",
                    finalizing.mp4_path.display(),
                    finalizing.queued,
                    finalizing.dropped,
                    finalizing.size_mismatch
                ),
            );
            finalizing.reported = Some(status);
        }
        if worker_finished {
            if let Some(supervisor) = finalizing.supervisor.take() {
                if supervisor.join().is_err() && status != RecordFinish::TimedOut {
                    status = RecordFinish::Failed;
                    *finalizing
                        .outcome
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()) = status;
                }
            }
            self.finalizing = None;
        }
        status
    }
}

impl Drop for HeadedRecord {
    fn drop(&mut self) {
        self.request_finish(Instant::now());
    }
}
