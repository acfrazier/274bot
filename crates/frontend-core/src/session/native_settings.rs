//! Native settings preparation is a persistence prerequisite, never a pump callback.
//! Same-card replacements inherit accepted copy holds through their durable commit.
use super::*;
use crate::scripts::LiveSettings;
use script::native::{PreparedConfig, SettingsBag, StartError};
use script::preparation::PreparedTask;
use std::sync::atomic::{AtomicBool, Ordering};
use vault::ProfileSettings;

/// Cancellation is shared by the sync report and its existing preparations/
/// writes. Equality follows the owning sync operation, not its mutable flag.
#[derive(Debug, Clone)]
pub(crate) struct NativeCopyCancellation {
    op: OperationId,
    cancelled: Arc<AtomicBool>,
}

impl PartialEq for NativeCopyCancellation {
    fn eq(&self, other: &Self) -> bool {
        self.op == other.op
    }
}

impl Eq for NativeCopyCancellation {}

impl NativeCopyCancellation {
    pub(crate) fn new(op: OperationId) -> Self {
        Self {
            op,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

/// Accepted native copies own the confirmation token through preparation and
/// the profile commit. A stalled copy must not strand the Start queue.
pub(super) struct NativeCopyHold {
    _token: Arc<String>,
    deadline: Instant,
    cancellation: NativeCopyCancellation,
    target: crate::selection::ProfileIdentity,
    member_name: String,
}

impl NativeCopyHold {
    const TIMEOUT: Duration = Duration::from_secs(30);

    fn new(
        target: crate::selection::ProfileIdentity,
        member_name: String,
        token: Arc<String>,
        cancellation: NativeCopyCancellation,
    ) -> Self {
        Self {
            _token: token,
            deadline: Instant::now() + Self::TIMEOUT,
            cancellation,
            target,
            member_name,
        }
    }

    fn target_available(
        &self,
        play_available: bool,
        vault: Option<&vault::Vault>,
        members: &[String],
    ) -> bool {
        if !play_available {
            return false;
        }
        let Some(profile) = vault.and_then(|vault| profile_for(self.target, vault)) else {
            return false;
        };
        members.contains(&self.member_name) || members.contains(&profile.username)
    }
}

/// The vault row `target` names, if the vault still holds it.
fn profile_for(
    target: crate::selection::ProfileIdentity,
    vault: &vault::Vault,
) -> Option<&vault::Profile> {
    vault
        .profiles()
        .find(|profile| crate::selection::ProfileIdentity::uid(profile.uid) == target)
}

/// A joined preparation's failure in the operator's words.
fn preparation_failure(
    result: Result<
        Result<host_play::PreparedScriptConfig, StartError>,
        script::preparation::PreparationError,
    >,
) -> Result<host_play::PreparedScriptConfig, String> {
    let joined = result.map_err(|error| error.to_string())?;
    joined.map_err(|error| error.to_string())
}

/// Commit a prepared bag onto its work identity, or say why it did not.
fn commit_prepared(
    config: host_play::PreparedScriptConfig,
    identity: api::identity::WorkIdentity,
) -> Result<Arc<PreparedConfig>, String> {
    config.commit(identity).map_err(|error| error.to_string())
}

#[derive(Clone)]
struct AssignmentIntent {
    previous: Option<vault::ScriptAssignment>,
    next: Option<vault::ScriptAssignment>,
}

/// At most this many settings receipts may wait for the shared worker.
/// This bounds retained drafts when an operator repeatedly saves while full.
const MAX_PENDING_NATIVE_SETTINGS: usize = 64;

/// A fleet settings copy keeps at most this many native saves and live
/// deliveries in flight, so a single edit made during a large copy still
/// finds room; the copy queues the rest ([`OperatorSession::native_copy_room`]).
const COPY_IN_FLIGHT: usize = MAX_PENDING_NATIVE_SETTINGS - MAX_PENDING_NATIVE_SETTINGS / 4;

type NativePreparation = PreparedTask<Result<host_play::PreparedScriptConfig, StartError>>;

pub(super) struct PendingPreparation {
    profile: Profile,
    /// Explicit or inherited intent from a pending same-card draft. New copies
    /// supersede older intents; rebase checks the same staged-vault baseline.
    assignment_intent: Option<AssignmentIntent>,
    renamed_from: Option<String>,
    mirror: ArmMirror,
    label: &'static str,
    worker: Option<NativePreparation>,
    waiting: Option<(script::CompiledId, u64, Arc<SettingsBag>)>,
    failure: Option<String>,
    #[cfg(test)]
    publication_gate: Option<Arc<AtomicBool>>,
    copy_start_hold: Option<NativeCopyHold>,
}

impl PendingPreparation {
    fn is_finished(&self) -> bool {
        #[cfg(test)]
        if self
            .publication_gate
            .as_ref()
            .is_some_and(|gate| !gate.load(Ordering::Acquire))
        {
            return false;
        }
        self.failure.is_some() || self.worker.as_ref().is_some_and(PreparedTask::is_finished)
    }
}

pub(super) struct PendingDelivery {
    op: OperationId,
    name: String,
    live: LiveSettings,
    worker: Option<NativePreparation>,
    admission: Option<(script::CompiledId, u64)>,
}

impl ArmMirror {
    pub(super) fn native_identity(&self) -> Option<String> {
        match &self.0 {
            ArmMirrorKind::NativeSettings { id, .. } => Some(script::compiled_identity_key(*id)),
            ArmMirrorKind::ScriptSettings { card, .. } => Some(card.clone()),
            ArmMirrorKind::Remember(Some(live)) if live.run.is_some() => {
                Some(live.identity.clone())
            }
            _ => None,
        }
    }

    pub(super) fn native_draft(&self) -> Option<(script::CompiledId, Arc<SettingsBag>)> {
        match &self.0 {
            ArmMirrorKind::NativeSettings { id, bag, .. } => Some((*id, Arc::clone(bag))),
            _ => None,
        }
    }

    fn prepared(self, config: Arc<PreparedConfig>) -> Self {
        match self.0 {
            ArmMirrorKind::NativeSettings { id, live, .. } => Self(ArmMirrorKind::ScriptSettings {
                card: script::compiled_identity_key(id),
                live: live.map(|mut live| {
                    live.prepared = Some(config);
                    live
                }),
            }),
            other => Self(other),
        }
    }
}

mod copy_hold;
mod deliveries;
mod preparations;

impl<Io> OperatorSession<Io> {
    /// How many more native saves a fleet settings copy may start now.
    pub(crate) fn native_copy_room(&self) -> usize {
        COPY_IN_FLIGHT.saturating_sub(self.preparations.len() + self.deliveries.len())
    }

    /// Test support: the free native save slots a fleet settings copy may
    /// start now.
    #[cfg(any(test, feature = "test-support"))]
    pub fn native_copy_room_for_test(&self) -> usize {
        self.native_copy_room()
    }

    /// A parameter editor can compose a newer edit over its still-preparing
    /// draft. Starts and spawns use the durable profile, not this projection.
    pub fn settings_for_edit(&self, name: &str) -> Option<&ProfileSettings> {
        self.profile_for_edit(name).map(|profile| &profile.settings)
    }

    pub(crate) fn profile_for_edit(&self, name: &str) -> Option<&Profile> {
        let mut newest: Option<(OperationId, &Profile)> = None;
        for (op, pending) in &self.preparations {
            if !self.preparation_matches_edit(name, op, pending) {
                continue;
            }
            if newest.is_none_or(|(newest_op, _)| newest_op <= *op) {
                newest = Some((*op, &pending.profile));
            }
        }
        newest
            .map(|(_, profile)| profile)
            .or_else(|| self.vault.as_ref()?.get(name))
    }

    /// Whether `pending` is a still-current draft of `name`'s card.
    fn preparation_matches_edit(
        &self,
        name: &str,
        op: &OperationId,
        pending: &PendingPreparation,
    ) -> bool {
        pending.profile.username == name
            && pending
                .mirror
                .native_identity()
                .is_some_and(|card| self.native_edit_current(name, &card, *op))
    }

    fn native_edit_current(&self, name: &str, card: &str, op: OperationId) -> bool {
        self.native_edits.get(&(name.to_owned(), card.to_owned())) == Some(&op)
            && self
                .profile_edits
                .get(name)
                .is_none_or(|removed| *removed < op)
    }
}
