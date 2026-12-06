//! Native copy holds: the Apply token, deadline and cancellation a
//! fleet settings copy carries from its accepted preparation through the
//! durable profile commit, and the release of a hold the writer abandoned.

use super::*;
use crate::operations::Outcome;
use crate::scripts::SettingsResult;

impl<Io> OperatorSession<Io> {
    /// Attach the Apply token to the existing preparation, not a second
    /// completion tracker. JS copies stage their bag synchronously.
    pub(crate) fn hold_native_copy_start(
        &mut self,
        op: OperationId,
        target: crate::selection::ProfileIdentity,
        member_name: String,
        token: Arc<String>,
        cancellation: NativeCopyCancellation,
    ) {
        if let Some(pending) = self.preparations.get_mut(&op) {
            pending.copy_start_hold = Some(NativeCopyHold::new(
                target,
                member_name,
                token,
                cancellation,
            ));
        }
    }

    /// A disk write already submitted cannot be recalled. On a bounded-wait
    /// failure, release Starts onto the durable bag and never push this copy
    /// into the newly admitted run, even if the writer eventually completes.
    pub(in crate::session) fn release_abandoned_copy_writes(&mut self) {
        let now = Instant::now();
        for (op, pending) in &mut self.writes {
            let Some(hold) = pending.copy_start_hold.as_ref() else {
                continue;
            };
            let unavailable = !hold.target_available(
                self.play.is_some(),
                self.vault.as_ref(),
                self.fleet.members(),
            );
            let cancelled = hold.cancellation.is_cancelled();
            if now < hold.deadline && !unavailable && !cancelled {
                continue;
            }
            let error = if cancelled {
                "settings copy cancelled; the write may still complete"
            } else if unavailable {
                "settings copy cancelled: bot or vault unavailable"
            } else {
                "settings copy timed out waiting for persistence; the write may still complete"
            }
            .to_string();
            pending.copy_start_hold = None;
            pending.copy_abandoned = true;
            self.operations
                .set(*op, &pending.member, Outcome::failed(error.clone()));
            self.write_failures.push(WriteFailure::new(
                *op,
                pending.member.clone(),
                pending.label,
                error.clone(),
            ));
            self.settings_writes.push(SettingsWrite {
                op: *op,
                profile: pending.member.clone(),
                result: SettingsResult::failed(error),
            });
        }
    }
}
