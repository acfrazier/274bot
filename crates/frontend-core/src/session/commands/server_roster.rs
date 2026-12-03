//! The server roster rows of the command seam.

use super::*;

impl<Io> OperatorSession<Io> {
    pub(super) fn server_roster_row(
        &mut self,
        row: ServerRosterRow,
        request: RequestId,
        admitted: bool,
    ) {
        if !admitted {
            return;
        }
        let (previous, edit) = match row {
            ServerRosterRow::Add => match self.commands.servers.staged_add.take() {
                Some((expected, profile)) => (
                    expected,
                    crate::server_roster::ServerRosterEdit::Add(profile),
                ),
                None => {
                    let _ = self.commands.book.settle(
                        request,
                        Subject::Application,
                        Settlement::Failed(CommandFailure::Rejected(Rejection::NotStaged)),
                        Some("no server profile staged to add"),
                    );
                    return;
                }
            },
            ServerRosterRow::AddPreset => match self.commands.servers.staged_preset.take() {
                Some((expected, preset)) => (
                    expected,
                    crate::server_roster::ServerRosterEdit::AddPreset(preset),
                ),
                None => {
                    let _ = self.commands.book.settle(
                        request,
                        Subject::Application,
                        Settlement::Failed(CommandFailure::Rejected(Rejection::NotStaged)),
                        Some("no shipped preset staged to add"),
                    );
                    return;
                }
            },
            ServerRosterRow::Edit => match self.commands.servers.staged_edit.take() {
                Some((expected, target, profile)) => (
                    expected,
                    crate::server_roster::ServerRosterEdit::Edit { target, profile },
                ),
                None => {
                    let _ = self.commands.book.settle(
                        request,
                        Subject::Application,
                        Settlement::Failed(CommandFailure::Rejected(Rejection::NotStaged)),
                        Some("no server profile edit staged"),
                    );
                    return;
                }
            },
            ServerRosterRow::Remove => match self.commands.servers.staged_remove.take() {
                Some((expected, target)) => (
                    expected,
                    crate::server_roster::ServerRosterEdit::Remove { target },
                ),
                None => {
                    let _ = self.commands.book.settle(
                        request,
                        Subject::Application,
                        Settlement::Failed(CommandFailure::Rejected(Rejection::NotStaged)),
                        Some("no server profile staged to remove"),
                    );
                    return;
                }
            },
        };
        if self.commands.servers.pending.is_some() {
            let msg = "A server roster edit is already saving; wait for it to settle.";
            self.commands.servers.error = Some(msg.into());
            self.commands.servers.bump();
            let _ = self.commands.book.settle(
                request,
                Subject::Application,
                Settlement::Failed(CommandFailure::Rejected(Rejection::WriteRefused)),
                Some(msg),
            );
            return;
        }
        let Some(service) = self.local_state.clone() else {
            let msg = "Local state service is not open for server roster edits.";
            self.commands.servers.error = Some(msg.into());
            self.commands.servers.bump();
            let _ = self.commands.book.settle(
                request,
                Subject::Application,
                Settlement::Failed(CommandFailure::Failed(FailureKind::WriteFailed)),
                Some(msg),
            );
            return;
        };
        let action = edit.action_label();
        let target = edit.target_label().to_string();
        match service.submit_server_roster_edit(previous, edit) {
            Ok(mutation) => {
                self.commands.servers.error = None;
                self.commands.servers.status =
                    Some(format!("Saving server roster {action} {target:?}..."));
                self.commands.servers.pending = Some(crate::server_roster::PendingServerRoster {
                    request,
                    action,
                    target,
                    previous,
                    mutation,
                });
                self.commands.servers.bump();
            }
            Err(error) => {
                let msg = error.to_string();
                self.commands.servers.error = Some(msg.clone());
                self.commands.servers.status = None;
                self.commands.servers.bump();
                let _ = self.commands.book.settle(
                    request,
                    Subject::Application,
                    Settlement::Failed(CommandFailure::Failed(FailureKind::WriteFailed)),
                    Some(&msg),
                );
            }
        }
    }

    /// Poll the non-blocking server roster snapshot and any in-flight mutation.
    /// Never blocks the frame thread.
    pub(super) fn settle_server_roster(&mut self) {
        let settled = self
            .commands
            .servers
            .pending
            .as_ref()
            .and_then(|pending| pending.mutation.try_take());
        if let Some(outcome) = settled {
            let pending = self
                .commands
                .servers
                .pending
                .take()
                .expect("pending checked above");
            match outcome {
                Ok(roster) => {
                    let next = roster.version();
                    self.commands.servers.snapshot = Some(roster);
                    self.commands.servers.error = None;
                    self.commands.servers.status = Some(format!(
                        "Saved server roster {} {:?} (v{} -> v{}). Edits take effect on next selection.",
                        pending.action,
                        pending.target,
                        pending.previous.get(),
                        next.get()
                    ));
                    self.commands.servers.bump();
                    let _ = self.commands.book.settle(
                        pending.request,
                        Subject::Application,
                        Settlement::Completed(Completion::Done),
                        None,
                    );
                }
                Err(error) => {
                    let msg = error.to_string();
                    let failure = CommandFailure::Failed(FailureKind::WriteFailed);
                    self.commands.servers.error = Some(msg.clone());
                    self.commands.servers.status = None;
                    self.commands.servers.bump();
                    let _ = self.commands.book.settle(
                        pending.request,
                        Subject::Application,
                        Settlement::Failed(failure),
                        Some(&msg),
                    );
                }
            }
        }
        if let Some(service) = &self.local_state {
            if let Ok(roster) = service.server_roster() {
                self.commands.servers.adopt_snapshot(roster);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ServerRosterRow {
    Add,
    AddPreset,
    Edit,
    Remove,
}
