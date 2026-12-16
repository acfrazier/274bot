use std::time::{SystemTime, UNIX_EPOCH};

use api::hostlog::Level;
use api::identity::DurableTimestamp;
use api::local_state::{AuditCommit, AuditOrigin, CommitAction, LocalStateDomain, StoreVersion};

use super::super::frontend;
use super::super::sql::{Db, SqlFailure, WaitCause};
use super::super::{Retry, Shared};
use super::roster::{ServerEditJob, ServerRoster, ServerRosterError, ServerRosterMutationError};

impl Shared {
    pub(in crate::local_state) fn hydrate_servers(&self, db: &mut Db) -> Option<WaitCause> {
        #[cfg(any(test, feature = "test-support"))]
        {
            let stall = self.state.lock().read_stall.clone();
            if let Some(stall) = stall {
                stall();
            }
        }
        let clock = self.state.lock().clock;
        let mut notices = Vec::new();
        let result = match db.read_servers(clock, &mut notices) {
            Ok(result) => result,
            Err(SqlFailure::Wait(cause)) => return Some(cause),
            Err(SqlFailure::Refused { detail, .. }) => Err(ServerRosterError::Refused(format!(
                "Server profiles refused at {}: {detail}",
                self.root.database_file().display()
            ))),
        };
        let truncate_due = db.wal_truncate_due();
        for (level, notice) in notices {
            self.notice(level, format_args!("{notice}"));
        }
        if let Err(error) = &result {
            self.notice(Level::Warn, format_args!("{error}"));
        }
        let mut state = self.state.lock();
        state.truncate.due |= truncate_due;
        state.servers.queued = false;
        state.servers.retry = Retry::default();
        match result {
            Ok(snapshot) => {
                state.clock = state.clock.max(Some(snapshot.version));
                state.servers.snapshot = Some(snapshot);
            }
            Err(error) => state.servers.refusal = Some(error),
        }
        None
    }

    pub(in crate::local_state) fn mutate_servers(
        &self,
        db: &mut Db,
        job: &ServerEditJob,
    ) -> Option<WaitCause> {
        #[cfg(any(test, feature = "test-support"))]
        {
            let stall = self.state.lock().write_stall.clone();
            if let Some(stall) = stall {
                stall();
            }
        }
        let clock = self.state.lock().clock;
        let outcome = match db.mutate_servers(job.expected, &job.edit, clock) {
            Ok(outcome) => outcome,
            Err(SqlFailure::Wait(cause)) => return Some(cause),
            Err(SqlFailure::Refused { detail, .. }) => {
                let _ = job
                    .reply
                    .try_send(Err(ServerRosterMutationError::Unavailable(
                        detail.to_string(),
                    )));
                return None;
            }
        };
        let truncate_due = db.wal_truncate_due();
        match outcome {
            Ok((previous, roster)) => {
                self.record_servers_commit(job, previous, roster, truncate_due);
            }
            Err((error, latest)) => {
                let mut state = self.state.lock();
                state.truncate.due |= truncate_due;
                if let Some(latest) = latest {
                    state.clock = state.clock.max(Some(latest.version()));
                    state.servers.snapshot = Some(latest);
                }
                drop(state);
                let _ = job.reply.try_send(Err(error));
            }
        }
        None
    }

    fn record_servers_commit(
        &self,
        job: &ServerEditJob,
        previous: StoreVersion,
        roster: ServerRoster,
        truncate_due: bool,
    ) {
        let version = roster.version();
        {
            let mut state = self.state.lock();
            state.truncate.due |= truncate_due;
            state.clock = state.clock.max(Some(version));
            state.servers.refusal = None;
            state.servers.snapshot = Some(roster.clone());
        }
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let audit = AuditCommit::after_commit(
            frontend::operator_identity(LocalStateDomain::Servers),
            CommitAction::ServersWrite,
            previous,
            version,
            AuditOrigin::Submitted {
                request: job.request,
            },
            DurableTimestamp::from_unix_seconds(now_unix),
        );
        self.audit(audit);
        self.notice(
            Level::Info,
            format_args!(
                "local state: servers edit action={} target={} profiles={} old={} new={} request={}",
                job.edit.action_label(),
                job.edit.target_label(),
                roster.servers().servers.len(),
                previous.get(),
                version.get(),
                job.request.get()
            ),
        );
        let _ = job.reply.try_send(Ok(roster));
    }
}
