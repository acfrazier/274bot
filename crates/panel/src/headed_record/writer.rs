//! The writer thread: creates the sidecar and settings files, then drains
//! the bounded queue, piping frame pixels into ffmpeg's stdin and appending
//! sidecar lines. Never waits on the encoder beyond a blocking receive.

use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
#[cfg(feature = "render-diagnostics")]
use std::sync::Arc;

#[cfg(feature = "render-diagnostics")]
use super::diagnostics::RecorderDiagnostics;
use super::frames::{checked_raw_frame_bytes, BoundedText, EncoderFrame, RecordingStamp};
use super::queue::{EncoderMessage, WriterFrameInfo, WriterReady};

const SETTINGS_INCOMPLETE_MARKER: &str =
    "# incomplete: one or more setting transitions were dropped from a bounded event queue";

/// The sidecar and settings files the writer creates, and their bounded headers.
pub(super) struct WriterFiles<'a> {
    pub(super) sidecar_path: &'a Path,
    pub(super) settings_path: &'a Path,
    pub(super) header: BoundedText<4096>,
    pub(super) settings_header: BoundedText<4096>,
}

/// The channels and shared flags the supervisor hands the writer thread.
pub(super) struct WriterInputs<'a> {
    pub(super) stdin_receiver: Receiver<ChildStdin>,
    pub(super) receiver: Receiver<EncoderMessage>,
    pub(super) first_frame_ready: SyncSender<WriterFrameInfo>,
    pub(super) ready: SyncSender<WriterReady>,
    pub(super) files: WriterFiles<'a>,
    pub(super) settings_incomplete: &'a AtomicBool,
    #[cfg(feature = "render-diagnostics")]
    pub(super) diagnostics: Arc<RecorderDiagnostics>,
}

pub(super) enum RecordFailure {
    Io(std::io::Error),
    InvalidFrame,
    InvalidMetadata,
    WriterChannelClosed,
    WriterPanicked,
}

#[derive(Debug)]
pub(super) struct EncoderOutcome {
    pub(super) frames_written: u64,
}

pub(super) fn display_record_failure(error: &RecordFailure) -> String {
    match error {
        RecordFailure::Io(error) => error.to_string(),
        RecordFailure::InvalidFrame => "invalid frame geometry".to_string(),
        RecordFailure::InvalidMetadata => "invalid sidecar stamp".to_string(),
        RecordFailure::WriterChannelClosed => "recorder writer channel closed".to_string(),
        RecordFailure::WriterPanicked => "recorder writer panicked".to_string(),
    }
}

fn write_encoder_frame(
    stdin: &mut ChildStdin,
    sidecar: &mut File,
    frame: EncoderFrame,
) -> Result<(), RecordFailure> {
    let expected =
        checked_raw_frame_bytes(frame.width, frame.height).ok_or(RecordFailure::InvalidFrame)?;
    let pixels = frame.pixels.rgba_bytes();
    if pixels.len() != expected {
        return Err(RecordFailure::InvalidFrame);
    }
    let RecordingStamp::Window { paint_sequence } = frame.stamp;
    let mut stamp = BoundedText::<32>::default();
    write!(stamp, "stamp=window:{paint_sequence}").map_err(|_| RecordFailure::InvalidMetadata)?;
    if !frame.sidecar_line.as_str().contains(stamp.as_str()) {
        return Err(RecordFailure::InvalidMetadata);
    }
    stdin.write_all(pixels).map_err(RecordFailure::Io)?;
    sidecar
        .write_all(frame.sidecar_line.as_str().as_bytes())
        .and_then(|_| sidecar.write_all(b"\n"))
        .map_err(RecordFailure::Io)
}

/// Create the sidecar and settings files and write their bounded headers.
fn create_sidecar_files(
    sidecar_path: &Path,
    settings_path: &Path,
    header: &BoundedText<4096>,
    settings_header: &BoundedText<4096>,
) -> Result<(File, File), RecordFailure> {
    if let Some(parent) = sidecar_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent).map_err(RecordFailure::Io)?;
    }
    let mut sidecar = File::create(sidecar_path).map_err(RecordFailure::Io)?;
    let mut settings = File::create(settings_path).map_err(RecordFailure::Io)?;
    sidecar
        .write_all(header.as_str().as_bytes())
        .and_then(|_| sidecar.write_all(b"\n"))
        .map_err(RecordFailure::Io)?;
    settings
        .write_all(settings_header.as_str().as_bytes())
        .and_then(|_| settings.write_all(b"\n"))
        .map_err(RecordFailure::Io)?;
    Ok((sidecar, settings))
}

/// The writer thread's mutable state: the two output files, the lazily
/// admitted ffmpeg stdin, and the frame count.
struct WriterSession<'a> {
    inputs: WriterInputs<'a>,
    sidecar: File,
    settings: File,
    stdin: Option<ChildStdin>,
    frames_written: u64,
}

impl<'a> WriterSession<'a> {
    /// Create the output files and announce readiness on the supervisor channel.
    fn open(inputs: WriterInputs<'a>) -> Result<Self, RecordFailure> {
        let files = match create_sidecar_files(
            inputs.files.sidecar_path,
            inputs.files.settings_path,
            &inputs.files.header,
            &inputs.files.settings_header,
        ) {
            Ok(files) => files,
            Err(error) => {
                let _ = inputs.ready.send(WriterReady::Failed);
                return Err(error);
            }
        };
        if inputs.ready.send(WriterReady::Ready).is_err() {
            return Err(RecordFailure::WriterChannelClosed);
        }
        let (sidecar, settings) = files;
        Ok(Self {
            inputs,
            sidecar,
            settings,
            stdin: None,
            frames_written: 0,
        })
    }

    /// Drain the queue until the sender disconnects, then flush both files.
    fn run(mut self) -> Result<EncoderOutcome, RecordFailure> {
        while let Some(message) = self.receive() {
            if !self.consume(message)? {
                break;
            }
        }
        if self.inputs.settings_incomplete.load(Ordering::Acquire) {
            self.settings
                .write_all(SETTINGS_INCOMPLETE_MARKER.as_bytes())
                .and_then(|_| self.settings.write_all(b"\n"))
                .map_err(RecordFailure::Io)?;
        }
        self.sidecar.flush().map_err(RecordFailure::Io)?;
        self.settings.flush().map_err(RecordFailure::Io)?;
        drop(self.stdin);
        Ok(EncoderOutcome {
            frames_written: self.frames_written,
        })
    }

    /// Receive one queued message, recording the dequeue diagnostics.
    fn receive(&mut self) -> Option<EncoderMessage> {
        #[cfg(feature = "render-diagnostics")]
        self.inputs.diagnostics.begin_receive();
        let message = self.inputs.receiver.recv();
        #[cfg(feature = "render-diagnostics")]
        {
            if let Ok(message) = &message {
                let (kind, frame_identity) = message.diagnostic_identity();
                self.inputs
                    .diagnostics
                    .record_dequeued(kind, frame_identity);
            }
            self.inputs.diagnostics.finish_receive();
        }
        message.ok()
    }

    /// Apply one queued message. `false` means the encoder stdin receiver
    /// closed before the first frame, so draining stops.
    fn consume(&mut self, message: EncoderMessage) -> Result<bool, RecordFailure> {
        match message {
            EncoderMessage::Frame(frame) => self.write_frame(frame),
            EncoderMessage::Setting(line) => {
                self.settings
                    .write_all(line.as_str().as_bytes())
                    .and_then(|_| self.settings.write_all(b"\n"))
                    .map_err(RecordFailure::Io)?;
                Ok(true)
            }
        }
    }

    /// Admit the encoder stdin on the first frame, then write the frame.
    fn write_frame(&mut self, frame: EncoderFrame) -> Result<bool, RecordFailure> {
        if self.stdin.is_none() {
            let info = WriterFrameInfo {
                width: frame.width,
                height: frame.height,
            };
            self.inputs
                .first_frame_ready
                .send(info)
                .map_err(|_| RecordFailure::WriterChannelClosed)?;
            let Ok(input) = self.inputs.stdin_receiver.recv() else {
                return Ok(false);
            };
            self.stdin = Some(input);
        }
        write_encoder_frame(
            self.stdin
                .as_mut()
                .expect("first frame admits the encoder stdin"),
            &mut self.sidecar,
            frame,
        )?;
        self.frames_written = self.frames_written.saturating_add(1);
        Ok(true)
    }
}

pub(super) fn run_writer(inputs: WriterInputs<'_>) -> Result<EncoderOutcome, RecordFailure> {
    let session = WriterSession::open(inputs)?;
    session.run()
}
