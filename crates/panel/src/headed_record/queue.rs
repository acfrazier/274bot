//! The bounded writer queue's message and control types, plus the writer
//! readiness and first-frame metadata it reports back to the supervisor.

use std::sync::mpsc::SyncSender;
use std::sync::Mutex;
use std::time::Instant;

use super::frames::{BoundedText, EncoderFrame};

/// One frame or settings transition in the shared bounded writer queue.
pub(super) enum EncoderMessage {
    Frame(EncoderFrame),
    Setting(BoundedText<4096>),
}

pub(super) enum EncoderControl {
    Finish { deadline: Instant },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WriterReady {
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct WriterFrameInfo {
    pub(super) width: u32,
    pub(super) height: u32,
}

pub(super) fn close_frame_sender(sender: &Mutex<Option<SyncSender<EncoderMessage>>>) {
    sender
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
}
