//! Atomic-only observations for one recorder session, behind the
//! `render-diagnostics` feature. The occupancy counter includes in-flight
//! send reservations so a fast receiver cannot underflow it. Queue-full
//! events come only from the channel's actual Full result.

#[cfg(feature = "render-diagnostics")]
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
#[cfg(feature = "render-diagnostics")]
use std::time::Instant;

#[cfg(feature = "render-diagnostics")]
use super::frames::RecordingStamp;
#[cfg(feature = "render-diagnostics")]
use super::log_diagnostic;
#[cfg(feature = "render-diagnostics")]
use super::queue::EncoderMessage;
#[cfg(feature = "render-diagnostics")]
use super::recorder::RecordFinish;

#[cfg(feature = "render-diagnostics")]
static NEXT_RECORDER_DIAGNOSTIC_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(feature = "render-diagnostics")]
const NO_FINALIZATION_REQUEST: u64 = u64::MAX;

#[cfg(feature = "render-diagnostics")]
#[derive(Clone, Copy)]
pub(super) enum DiagnosticMessageKind {
    Frame,
    Setting,
}

#[cfg(feature = "render-diagnostics")]
impl DiagnosticMessageKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "Frame",
            Self::Setting => "Setting",
        }
    }
}

#[cfg(feature = "render-diagnostics")]
#[derive(Clone, Copy)]
pub(super) enum QueueSendStatus {
    Accepted,
    Full,
    Disconnected,
    LockContended,
    LockPoisoned,
    NoSender,
    WriterNotReady,
}

#[cfg(feature = "render-diagnostics")]
impl QueueSendStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Full => "full",
            Self::Disconnected => "disconnected",
            Self::LockContended => "lock_contended",
            Self::LockPoisoned => "lock_poisoned",
            Self::NoSender => "no_sender",
            Self::WriterNotReady => "writer_not_ready",
        }
    }

    fn event_kind(self) -> &'static str {
        match self {
            Self::Accepted => "send_accepted",
            Self::Full => "send_full",
            Self::Disconnected => "send_disconnected",
            Self::LockContended => "send_lock_contended",
            Self::LockPoisoned => "send_lock_poisoned",
            Self::NoSender => "send_no_sender",
            Self::WriterNotReady => "setting_writer_not_ready",
        }
    }
}

#[cfg(feature = "render-diagnostics")]
#[derive(Clone, Copy)]
pub(super) struct RecorderEventStamp {
    event_order: u64,
    elapsed_ns: u64,
}

#[cfg(feature = "render-diagnostics")]
pub(super) struct QueueSendTicket {
    stamp: RecorderEventStamp,
    receive_sequence: Option<u64>,
    queue_occupancy: Option<usize>,
    frame_identity: Option<u64>,
}

#[cfg(feature = "render-diagnostics")]
struct JsonOptional<T>(Option<T>);

#[cfg(feature = "render-diagnostics")]
impl<T: std::fmt::Display> std::fmt::Display for JsonOptional<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Some(value) => write!(formatter, "{value}"),
            None => formatter.write_str("null"),
        }
    }
}

#[cfg(feature = "render-diagnostics")]
struct JsonOptionalString(Option<&'static str>);

#[cfg(feature = "render-diagnostics")]
impl std::fmt::Display for JsonOptionalString {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(value) => write!(formatter, "\"{value}\""),
            None => formatter.write_str("null"),
        }
    }
}

/// Atomic-only observations for one recorder session. The occupancy counter
/// includes in-flight send reservations so a fast receiver cannot underflow
/// it. Queue-full events come only from the channel's actual Full result.
#[cfg(feature = "render-diagnostics")]
pub(super) struct RecorderDiagnostics {
    recorder_id: u64,
    started: Instant,
    event_order: AtomicU64,
    queue_capacity: usize,
    queue_occupancy: AtomicUsize,
    send_sequence: AtomicU64,
    receive_sequence: AtomicU64,
    finalization_requested_ns: AtomicU64,
}

#[cfg(feature = "render-diagnostics")]
impl RecorderDiagnostics {
    pub(super) fn new(queue_capacity: usize) -> Self {
        let diagnostics = Self {
            recorder_id: NEXT_RECORDER_DIAGNOSTIC_ID
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .unwrap_or(0),
            started: Instant::now(),
            event_order: AtomicU64::new(1),
            queue_capacity,
            queue_occupancy: AtomicUsize::new(0),
            send_sequence: AtomicU64::new(0),
            receive_sequence: AtomicU64::new(0),
            finalization_requested_ns: AtomicU64::new(NO_FINALIZATION_REQUEST),
        };
        let stamp = diagnostics.next_event_stamp();
        diagnostics.emit(
            stamp,
            "recorder_started",
            Some(0),
            None,
            None,
            format_args!(""),
        );
        diagnostics
    }

    fn next_event_stamp(&self) -> RecorderEventStamp {
        let event_order = self
            .event_order
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .unwrap_or(0);
        RecorderEventStamp {
            event_order,
            elapsed_ns: self.started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64,
        }
    }

    fn emit(
        &self,
        stamp: RecorderEventStamp,
        kind: &'static str,
        queue_occupancy: Option<usize>,
        message_kind: Option<DiagnosticMessageKind>,
        frame_identity: Option<u64>,
        fields: std::fmt::Arguments<'_>,
    ) {
        log_diagnostic(
            api::hostlog::Level::Info,
            format_args!(
                "{{\"record\":\"event\",\"schema\":\"headed_record_diagnostics.v1\",\"recorder_id\":{},\"event_order\":{},\"elapsed_ns\":{},\"kind\":\"{}\",\"queue_occupancy\":{},\"queue_capacity\":{},\"message_kind\":{},\"frame_identity\":{}{fields}}}",
                self.recorder_id,
                stamp.event_order,
                stamp.elapsed_ns,
                kind,
                JsonOptional(queue_occupancy),
                self.queue_capacity,
                JsonOptionalString(message_kind.map(DiagnosticMessageKind::as_str)),
                JsonOptional(frame_identity),
            ),
        );
    }

    pub(super) fn begin_send(&self, frame_identity: Option<u64>) -> QueueSendTicket {
        self.send_sequence.fetch_add(1, Ordering::SeqCst);
        let receive_before = self.receive_sequence.load(Ordering::SeqCst);
        let stamp = self.next_event_stamp();
        let queue_occupancy = self
            .queue_occupancy
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        let receive_after = self.receive_sequence.load(Ordering::SeqCst);
        let receive_sequence = (receive_before == receive_after
            && receive_before.is_multiple_of(2))
        .then_some(receive_before);
        QueueSendTicket {
            stamp,
            receive_sequence,
            queue_occupancy: receive_sequence.map(|_| queue_occupancy),
            frame_identity,
        }
    }

    pub(super) fn finish_send(
        &self,
        ticket: QueueSendTicket,
        kind: DiagnosticMessageKind,
        status: QueueSendStatus,
    ) {
        if !matches!(status, QueueSendStatus::Accepted) {
            self.queue_occupancy.fetch_sub(1, Ordering::SeqCst);
        }
        self.send_sequence.fetch_add(1, Ordering::SeqCst);

        let queue_occupancy = match status {
            QueueSendStatus::Accepted => {
                let receive_after = self.receive_sequence.load(Ordering::SeqCst);
                ticket
                    .receive_sequence
                    .filter(|sequence| {
                        *sequence == receive_after && receive_after.is_multiple_of(2)
                    })
                    .and(ticket.queue_occupancy)
            }
            QueueSendStatus::Full => Some(self.queue_capacity),
            QueueSendStatus::Disconnected
            | QueueSendStatus::LockContended
            | QueueSendStatus::LockPoisoned
            | QueueSendStatus::NoSender
            | QueueSendStatus::WriterNotReady => None,
        };
        self.emit(
            ticket.stamp,
            status.event_kind(),
            queue_occupancy,
            Some(kind),
            ticket.frame_identity,
            format_args!(",\"status\":\"{}\"", status.as_str()),
        );
    }

    pub(super) fn record_unattempted_send(
        &self,
        kind: DiagnosticMessageKind,
        status: QueueSendStatus,
        frame_identity: Option<u64>,
    ) {
        let stamp = self.next_event_stamp();
        let queue_occupancy = match status {
            QueueSendStatus::LockContended | QueueSendStatus::LockPoisoned => {
                self.queue_depth_if_stable()
            }
            QueueSendStatus::NoSender | QueueSendStatus::Disconnected => None,
            QueueSendStatus::Accepted | QueueSendStatus::Full | QueueSendStatus::WriterNotReady => {
                None
            }
        };
        self.emit(
            stamp,
            status.event_kind(),
            queue_occupancy,
            Some(kind),
            frame_identity,
            format_args!(",\"status\":\"{}\"", status.as_str()),
        );
    }

    pub(super) fn begin_receive(&self) {
        self.receive_sequence.fetch_add(1, Ordering::SeqCst);
    }

    pub(super) fn record_dequeued(&self, kind: DiagnosticMessageKind, frame_identity: Option<u64>) {
        self.queue_occupancy.fetch_sub(1, Ordering::SeqCst);
        let queue_occupancy = self.queue_depth_if_send_stable();
        let stamp = self.next_event_stamp();
        self.emit(
            stamp,
            "dequeued",
            queue_occupancy,
            Some(kind),
            frame_identity,
            format_args!(",\"status\":\"dequeued\""),
        );
    }

    pub(super) fn finish_receive(&self) {
        self.receive_sequence.fetch_add(1, Ordering::SeqCst);
    }

    fn queue_depth_if_send_stable(&self) -> Option<usize> {
        let before = self.send_sequence.load(Ordering::SeqCst);
        if !before.is_multiple_of(2) {
            return None;
        }
        let queue_occupancy = self.queue_occupancy.load(Ordering::SeqCst);
        let after = self.send_sequence.load(Ordering::SeqCst);
        (before == after && after.is_multiple_of(2)).then_some(queue_occupancy)
    }

    fn queue_depth_if_stable(&self) -> Option<usize> {
        let send_before = self.send_sequence.load(Ordering::SeqCst);
        let receive_before = self.receive_sequence.load(Ordering::SeqCst);
        if !send_before.is_multiple_of(2) || !receive_before.is_multiple_of(2) {
            return None;
        }
        let queue_occupancy = self.queue_occupancy.load(Ordering::SeqCst);
        let receive_after = self.receive_sequence.load(Ordering::SeqCst);
        let send_after = self.send_sequence.load(Ordering::SeqCst);
        (send_before == send_after
            && receive_before == receive_after
            && send_after.is_multiple_of(2)
            && receive_after.is_multiple_of(2))
        .then_some(queue_occupancy)
    }

    pub(super) fn begin_finalization_request(&self) -> RecorderEventStamp {
        let stamp = self.next_event_stamp();
        let _ = self.finalization_requested_ns.compare_exchange(
            NO_FINALIZATION_REQUEST,
            stamp.elapsed_ns,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        stamp
    }

    pub(super) fn finish_finalization_request(
        &self,
        stamp: RecorderEventStamp,
        control_status: &'static str,
    ) {
        self.emit(
            stamp,
            "drain_requested",
            self.queue_depth_if_stable(),
            None,
            None,
            format_args!(",\"control_status\":\"{control_status}\""),
        );
    }

    pub(super) fn finalization_finished(
        &self,
        status: RecordFinish,
        writer_state: &'static str,
        writer_result: &'static str,
        child_state: &'static str,
        child_exit_code: Option<i32>,
    ) {
        let stamp = self.next_event_stamp();
        let request_ns = self.finalization_requested_ns.load(Ordering::SeqCst);
        let is_drain = request_ns != NO_FINALIZATION_REQUEST;
        let queue_occupancy = (status == RecordFinish::Complete)
            .then(|| self.queue_depth_if_stable())
            .flatten()
            .filter(|queue_occupancy| *queue_occupancy == 0);
        let kind = if is_drain {
            "drain_completed"
        } else {
            "recorder_finished"
        };
        if is_drain {
            self.emit(
                stamp,
                kind,
                queue_occupancy,
                None,
                None,
                format_args!(
                    ",\"record_finish\":\"{}\",\"finish_request_elapsed_ns\":{},\"lifetime_ns\":{},\"writer_state\":\"{}\",\"writer_result\":\"{}\",\"child_state\":\"{}\",\"child_exit_code\":{}",
                    record_finish_name(status),
                    request_ns,
                    stamp.elapsed_ns.saturating_sub(request_ns),
                    writer_state,
                    writer_result,
                    child_state,
                    JsonOptional(child_exit_code)
                ),
            );
        } else {
            self.emit(
                stamp,
                kind,
                queue_occupancy,
                None,
                None,
                format_args!(
                    ",\"record_finish\":\"{}\",\"finish_request_elapsed_ns\":null,\"lifetime_ns\":null,\"writer_state\":\"{}\",\"writer_result\":\"{}\",\"child_state\":\"{}\",\"child_exit_code\":{}",
                    record_finish_name(status),
                    writer_state,
                    writer_result,
                    child_state,
                    JsonOptional(child_exit_code)
                ),
            );
        }
    }
}

#[cfg(feature = "render-diagnostics")]
fn record_finish_name(status: RecordFinish) -> &'static str {
    match status {
        RecordFinish::Idle => "Idle",
        RecordFinish::Finalizing => "Finalizing",
        RecordFinish::Complete => "Complete",
        RecordFinish::TimedOut => "TimedOut",
        RecordFinish::Failed => "Failed",
    }
}

#[cfg(feature = "render-diagnostics")]
impl EncoderMessage {
    pub(super) fn diagnostic_identity(&self) -> (DiagnosticMessageKind, Option<u64>) {
        match self {
            Self::Frame(frame) => {
                let RecordingStamp::Window { paint_sequence } = frame.stamp;
                (DiagnosticMessageKind::Frame, Some(paint_sequence))
            }
            Self::Setting(_) => (DiagnosticMessageKind::Setting, None),
        }
    }
}

#[cfg(feature = "render-diagnostics")]
pub(super) fn record_finish_completion(disconnected_at: Option<Instant>) {
    if let Some(disconnected_at) = disconnected_at {
        log_diagnostic(
            api::hostlog::Level::Info,
            format_args!(
                "render timing: record_disconnect_to_completion_ns={}",
                disconnected_at.elapsed().as_nanos()
            ),
        );
    }
}
