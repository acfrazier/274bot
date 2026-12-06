//! The pair coordinator's admission state machine: account bookkeeping,
//! lease validation, and the bounded phase lease lifecycle.
use api::quest_progress::EvidenceStamp;
use api::selected::{Knowledge, RunKey};
use script::quester::pair::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{Binding, Entry, Joined, Lease, QuestPairCoordinator, Seat, State, World};

const INACTIVITY: Duration = Duration::from_secs(10 * 60);
const TOTAL: Duration = Duration::from_secs(60 * 60);
const MAX_PHASES: usize = 128;
const TOTAL_LIMIT_REASON: &str =
    "pair phase exceeded 60-minute wall-clock limit; Stop and Start both accounts";

/// Whether some entry for `run` is present but not yet ready, holding the lease.
fn run_holds_lease(state: &State, run: RunKey) -> bool {
    state
        .entries
        .values()
        .any(|entry| entry.registration.run == run && !entry.registration.ready)
}

/// The cancellation error recorded for `actor`'s entry, or `Cancelled` when
/// the actor has no entry (its lease vanished without a recorded reason).
fn cancelled_error_for(state: &State, actor: RunKey) -> PairError {
    state
        .entries
        .values()
        .find(|entry| entry.registration.run == actor)
        .and_then(|entry| entry.cancelled.clone())
        .unwrap_or(PairError::Cancelled)
}

/// Whether `binding` matches any role of `plan`.
fn binding_matches_any_role(binding: &Binding, plan: &CompiledPairPlan) -> bool {
    plan.roles
        .iter()
        .any(|role| binding.matches_plan(plan, &role.id))
}

/// The lease id and side whose progress `evidence` would advance, or `None`
/// when the actor's entry, lease, gang, hold, or progress state fences the
/// update.
fn progress_side(
    state: &State,
    actor: RunKey,
    evidence: EvidenceStamp,
    now: Instant,
) -> Option<(u64, usize)> {
    let entry = state
        .entries
        .values()
        .find(|entry| entry.registration.run == actor)?;
    if !entry.registration.ready
        || evidence.run != actor
        || !entry.registration.evidence.meets(evidence)
    {
        return None;
    }
    let id = entry.lease?;
    let lease = state.leases.get(&id)?;
    let side = lease.side(actor).ok()?;
    if lease.joined[side].is_none()
        && !entry
            .binding
            .as_ref()
            .is_some_and(|binding| binding_matches_any_role(binding, &lease.plan))
    {
        return None;
    }
    if lease.complete()
        || lease.paused_since.is_some()
        || now >= lease.deadline
        || now >= lease.total_deadline
    {
        return None;
    }
    if lease.progress[side].is_some_and(|before| !evidence.meets(before) || evidence == before) {
        return None;
    }
    Some((id, side))
}

/// Whether both runs named by a lease are still present among `entries`.
fn runs_all_present(entries: &HashMap<AccountKey, Entry>, left: RunKey, right: RunKey) -> bool {
    for run in [left, right] {
        if !entries.values().any(|entry| entry.registration.run == run) {
            return false;
        }
    }
    true
}

/// Whether a completed lease is still kept for bookkeeping: every run it names
/// is still present, and not both runs have already been seen done.
fn lease_kept(entries: &HashMap<AccountKey, Entry>, lease: &Lease) -> bool {
    if !lease.complete() {
        return true;
    }
    if lease.done_seen.iter().all(|seen| *seen) {
        return false;
    }
    runs_all_present(entries, lease.token.left, lease.token.right)
}

/// The role, side, and ordered tokens admitted by `begin_at`, plus the existing
/// lease the caller is rejoining (if any).
struct BeginAdmission {
    role: usize,
    side: usize,
    left: RunKey,
    right: RunKey,
    existing: Option<u64>,
}

impl QuestPairCoordinator {
    pub(crate) fn remember(&self, account: &str) {
        let mut state = self.state.lock().expect("state mutex poisoned");
        if !state.authoritative && !state.profiles.contains(account) {
            state.profiles.insert(AccountKey(Arc::from(account)));
            Self::refresh_accounts(&mut state);
        }
    }
    fn refresh_accounts(state: &mut State) {
        let mut accounts: Vec<_> = state.profiles.iter().cloned().collect();
        accounts.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        state.accounts = accounts.into();
    }
    pub(crate) fn accounts(&self) -> Arc<[AccountKey]> {
        Arc::clone(&self.state.lock().expect("state mutex poisoned").accounts)
    }
    pub(crate) fn set_accounts<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        let mut state = self.state.lock().expect("state mutex poisoned");
        let profiles: HashSet<AccountKey> = names
            .into_iter()
            .map(|name| match state.profiles.get(name) {
                Some(key) => (*key).clone(),
                None => AccountKey(Arc::from(name)),
            })
            .collect();
        state.authoritative = true;
        if state.profiles == profiles {
            return;
        }
        let mut retired = [0u64; MAX_PHASES * 2];
        let mut count = 0;
        state.entries.retain(|account, entry| {
            if profiles.contains(account) {
                return true;
            }
            if let Some(id) = entry.lease {
                // A bounded phase has at most two account entries.
                retired[count] = id;
                count += 1;
            }
            false
        });
        for id in &retired[..count] {
            Self::cancel_locked(&mut state, *id);
        }
        state.profiles = profiles;
        Self::refresh_accounts(&mut state);
    }
    pub(crate) fn seat(
        self: &Arc<Self>,
        account: &str,
        host: &str,
        port: u16,
    ) -> Arc<dyn QuestPairPort> {
        Arc::new_cyclic(|weak| Seat {
            coordinator: Arc::clone(self),
            account: AccountKey(Arc::from(account)),
            identity: api::snapshot::player_account_id(account),
            world: Mutex::new(World {
                host: Arc::from(host),
                port,
            }),
            shared: weak.clone(),
            registered: AtomicBool::new(false),
        })
    }
    pub(super) fn cancel_locked(state: &mut State, id: u64) {
        Self::cancel_with_error(state, id, PairError::Cancelled);
    }
    fn cancel_with_error(state: &mut State, id: u64, error: PairError) {
        let complete = state.leases.get(&id).is_some_and(Lease::complete);
        if complete {
            for entry in state.entries.values_mut() {
                if entry.lease == Some(id) {
                    entry.lease = None;
                }
            }
            return;
        }
        let Some(lease) = state.leases.remove(&id) else {
            return;
        };
        for action in lease.actions.iter().flatten() {
            action.revoke();
        }
        for entry in state.entries.values_mut() {
            let Ok(side) = lease.side(entry.registration.run) else {
                continue;
            };
            entry.lease = None;
            if lease.joined[side].is_some() {
                // Reservation alone does not make the peer part of this attempt.
                entry.cancelled = Some(error.clone());
                entry.admission_wait = false;
            }
        }
    }
    pub(super) fn update_hold(state: &mut State, id: u64, now: Instant) {
        let Some(lease) = state.leases.get(&id) else {
            return;
        };
        if lease.complete() {
            return;
        }
        if now >= lease.total_deadline {
            Self::cancel_with_error(state, id, PairError::Failed(Arc::from(TOTAL_LIMIT_REASON)));
            return;
        }
        let held = [lease.token.left, lease.token.right]
            .iter()
            .any(|run| run_holds_lease(state, *run));
        if held && lease.paused_since.is_none() && now >= lease.deadline {
            Self::cancel_locked(state, id);
            return;
        }
        let lease = state
            .leases
            .get_mut(&id)
            .expect("lease exists while its token is live");
        if held {
            lease.paused_since.get_or_insert(now);
        } else if let Some(since) = lease.paused_since.take() {
            let elapsed = now.saturating_duration_since(since);
            lease.deadline = (lease.deadline + elapsed).min(lease.total_deadline);
        }
    }
    pub(super) fn validate(
        state: &State,
        token: &PairToken,
        actor: RunKey,
    ) -> Result<(), PairError> {
        let lease = state
            .leases
            .get(&token.id)
            .ok_or_else(|| cancelled_error_for(state, actor))?;
        if lease.token != *token {
            return Err(PairError::Stale);
        }
        lease.side(actor)?;
        if lease.complete() {
            return Ok(());
        }
        let mut ready = true;
        for run in [token.left, token.right] {
            let entry = state
                .entries
                .values()
                .find(|entry| entry.registration.run == run)
                .ok_or(PairError::Stale)?;
            if let Some(error) = &entry.cancelled {
                return Err(error.clone());
            }
            ready &= entry.registration.ready;
            if let Some(joined) = &lease.joined[lease.side(run)?] {
                let binding = entry.binding.as_ref().ok_or(PairError::Stale)?;
                if !binding.matches_plan(&lease.plan, &lease.plan.roles[joined.role].id) {
                    return Err(PairError::Stale);
                }
            }
        }
        if !ready {
            return Err(PairError::NotReady);
        }
        Ok(())
    }
    pub(super) fn validate_live(
        state: &mut State,
        token: &PairToken,
        actor: RunKey,
    ) -> Result<(), PairError> {
        let result = Self::validate(state, token, actor);
        if !matches!(result, Ok(()) | Err(PairError::NotReady)) {
            return result;
        }
        let lease = state
            .leases
            .get(&token.id)
            .expect("lease exists while its token is live");
        let now = Instant::now();
        if !lease.complete() {
            if now >= lease.total_deadline {
                let error = PairError::Failed(Arc::from(TOTAL_LIMIT_REASON));
                Self::cancel_with_error(state, token.id, error.clone());
                return Err(error);
            }
            if result.is_ok() && now >= lease.deadline {
                Self::cancel_locked(state, token.id);
                return Err(PairError::BarrierExpired);
            }
        }
        result
    }
    /// Recording already-owned authority/results is safe while dispatch is
    /// fenced. In particular, a hold racing a completed role cannot lose it.
    pub(super) fn validate_bookkeeping(
        state: &mut State,
        token: &PairToken,
        actor: RunKey,
    ) -> Result<(), PairError> {
        match Self::validate_live(state, token, actor) {
            Err(PairError::NotReady)
                if state
                    .leases
                    .get(&token.id)
                    .is_some_and(|lease| lease.paused_since.is_some()) =>
            {
                Ok(())
            }
            result => result,
        }
    }
    /// The freshness fences on a `begin_at` attempt: the caller's and partner's
    /// registered runs, cancellation, the partner's active binding, readiness,
    /// and the caller's evidence. A stale queue row or an unready peer parks the
    /// caller in `admission_wait`.
    fn check_pair_fresh(
        state: &mut State,
        account: &AccountKey,
        request: &PairRequest,
    ) -> Result<(), PairError> {
        let own = state
            .entries
            .get(account)
            .ok_or(PairError::PartnerNotInPlay)?;
        let peer = state
            .entries
            .get(&request.partner)
            .ok_or(PairError::PartnerNotInPlay)?;
        if own.registration.run != request.caller || request.evidence.run != request.caller {
            return Err(PairError::Stale);
        }
        if let Some(error) = own.cancelled.as_ref().or(peer.cancelled.as_ref()) {
            return Err(error.clone());
        }
        if !peer.binding.as_ref().is_some_and(|binding| {
            binding.path == request.plan.path
                && binding.protocol == request.plan.protocol
                && binding.digest == request.plan.digest
        }) {
            // An earlier queue row is not a participant in this phase.
            state
                .entries
                .get_mut(account)
                .expect("account is registered in the pair coordinator")
                .admission_wait = true;
            return Err(PairError::Busy);
        }
        if !own.registration.ready || !peer.registration.ready {
            state
                .entries
                .get_mut(account)
                .expect("account is registered in the pair coordinator")
                .admission_wait = true;
            return Err(PairError::NotReady);
        }
        if own.registration.evidence != request.evidence {
            return Err(PairError::Stale);
        }
        Ok(())
    }
    /// The reciprocal settings, declared gang, world, and phase fences on a
    /// `begin_at` attempt, evaluated against both accounts' registered settings.
    fn check_pair_settings(
        state: &State,
        account: &AccountKey,
        request: &PairRequest,
    ) -> Result<(), PairError> {
        let own = state
            .entries
            .get(account)
            .ok_or(PairError::PartnerNotInPlay)?;
        let peer = state
            .entries
            .get(&request.partner)
            .ok_or(PairError::PartnerNotInPlay)?;
        let settings = own
            .registration
            .settings
            .as_ref()
            .ok_or(PairError::PartnerNotInPlay)?;
        let peer_settings = peer
            .registration
            .settings
            .as_ref()
            .ok_or(PairError::PartnerNotInPlay)?;
        if settings.partner.as_ref() != Some(&request.partner)
            || peer_settings.partner.as_ref() != Some(account)
        {
            return Err(PairError::MissingPartner);
        }
        if request.declared_gang != settings.gang {
            return Err(PairError::WrongGang);
        }
        if own.world != peer.world {
            return Err(PairError::DifferentWorld);
        }
        if request.phase != request.plan.phase {
            return Err(PairError::Stale);
        }
        Ok(())
    }
    /// The readiness, settings, gang, world, and plan fences on a `begin_at`
    /// attempt, evaluated against the caller's and partner's registered entries.
    /// A stale queue row or an unready peer parks the caller in `admission_wait`.
    fn check_admission(
        state: &mut State,
        account: &AccountKey,
        request: &PairRequest,
    ) -> Result<(), PairError> {
        Self::check_pair_fresh(state, account, request)?;
        Self::check_pair_settings(state, account, request)?;
        let own = state
            .entries
            .get(account)
            .ok_or(PairError::PartnerNotInPlay)?;
        match (&own.gang, &request.observed_gang) {
            (Some((Knowledge::Known(owned), evidence)), Knowledge::Known(reported))
                if owned == reported && evidence.run == request.caller => {}
            _ => return Err(PairError::UnknownGang),
        }
        Ok(())
    }
    /// Resolves the caller's role, side, ordered tokens, and any existing lease
    /// to rejoin, after `check_admission` has passed.
    fn resolve_admission(
        state: &State,
        account: &AccountKey,
        request: &PairRequest,
    ) -> Result<BeginAdmission, PairError> {
        let own = state
            .entries
            .get(account)
            .ok_or(PairError::PartnerNotInPlay)?;
        let peer = state
            .entries
            .get(&request.partner)
            .ok_or(PairError::PartnerNotInPlay)?;
        let gang = own.effective_gang()?;
        let role = request
            .plan
            .roles
            .iter()
            .position(|role| role.gang == gang && role.id == request.caller_role)
            .ok_or(PairError::WrongGang)?;
        let binding = own.binding.as_ref().ok_or(PairError::NotReady)?;
        if !binding.matches_plan(&request.plan, &request.caller_role) {
            return Err(PairError::Stale);
        }
        let peer_run = peer.registration.run;
        let existing = own.lease.or(peer.lease);
        if own.lease.is_some() && peer.lease.is_some() && own.lease != peer.lease {
            return Err(PairError::Busy);
        }
        let (left, right) = if request.caller.slot < peer_run.slot {
            (request.caller, peer_run)
        } else {
            (peer_run, request.caller)
        };
        let side = usize::from(request.caller == right);
        Ok(BeginAdmission {
            role,
            side,
            left,
            right,
            existing,
        })
    }
    /// The admission half of `begin_at`: clears the caller's wait flag, fences
    /// self-partner/unknown-account errors, resolves both entries, runs the
    /// readiness/plan/gang fences, and computes the admitted role and side.
    fn admit_begin(
        state: &mut State,
        account: &AccountKey,
        request: &PairRequest,
    ) -> Result<BeginAdmission, PairError> {
        if let Some(own) = state
            .entries
            .get_mut(account)
            .filter(|own| own.registration.run == request.caller)
        {
            own.admission_wait = false;
        }
        let own_identity = api::snapshot::player_account_id(&account.0);
        if account == &request.partner
            || own_identity
                .is_some_and(|id| api::snapshot::player_account_id(&request.partner.0) == Some(id))
        {
            return Err(PairError::SelfPartner);
        }
        if !state.profiles.contains(account) || !state.profiles.contains(&request.partner) {
            return Err(PairError::UnknownAccount);
        }
        Self::check_admission(state, account, request)?;
        Self::resolve_admission(state, account, request)
    }
    /// The token, expiry, and plan fences on rejoining an existing lease,
    /// cancelling the lease when a wall-clock or barrier limit has passed.
    fn check_lease_joinable(
        state: &mut State,
        id: u64,
        admission: &BeginAdmission,
        request: &PairRequest,
        now: Instant,
    ) -> Result<(), PairError> {
        let lease = state.leases.get(&id).ok_or(PairError::Stale)?;
        if lease.token.left != admission.left || lease.token.right != admission.right {
            return Err(PairError::Busy);
        }
        if now >= lease.total_deadline {
            let error = PairError::Failed(Arc::from(TOTAL_LIMIT_REASON));
            Self::cancel_with_error(state, id, error.clone());
            return Err(error);
        }
        if now >= lease.deadline {
            Self::cancel_locked(state, id);
            return Err(PairError::BarrierExpired);
        }
        if lease.plan.path != request.plan.path
            || lease.plan.protocol != request.plan.protocol
            || lease.plan.digest != request.plan.digest
            || lease.plan.phase != request.phase
            || lease.plan.signature != request.plan.signature
        {
            return Err(PairError::NotReady);
        }
        Ok(())
    }
    /// Joins the caller's side of an existing phase lease, fencing stale,
    /// expired, role-conflicting, and mismatched-plan attempts.
    fn join_existing_lease(
        state: &mut State,
        id: u64,
        account: &AccountKey,
        request: &PairRequest,
        admission: &BeginAdmission,
        now: Instant,
    ) -> Result<PairToken, PairError> {
        Self::check_lease_joinable(state, id, admission, request, now)?;
        let lease = state.leases.get_mut(&id).ok_or(PairError::Stale)?;
        if let Some(joined) = &lease.joined[admission.side] {
            if joined.role != admission.role {
                return Err(PairError::WrongGang);
            }
            return Ok(lease.token);
        }
        if lease.joined[1 - admission.side]
            .as_ref()
            .is_some_and(|joined| joined.role == admission.role)
        {
            Self::cancel_locked(state, id);
            return Err(PairError::WrongGang);
        }
        lease.joined[admission.side] = Some(Joined {
            role: admission.role,
            evidence: request.evidence,
        });
        if lease.plan.actions.is_none() {
            lease.receipts = [
                lease.joined[0].as_ref().map(|j| j.evidence),
                lease.joined[1].as_ref().map(|j| j.evidence),
            ];
        }
        let token = lease.token;
        state
            .entries
            .get_mut(account)
            .expect("account is registered in the pair coordinator")
            .lease = Some(id);
        Ok(token)
    }
    /// Creates a fresh phase lease for the admitted caller and partner.
    fn create_new_lease(
        state: &mut State,
        account: &AccountKey,
        request: PairRequest,
        admission: &BeginAdmission,
        now: Instant,
    ) -> Result<PairToken, PairError> {
        let State {
            entries, leases, ..
        } = &mut *state;
        leases.retain(|_, lease| lease_kept(entries, lease));
        if state.leases.len() >= MAX_PHASES {
            return Err(PairError::Busy);
        }
        state.next = state.next.checked_add(1).ok_or(PairError::Busy)?;
        let id = state.next;
        let token = PairToken {
            id,
            generation: id,
            left: admission.left,
            right: admission.right,
        };
        let mut joined = [None, None];
        joined[admission.side] = Some(Joined {
            role: admission.role,
            evidence: request.evidence,
        });
        let command_base = id.checked_mul(2).ok_or(PairError::Busy)?;
        state.leases.insert(
            id,
            Lease {
                token,
                plan: request.plan,
                joined,
                receipts: [None, None],
                offer: [None, None],
                confirm: [None, None],
                command: [command_base, command_base + 1],
                done_seen: [false, false],
                actions: [None, None],
                deadline: now + INACTIVITY,
                total_deadline: now + TOTAL,
                paused_since: None,
                progress: [None, None],
            },
        );
        state
            .entries
            .get_mut(account)
            .expect("account is registered in the pair coordinator")
            .lease = Some(id);
        state
            .entries
            .get_mut(&request.partner)
            .expect("account is registered in the pair coordinator")
            .lease = Some(id);
        Ok(token)
    }
    pub(super) fn begin_at(
        &self,
        account: &AccountKey,
        request: PairRequest,
        now: Instant,
    ) -> Result<PairToken, PairError> {
        let mut state = self.state.lock().expect("state mutex poisoned");
        let admission = Self::admit_begin(&mut state, account, &request)?;
        match admission.existing {
            Some(id) => {
                Self::join_existing_lease(&mut state, id, account, &request, &admission, now)
            }
            None => Self::create_new_lease(&mut state, account, request, &admission, now),
        }
    }
    pub(crate) fn gameplay_progress(&self, actor: RunKey, evidence: EvidenceStamp, now: Instant) {
        let mut state = self.state.lock().expect("state mutex poisoned");
        let Some((id, side)) = progress_side(&state, actor, evidence, now) else {
            return;
        };
        let lease = state
            .leases
            .get_mut(&id)
            .expect("lease exists while its token is live");
        lease.progress[side] = Some(evidence);
        lease.deadline = (now + INACTIVITY).min(lease.total_deadline);
    }
}
