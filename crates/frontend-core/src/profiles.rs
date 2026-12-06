//! Durable profile writes off the caller's thread. The session stages each
//! change in its in-memory vault and hands it here; one writer thread
//! writes both stores (the credential vault and the profile rows, through
//! [`ProfileStore`]) in submission order, so it serializes every write to
//! that vault file. A job is one transaction (a rename is its upsert and
//! its remove together). Jobs queued while a write runs are committed in
//! one write; a job whose every profile a later job in that batch also
//! writes is superseded: its value never becomes the durable one on its
//! own. A rename is never batched: it holds the writer alone from its
//! ciphertext snapshot through its SQL finalization or discard, and the
//! jobs queued behind it commit after it. Each result names the later jobs
//! of its commit that wrote one of its profiles, so the session can tell
//! which of the job's settings they replace.

mod assignment;
mod commit;
mod writer;

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
use std::thread::{self, JoinHandle};

use host_play::profile_vault::ProfileStore;
use vault::{Profile, ScriptAssignment, Vault, VaultChange};

use crate::operations::OperationId;

struct Job {
    op: OperationId,
    changes: Vec<VaultChange>,
    assignment_action: &'static str,
    audit: Option<ProfileAuditKind>,
}

#[derive(Clone, Hash, PartialEq, Eq)]
pub(crate) enum ProfileAuditKind {
    SurvivalCurePoison,
    ScriptSettings(String),
}

pub(crate) enum ProfileAuditBefore {
    SurvivalCurePoison(vault::CurePoison),
    ScriptSettings(Option<serde_json::Map<String, serde_json::Value>>),
}

/// An assignment transition owned by the last job that changed the assignment
/// in a durable batch, even if later parameter-only jobs write the profile.
pub(crate) struct AssignmentChange {
    pub(crate) profile: String,
    pub(crate) old_key: Option<String>,
    pub(crate) new_key: Option<String>,
    pub(crate) availability: Option<(Option<String>, Option<String>)>,
}

impl AssignmentChange {
    fn new(
        profile: &str,
        before: Option<&ScriptAssignment>,
        after: Option<&ScriptAssignment>,
    ) -> Self {
        let availability = unavailable_transition(before, after);
        Self {
            profile: profile.to_string(),
            old_key: before.map(ScriptAssignment::key),
            new_key: after.map(ScriptAssignment::key),
            availability,
        }
    }

    fn log(&self, op: OperationId, action: &str) {
        use api::hostlog::{Level, Source};
        use std::fmt::Write as _;

        let mut message = format!(
            "script assignment {} -> {}",
            self.old_key.as_deref().unwrap_or("None"),
            self.new_key.as_deref().unwrap_or("None"),
        );
        if let Some((before, after)) = &self.availability {
            message.push_str("; availability ");
            for (index, unavailable) in [before, after].into_iter().enumerate() {
                if index != 0 {
                    message.push_str(" -> ");
                }
                if let Some(reason) = unavailable {
                    message.push_str("unavailable: ");
                    message.push_str(reason);
                } else {
                    message.push_str("available");
                }
            }
        }
        let _ = write!(message, "; action {action}; op#{}", op.0);
        if message.contains(['\n', '\r']) {
            message = message.replace(['\n', '\r'], " ");
        }
        crate::log::global().slot_line(&self.profile, Source::Host, Level::Info, &message);
    }
}

/// The availability transition the two assignments made, when they made
/// one: the before and after unavailable reasons.
fn unavailable_transition(
    before: Option<&ScriptAssignment>,
    after: Option<&ScriptAssignment>,
) -> Option<(Option<String>, Option<String>)> {
    let old_unavailable = before.and_then(|assignment| assignment.unavailable.as_deref());
    let new_unavailable = after.and_then(|assignment| assignment.unavailable.as_deref());
    (old_unavailable != new_unavailable).then(|| unavailable_pair(before, after))
}

/// The before and after unavailable reasons of the two assignments.
fn unavailable_pair(
    before: Option<&ScriptAssignment>,
    after: Option<&ScriptAssignment>,
) -> (Option<String>, Option<String>) {
    (
        before.and_then(|assignment| assignment.unavailable.clone()),
        after.and_then(|assignment| assignment.unavailable.clone()),
    )
}

/// The old username and renamed profile of a rename job (its upsert of a
/// new name and its remove of the old one).
fn rename_of(job: &Job) -> Option<(&str, &Profile)> {
    match job.changes.as_slice() {
        [VaultChange::Upsert(profile), VaultChange::Remove(old)] if profile.username != *old => {
            Some((old, profile))
        }
        _ => None,
    }
}

/// The result of one submitted job.
pub(crate) struct Written {
    pub(crate) op: OperationId,
    pub(crate) result: Result<(), String>,
    /// A later job in the same commit wrote every profile this one did.
    pub(crate) superseded: bool,
    /// The later jobs in the same commit that wrote a profile this one
    /// did, in submission order.
    pub(crate) later: Vec<OperationId>,
    /// Each touched profile's durable value after the commit, so a failed
    /// write can put the in-memory view back.
    pub(crate) durable: Vec<(String, Option<Profile>)>,
    /// The audited setting's value before the commit, shared across jobs
    /// that audit the same profile setting in this batch.
    pub(crate) audit_before: Option<Arc<ProfileAuditBefore>>,
}

pub(crate) struct ProfileWriter {
    jobs: Option<Sender<Job>>,
    done: Receiver<Written>,
    in_flight: usize,
    thread: Option<JoinHandle<()>>,
}

impl ProfileWriter {
    /// Test builds pass a gate the writer holds while it gathers and
    /// commits a batch; tests hold it to queue several jobs into one batch.
    pub(crate) fn spawn(
        store: ProfileStore,
        #[cfg(any(test, feature = "test-support"))] gate: Arc<Mutex<()>>,
    ) -> Self {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (report, done) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("profile-writer".into())
            .spawn(move || {
                writer::run_writer(
                    store,
                    inbox,
                    report,
                    #[cfg(any(test, feature = "test-support"))]
                    gate,
                )
            })
            .expect("spawn profile writer");
        Self {
            jobs: Some(jobs),
            done,
            in_flight: 0,
            thread: Some(thread),
        }
    }

    pub(crate) fn submit(
        &mut self,
        op: OperationId,
        changes: Vec<VaultChange>,
        assignment_action: &'static str,
        audit: Option<ProfileAuditKind>,
    ) {
        if let Some(jobs) = &self.jobs {
            if jobs
                .send(Job {
                    op,
                    changes,
                    assignment_action,
                    audit,
                })
                .is_ok()
            {
                self.in_flight += 1;
            }
        }
    }

    /// Results that are ready, without waiting.
    pub(crate) fn try_take(&mut self) -> Option<Written> {
        let written = self.done.try_recv().ok()?;
        self.in_flight -= 1;
        Some(written)
    }

    /// The next result, waiting for it; `None` when nothing is in flight.
    pub(crate) fn wait_take(&mut self) -> Option<Written> {
        if self.in_flight == 0 {
            return None;
        }
        let written = self.done.recv().ok()?;
        self.in_flight -= 1;
        Some(written)
    }
}

impl Drop for ProfileWriter {
    /// Queued writes still reach the disk: closing the queue lets the
    /// writer finish them before it exits.
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The first profile uid (the 274M base).
pub(crate) const FIRST_UID: i32 = 274_000_001;

/// One past the vault's highest uid, from [`FIRST_UID`]. A new profile
/// takes [`crate::OperatorSession::fresh_uid`], which is also above every
/// uid the saved Load order has held.
pub(crate) fn next_vault_uid(vault: &Vault) -> i32 {
    vault
        .profiles()
        .map(|p| p.uid.saturating_add(1))
        .max()
        .unwrap_or(FIRST_UID)
}
