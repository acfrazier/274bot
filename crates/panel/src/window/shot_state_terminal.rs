//! [`ShotState`] terminal-ledger methods: recording arming, terminal
//! outcomes, write-pending charging and the metadata byte accounting.

use std::mem;
use std::time::Instant;

use super::capture::{
    copy_text_with_capacity, CaptureError, ShotStatus, TerminalOutcome, TerminalStatus,
    CAPTURE_NAME_BYTES, CAPTURE_QUEUE,
};
#[cfg(feature = "live-harness")]
use super::capture::{discard_capture_for_failure, ShotCapture};
use super::shot_state::ShotState;

impl ShotState {
    pub fn set_ui_work_deadline(&mut self, deadline: Option<Instant>) {
        self.ui_work_deadline = deadline;
    }

    pub fn set_ui_pacing(&mut self, pacing: super::pacing::UiPacing) {
        self.ui_pacing = pacing;
    }

    /// Drop pending work for `labels` and retain a terminal failure so a
    /// later unready buffer cannot write after the drain/error.
    pub fn fail_labels(&mut self, labels: &[impl AsRef<str>], error: &str) {
        let wanted: Vec<&str> = labels.iter().map(|label| label.as_ref()).collect();
        self.cancel_capture_requests(|candidate| wanted.contains(&candidate));
        for label in labels {
            self.mark_failed(label.as_ref(), error);
        }
    }

    #[cfg(feature = "live-harness")]
    pub(crate) fn fail_capture_label(
        &mut self,
        label: &str,
        error: CaptureError,
    ) -> Result<(), CaptureError> {
        self.cancel_capture_requests(|candidate| candidate == label);
        self.mark_failed_capture(label, error)
    }

    fn cancel_capture_requests(&mut self, matches_label: impl Fn(&str) -> bool) {
        let failed_actor_capture = self.actor_capture.is_some()
            && (self.wanted.iter().any(|(wanted, _)| matches_label(wanted))
                || self
                    .active_capture
                    .as_ref()
                    .and_then(|active| active.label.as_ref())
                    .is_some_and(|active| matches_label(active)));
        self.requests
            .retain(|request| !matches_label(&request.label));
        self.wanted_deadlines.resize(self.wanted.len(), None);
        let mut index = 0;
        while index < self.wanted.len() {
            if matches_label(&self.wanted[index].0) {
                self.wanted.remove(index);
                self.wanted_deadlines.remove(index);
            } else {
                index += 1;
            }
        }
        self.done.retain(|capture| !matches_label(&capture.label));
        if self
            .active_capture
            .as_ref()
            .and_then(|active| active.label.as_ref())
            .is_some_and(|active| matches_label(active))
        {
            self.active_capture = None;
        }
        if failed_actor_capture {
            self.actor_capture = None;
            self.reset_actor_display_confirmation();
        }
    }

    pub fn mark_written(&mut self, label: &str) {
        let pending_label = self.take_write_pending_label(label);
        let bytes = pending_label.as_ref().map_or(label.len(), String::capacity);
        let Ok(available) = self.admit_terminal_label(label, bytes) else {
            return;
        };
        let owned_label = match pending_label {
            Some(label) => label,
            None => match copy_text_with_capacity(label, available) {
                Ok(label) => label,
                Err(_) => return,
            },
        };
        self.terminal.push(TerminalStatus {
            label: owned_label,
            outcome: TerminalOutcome::Written,
        });
    }

    pub fn mark_failed(&mut self, label: &str, error: &str) {
        let pending_label = self.take_write_pending_label(label);
        let bytes = pending_label.as_ref().map_or(label.len(), String::capacity);
        let Ok(available) = self.admit_terminal_label(label, bytes) else {
            return;
        };
        let owned_label = match pending_label {
            Some(label) => label,
            None => match copy_text_with_capacity(label, available) {
                Ok(label) => label,
                Err(_) => return,
            },
        };
        let available = self
            .capture_policy
            .metadata_limit
            .get()
            .saturating_sub(self.metadata_bytes().saturating_add(owned_label.capacity()));
        let bounded_error = super::capture::truncate_utf8(error, available);
        let owned_error = match copy_text_with_capacity(bounded_error, available) {
            Ok(error) => error,
            Err(_) => return,
        };
        self.terminal.push(TerminalStatus {
            label: owned_label,
            outcome: TerminalOutcome::Failed(owned_error),
        });
    }

    pub(crate) fn mark_failed_capture(
        &mut self,
        label: &str,
        error: CaptureError,
    ) -> Result<(), CaptureError> {
        let pending_label = self.take_write_pending_label(label);
        let bytes = pending_label.as_ref().map_or(label.len(), String::capacity);
        let available = self.admit_terminal_label(label, bytes)?;
        let owned_label = match pending_label {
            Some(label) => label,
            None => copy_text_with_capacity(label, available)?,
        };
        self.terminal.push(TerminalStatus {
            label: owned_label,
            outcome: TerminalOutcome::CaptureFailed(error),
        });
        Ok(())
    }

    /// Evict old terminal owners before allocating their replacement. Reserving
    /// after the queue check also keeps the terminal vector at eight entries.
    fn admit_terminal_label(&mut self, label: &str, bytes: usize) -> Result<usize, CaptureError> {
        let policy = self.capture_policy;
        if label.len() > CAPTURE_NAME_BYTES || bytes > policy.metadata_limit.get() {
            return Err(CaptureError::TooLarge);
        }
        self.terminal.retain(|status| status.label != label);
        while !self.terminal_fits(bytes, policy.metadata_limit.get()) {
            if self.terminal.is_empty() {
                return Err(CaptureError::TooLarge);
            }
            self.terminal.remove(0);
        }
        self.terminal
            .try_reserve_exact(1)
            .map_err(|_| CaptureError::QueueFull)?;
        policy
            .metadata_limit
            .get()
            .checked_sub(self.metadata_bytes())
            .filter(|available| *available >= bytes)
            .ok_or(CaptureError::TooLarge)
    }

    fn terminal_fits(&self, bytes: usize, metadata_limit: usize) -> bool {
        self.terminal.len() < CAPTURE_QUEUE
            && self
                .metadata_bytes()
                .checked_add(bytes)
                .and_then(|total| {
                    total.checked_add(
                        self.terminal
                            .len()
                            .saturating_add(1)
                            .saturating_sub(self.terminal.capacity())
                            .saturating_mul(mem::size_of::<TerminalStatus>()),
                    )
                })
                .is_some_and(|total| total <= metadata_limit)
    }

    pub fn status(&self, label: &str) -> ShotStatus {
        if let Some(status) = self
            .terminal
            .iter()
            .rev()
            .find(|status| status.label == label)
        {
            return match &status.outcome {
                TerminalOutcome::Written => ShotStatus::Written,
                TerminalOutcome::Failed(error) => ShotStatus::Failed(error.clone()),
                TerminalOutcome::CaptureFailed(error) => ShotStatus::FailedCapture(*error),
            };
        }
        if self.write_pending_label.as_deref() == Some(label)
            || self.done.iter().any(|capture| capture.label == label)
        {
            return ShotStatus::WritePending;
        }
        if self
            .active_capture
            .as_ref()
            .is_some_and(|active| !active.recording && active.label.as_deref() == Some(label))
            || self.wanted.iter().any(|(wanted, _)| wanted == label)
        {
            return ShotStatus::ReadbackPending;
        }
        if self
            .requests
            .iter()
            .any(|requested| requested.label == label)
        {
            return ShotStatus::Requested;
        }
        ShotStatus::Missing
    }

    fn take_write_pending_label(&mut self, label: &str) -> Option<String> {
        if self.write_pending_label.as_deref() == Some(label) {
            self.write_pending_bytes = 0;
            #[cfg(feature = "render-diagnostics")]
            {
                self.write_pending_diagnostic_charged = false;
            }
            self.write_pending_label.take()
        } else {
            None
        }
    }

    #[cfg(all(feature = "render-diagnostics", feature = "live-harness"))]
    /// Clone the pending writer label only when its actual capacity fits the
    /// remaining budget.
    pub(crate) fn try_clone_pending_diagnostic_label(
        &mut self,
        label: &str,
    ) -> Result<String, CaptureError> {
        if self.write_pending_label.as_deref() != Some(label) {
            return Err(CaptureError::StaleHead);
        }
        if self.write_pending_diagnostic_charged {
            return Err(CaptureError::Busy);
        }
        self.metadata_bytes()
            .checked_add(label.len())
            .filter(|total| {
                *total <= self.capture_policy.metadata_limit.get()
                    && label.len() <= CAPTURE_NAME_BYTES
            })
            .ok_or(CaptureError::TooLarge)?;
        let mut diagnostic_label = diagnostic_label_clone(label)?;
        self.metadata_bytes()
            .checked_add(diagnostic_label.capacity())
            .filter(|total| *total <= self.capture_policy.metadata_limit.get())
            .ok_or(CaptureError::TooLarge)?;
        diagnostic_label.push_str(label);
        self.write_pending_bytes = self
            .write_pending_bytes
            .checked_add(diagnostic_label.capacity())
            .ok_or(CaptureError::TooLarge)?;
        self.write_pending_diagnostic_charged = true;
        Ok(diagnostic_label)
    }

    pub(super) fn record_capture_failure_owned(
        &mut self,
        label: &mut String,
        error: CaptureError,
    ) -> Result<(), CaptureError> {
        self.admit_terminal_label(label, label.capacity())?;
        self.terminal.push(TerminalStatus {
            label: mem::take(label),
            outcome: TerminalOutcome::CaptureFailed(error),
        });
        Ok(())
    }

    #[cfg(feature = "live-harness")]
    pub(crate) fn take_done_for_write(&mut self) -> Option<ShotCapture> {
        if self.write_pending_label.is_some() || self.done.is_empty() {
            return None;
        }
        let capture = self.done.remove(0);
        let pending_label = match reserve_pending_label(&capture.label) {
            Ok(pending_label) => pending_label,
            Err(error) => {
                self.record_discarded_capture(capture, error);
                return None;
            }
        };
        let writer_charge = capture
            .metadata_bytes()
            .saturating_add(capture.label.capacity())
            .saturating_add(pending_label.capacity());
        if self.metadata_bytes().saturating_add(writer_charge)
            > self.capture_policy.metadata_limit.get()
        {
            drop(pending_label);
            self.record_discarded_capture(capture, CaptureError::TooLarge);
            return None;
        }
        self.write_pending_bytes = writer_charge;
        self.write_pending_label = Some(pending_label);
        #[cfg(feature = "render-diagnostics")]
        {
            self.write_pending_diagnostic_charged = false;
        }
        Some(capture)
    }

    #[cfg(feature = "live-harness")]
    fn record_discarded_capture(&mut self, capture: ShotCapture, error: CaptureError) {
        let mut label = discard_capture_for_failure(capture);
        let _ = self.record_capture_failure_owned(&mut label, error);
    }

    /// Bound all three path owners before the pure builder copies any path.
    /// The directory remains charged between writes; the two output paths
    /// stay in the pending-writer charge until durable completion.
    #[cfg(feature = "live-harness")]
    pub(crate) fn with_pending_output_paths<T>(
        &mut self,
        label: &str,
        build: impl FnOnce(usize) -> Result<(T, usize, usize), CaptureError>,
    ) -> Result<T, CaptureError> {
        let policy = self.capture_policy;
        if self.write_pending_label.as_deref() != Some(label) {
            return Err(CaptureError::StaleHead);
        }
        let used_without_directory = self
            .metadata_bytes()
            .checked_sub(self.output_directory_bytes)
            .ok_or(CaptureError::TooLarge)?;
        let available = policy
            .metadata_limit
            .get()
            .checked_sub(used_without_directory)
            .ok_or(CaptureError::TooLarge)?;
        let path_limit = available / 3;
        if path_limit == 0 {
            return Err(CaptureError::TooLarge);
        }
        let (paths, directory_bytes, output_bytes) = build(path_limit)?;
        if directory_bytes > path_limit || output_bytes > path_limit * 2 {
            return Err(CaptureError::TooLarge);
        }
        self.write_pending_bytes = self
            .write_pending_bytes
            .checked_add(output_bytes)
            .ok_or(CaptureError::TooLarge)?;
        self.output_directory_bytes = directory_bytes;
        Ok(paths)
    }

    pub(super) fn metadata_bytes(&self) -> usize {
        total_metadata_bytes(MetadataByteCounts {
            queued: self.queued_capture_bytes(),
            accepted: self.accepted_capture_bytes(),
            terminal: self.terminal_status_bytes(),
            write_pending: self.write_pending_bytes,
            output_directory: self.output_directory_bytes,
        })
    }

    fn queued_capture_bytes(&self) -> usize {
        self.requests
            .iter()
            .map(|request| request.metadata_bytes())
            .sum::<usize>()
            + self
                .wanted
                .iter()
                .map(|(label, snapshot)| label.capacity().saturating_add(snapshot.capacity()))
                .sum::<usize>()
            + self
                .done
                .iter()
                .map(|capture| {
                    capture
                        .label
                        .capacity()
                        .saturating_add(capture.metadata_bytes())
                })
                .sum::<usize>()
            + self
                .record_done
                .iter()
                .map(|capture| {
                    capture
                        .label
                        .capacity()
                        .saturating_add(capture.metadata_bytes())
                })
                .sum::<usize>()
    }

    fn accepted_capture_bytes(&self) -> usize {
        self.actor_capture.as_ref().map_or(0, |accepted| {
            accepted
                .actor
                .capacity()
                .saturating_add(accepted.fence.metadata_bytes())
        }) + self
            .active_capture
            .as_ref()
            .map_or(0, |active| active.metadata_bytes())
    }

    fn terminal_status_bytes(&self) -> usize {
        self.terminal
            .iter()
            .map(|status| {
                status
                    .label
                    .capacity()
                    .saturating_add(match &status.outcome {
                        TerminalOutcome::Failed(error) => error.capacity(),
                        TerminalOutcome::Written | TerminalOutcome::CaptureFailed(_) => 0,
                    })
            })
            .sum::<usize>()
            + self
                .terminal
                .capacity()
                .saturating_mul(mem::size_of::<TerminalStatus>())
    }
}

struct MetadataByteCounts {
    queued: usize,
    accepted: usize,
    terminal: usize,
    write_pending: usize,
    output_directory: usize,
}

fn total_metadata_bytes(counts: MetadataByteCounts) -> usize {
    counts
        .queued
        .saturating_add(counts.accepted)
        .saturating_add(counts.terminal)
        .saturating_add(counts.write_pending)
        .saturating_add(counts.output_directory)
}

#[cfg(all(feature = "render-diagnostics", feature = "live-harness"))]
fn diagnostic_label_clone(label: &str) -> Result<String, CaptureError> {
    let mut diagnostic_label = String::new();
    diagnostic_label
        .try_reserve_exact(label.len())
        .map_err(|_| CaptureError::QueueFull)?;
    Ok(diagnostic_label)
}

#[cfg(feature = "live-harness")]
fn reserve_pending_label(label: &str) -> Result<String, CaptureError> {
    let mut pending_label = String::new();
    pending_label
        .try_reserve_exact(label.len())
        .map_err(|_| CaptureError::QueueFull)?;
    pending_label.push_str(label);
    Ok(pending_label)
}
