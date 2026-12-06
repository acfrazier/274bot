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
        let Some((previous, edit)) = self.take_staged_roster_edit(row, request) else {
            return;
        };
        if self.commands.servers.pending.is_some() {
            self.refuse_roster(
                request,
                "A server roster edit is already saving; wait for it to settle.",
                CommandFailure::Rejected(Rejection::WriteRefused),
            );
            return;
        }
        let Some(service) = self.local_state.clone() else {
            self.refuse_roster(
                request,
                "Local state service is not open for server roster edits.",
                CommandFailure::Failed(FailureKind::WriteFailed),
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

    /// Take the staged edit `row` names, refusing the row when nothing is
    /// staged for it.
    fn take_staged_roster_edit(
        &mut self,
        row: ServerRosterRow,
        request: RequestId,
    ) -> Option<(
        crate::server_roster::StoreVersion,
        crate::server_roster::ServerRosterEdit,
    )> {
        let staged = match row {
            ServerRosterRow::Add => {
                self.commands
                    .servers
                    .staged_add
                    .take()
                    .map(|(expected, profile)| {
                        (
                            expected,
                            crate::server_roster::ServerRosterEdit::Add(profile),
                        )
                    })
            }
            ServerRosterRow::AddPreset => {
                self.commands
                    .servers
                    .staged_preset
                    .take()
                    .map(|(expected, preset)| {
                        (
                            expected,
                            crate::server_roster::ServerRosterEdit::AddPreset(preset),
                        )
                    })
            }
            ServerRosterRow::Edit => {
                self.commands
                    .servers
                    .staged_edit
                    .take()
                    .map(|(expected, target, profile)| {
                        (
                            expected,
                            crate::server_roster::ServerRosterEdit::Edit { target, profile },
                        )
                    })
            }
            ServerRosterRow::Remove => {
                self.commands
                    .servers
                    .staged_remove
                    .take()
                    .map(|(expected, target)| {
                        (
                            expected,
                            crate::server_roster::ServerRosterEdit::Remove { target },
                        )
                    })
            }
        };
        if staged.is_none() {
            self.refuse_unstaged(
                request,
                match row {
                    ServerRosterRow::Add => "no server profile staged to add",
                    ServerRosterRow::AddPreset => "no shipped preset staged to add",
                    ServerRosterRow::Edit => "no server profile edit staged",
                    ServerRosterRow::Remove => "no server profile staged to remove",
                },
            );
        }
        staged
    }

    /// Refuse a server roster row that names no staged edit.
    fn refuse_unstaged(&mut self, request: RequestId, msg: &str) {
        let _ = self.commands.book.settle(
            request,
            Subject::Application,
            Settlement::Failed(CommandFailure::Rejected(Rejection::NotStaged)),
            Some(msg),
        );
    }

    /// Show why a server roster row cannot save, bump the desk and settle
    /// the row as failed.
    fn refuse_roster(&mut self, request: RequestId, msg: &str, failure: CommandFailure) {
        self.commands.servers.error = Some(msg.into());
        self.commands.servers.bump();
        let _ = self.commands.book.settle(
            request,
            Subject::Application,
            Settlement::Failed(failure),
            Some(msg),
        );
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
