//! The pair seat: one account's view of the coordinator, implementing the
//! script-side `QuestPairPort` that drives registration, admission, polling
//! and trade reporting.
use api::quest_progress::EvidenceStamp;
use api::selected::{Knowledge, RunKey};
use script::quester::pair::*;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::Poll;
use std::time::Instant;

use super::{Binding, Entry, ItemReceipt, Lease, QuestPairCoordinator, Seat, State, World};

/// Whether the prior binding still matches the current frame's binding.
fn binding_matches_current(prior: &Binding, current: Option<PairBinding<'_>>) -> bool {
    current.is_some_and(|cur| prior.matches(cur))
}

/// Resolve the seat's binding for a frame: keep the prior binding when it
/// still matches, otherwise build a fresh one from the current binding.
fn resolve_binding(prior: Option<Binding>, current: PairBinding<'_>) -> Binding {
    prior
        .filter(|prior| prior.matches(current))
        .unwrap_or_else(|| Binding::from(current))
}

/// Whether the prior registration differs from the new frame in run, settings,
/// world, or binding, which clears the seat's retained admission wait and lease.
fn registration_changed(
    old: &Entry,
    registration: &PairRegistration,
    world: &World,
    binding: Option<PairBinding<'_>>,
) -> bool {
    old.registration.run != registration.run
        || old.registration.settings != registration.settings
        || old.world != *world
        || old
            .binding
            .as_ref()
            .is_some_and(|prior| !binding_matches_current(prior, binding))
}

/// The role command for a side whose lease is fully joined and whose receipt is
/// not yet recorded, when the lease carries phase actions; `None` otherwise.
fn act_command(
    lease: &Lease,
    token: &PairToken,
    caller: RunKey,
    side: usize,
) -> Option<RoleCommand> {
    if !lease.joined.iter().all(Option::is_some) || lease.receipts[side].is_none() {
        return None;
    }
    let role = lease.joined[side]
        .as_ref()
        .expect("side has joined the lease")
        .role;
    let actions = lease.plan.actions.as_ref()?;
    Some(RoleCommand {
        token: *token,
        recipient: caller,
        phase: lease.plan.phase.clone(),
        command_id: lease.command[side],
        plan: Arc::clone(&actions[role]),
    })
}

/// The lease, cancellation, gang, and ready epoch retained from a seat's prior
/// entry, or a cleared membership with the fresh evidence as the ready epoch.
struct RetainedMembership {
    lease: Option<u64>,
    cancel: Option<PairError>,
    gang: Option<(Knowledge<Option<Gang>>, EvidenceStamp)>,
    ready: EvidenceStamp,
}

/// The lease, cancellation, gang, and ready epoch retained from the seat's prior
/// entry when its run still matches the registration; cleared membership with the
/// fresh evidence as the ready epoch otherwise. A reserved role's owned membership
/// survives a transient hold: re-reading it would compete with the retained phase
/// action.
fn retained_membership(
    prior: Option<Entry>,
    world: &World,
    registration: &PairRegistration,
) -> RetainedMembership {
    let Some(old) = prior.filter(|old| old.registration.run == registration.run) else {
        return RetainedMembership {
            lease: None,
            cancel: None,
            gang: None,
            ready: registration.evidence,
        };
    };
    let same_ready_epoch = old.world == *world
        && ((old.registration.ready && registration.ready) || old.lease.is_some());
    if same_ready_epoch {
        RetainedMembership {
            lease: old.lease,
            cancel: old.cancelled,
            gang: old.gang,
            ready: old.ready_after,
        }
    } else {
        RetainedMembership {
            lease: old.lease,
            cancel: old.cancelled,
            gang: None,
            ready: registration.evidence,
        }
    }
}

/// The inventory receipt for this frame, captured only when the seat is ready,
/// bound, and the observed stamp matches the registration evidence.
fn capture_inventory(
    observed: Option<api::snapshot::Observed<&[api::snapshot::ItemView]>>,
    ready_bound: bool,
    evidence: EvidenceStamp,
) -> Option<ItemReceipt> {
    observed
        .filter(|observed| ready_bound && observed.stamp == evidence)
        .and_then(ItemReceipt::capture)
}

/// The account fences on a partner item query: the caller's profile and evidence,
/// the reciprocal settings partner, and the partner's profile and registration.
/// Returns the partner account once both sides are registered.
fn check_item_pair_accounts(
    state: &State,
    account: &AccountKey,
    caller: EvidenceStamp,
) -> Result<AccountKey, PairError> {
    if !state.profiles.contains(account) {
        return Err(PairError::UnknownAccount);
    }
    let own = state
        .entries
        .get(account)
        .expect("account is registered in the pair coordinator");
    if own.registration.evidence != caller {
        return Err(PairError::Stale);
    }
    let settings = own
        .registration
        .settings
        .as_ref()
        .ok_or(PairError::PartnerNotInPlay)?;
    let partner = settings.partner.clone().ok_or(PairError::MissingPartner)?;
    if !state.profiles.contains(&partner) {
        return Err(PairError::UnknownAccount);
    }
    state
        .entries
        .get(&partner)
        .ok_or(PairError::PartnerNotInPlay)?;
    Ok(partner)
}

/// The pair fences on a partner item query once both accounts are registered:
/// distinct runs, no cancellation, and both sides ready.
fn check_item_pair_pair(
    state: &State,
    account: &AccountKey,
    partner: &AccountKey,
) -> Result<(), PairError> {
    let own = state
        .entries
        .get(account)
        .expect("account is registered in the pair coordinator");
    let peer = state
        .entries
        .get(partner)
        .expect("partner is registered in the pair coordinator");
    if own.registration.run == peer.registration.run
        || own.identity.is_some_and(|id| peer.identity == Some(id))
    {
        return Err(PairError::SelfPartner);
    }
    if let Some(error) = own.cancelled.as_ref().or(peer.cancelled.as_ref()) {
        return Err(error.clone());
    }
    if !own.registration.ready || !peer.registration.ready {
        return Err(PairError::NotReady);
    }
    Ok(())
}

/// The settings, binding, and gang fences on a partner item query: the peer's
/// reciprocal settings, matching worlds, both bindings matching the request, and
/// the gangs agreeing with the request.
fn check_item_pair_settings(
    state: &State,
    account: &AccountKey,
    partner: &AccountKey,
    request: &PairItemRequest,
) -> Result<(), PairError> {
    let own = state
        .entries
        .get(account)
        .expect("account is registered in the pair coordinator");
    let peer = state
        .entries
        .get(partner)
        .expect("partner is registered in the pair coordinator");
    let peer_settings = peer
        .registration
        .settings
        .as_ref()
        .ok_or(PairError::PartnerNotInPlay)?;
    if peer_settings.partner.as_ref() != Some(account) {
        return Err(PairError::MissingPartner);
    }
    if own.world != peer.world {
        return Err(PairError::DifferentWorld);
    }
    if !own
        .binding
        .as_ref()
        .is_some_and(|binding| binding.matches_request(request, &request.own.id))
        || !peer
            .binding
            .as_ref()
            .is_some_and(|binding| binding.matches_request(request, &request.peer.id))
    {
        return Err(PairError::Stale);
    }
    if request.own.gang == request.peer.gang
        || own.effective_gang()? != request.own.gang
        || peer.effective_gang()? != request.peer.gang
    {
        return Err(PairError::WrongGang);
    }
    Ok(())
}

/// The evidence fences on a trade screen update: the actor's registration
/// evidence, the side's joined evidence, and (when confirming) the recorded
/// offer and the target screen's prior evidence.
fn check_trade_evidence(
    entries: &HashMap<AccountKey, Entry>,
    lease: &Lease,
    actor: RunKey,
    side: usize,
    confirm: bool,
    evidence: EvidenceStamp,
) -> Result<(), PairError> {
    let entry = entries
        .values()
        .find(|entry| entry.registration.run == actor)
        .ok_or(PairError::Stale)?;
    if evidence.run != actor || !entry.registration.evidence.meets(evidence) {
        return Err(PairError::Stale);
    }
    if lease.joined.iter().any(Option::is_none)
        || (confirm && lease.offer.iter().any(Option::is_none))
    {
        return Err(PairError::NotReady);
    }
    let before = lease.joined[side]
        .as_ref()
        .expect("side has joined the lease")
        .evidence;
    if !evidence.meets(before) || evidence == before {
        return Err(PairError::Stale);
    }
    if confirm {
        let offered = lease.offer[side].expect("side has an offer recorded");
        if !evidence.meets(offered) || evidence == offered {
            return Err(PairError::Stale);
        }
    }
    let screen = if confirm {
        &lease.confirm
    } else {
        &lease.offer
    };
    if screen[side].is_some_and(|before| !evidence.meets(before)) {
        return Err(PairError::Stale);
    }
    Ok(())
}

/// Records the completion receipt for a finished lease, clears both seats'
/// lease links, and forgets the lease once both sides have been seen done.
fn finish_completed_lease(state: &mut State, token: &PairToken, side: usize) -> PairReceipt {
    let (receipt, forget) = {
        let lease = state
            .leases
            .get_mut(&token.id)
            .expect("lease exists while its token is live");
        let receipt = PairReceipt {
            token: *token,
            phase: lease.plan.phase.clone(),
            evidence: [
                lease.receipts[0].expect("both receipts are recorded before the pair is complete"),
                lease.receipts[1].expect("both receipts are recorded before the pair is complete"),
            ],
        };
        lease.done_seen[side] = true;
        (receipt, lease.done_seen.iter().all(|seen| *seen))
    };
    for entry in state.entries.values_mut() {
        if entry.lease == Some(token.id) {
            entry.lease = None;
        }
    }
    if forget {
        state.leases.remove(&token.id);
    }
    receipt
}

impl Seat {
    fn actor(&self, state: &State, actor: RunKey) -> Result<(), PairError> {
        if state
            .entries
            .get(&self.account)
            .is_some_and(|entry| entry.registration.run == actor)
        {
            Ok(())
        } else {
            Err(PairError::Stale)
        }
    }
}
impl QuestPairPort for Seat {
    fn shared(&self) -> Arc<dyn QuestPairPort> {
        self.shared.upgrade().expect("live pair seat")
    }
    fn observe(&self, registration: PairRegistration, frame: PairFrame<'_>) {
        if registration.settings.is_none()
            && frame.binding.is_none()
            && !self.registered.load(Ordering::Acquire)
        {
            return;
        }
        let world = self.world.lock().expect("world mutex poisoned").clone();
        let mut state = self.coordinator.state.lock().expect("state mutex poisoned");
        if registration.evidence.run != registration.run {
            return;
        }
        if !state.profiles.contains(&self.account) {
            return;
        }
        let mut admission_wait = false;
        if let Some(old) = state.entries.get(&self.account) {
            if old.registration.run == registration.run
                && !registration.evidence.meets(old.registration.evidence)
            {
                return;
            }
            let changed = registration_changed(old, &registration, &world, frame.binding);
            admission_wait = old.admission_wait && !changed;
            if changed {
                if let Some(id) = old.lease {
                    QuestPairCoordinator::cancel_locked(&mut state, id);
                }
            }
        }
        let mut old = state.entries.remove(&self.account);
        if registration.settings.is_none() && frame.binding.is_none() {
            self.registered.store(false, Ordering::Release);
            return;
        }
        let prior_binding = old.as_mut().and_then(|old| old.binding.take());
        let binding = frame
            .binding
            .map(|current| resolve_binding(prior_binding, current));
        let inventory = capture_inventory(
            frame.inventory,
            registration.ready && binding.is_some(),
            registration.evidence,
        );
        let retained = retained_membership(old, &world, &registration);
        state.entries.insert(
            self.account.clone(),
            Entry {
                world,
                registration,
                lease: retained.lease,
                cancelled: retained.cancel,
                admission_wait,
                gang: retained.gang,
                ready_after: retained.ready,
                identity: self.identity,
                binding,
                inventory,
            },
        );
        self.registered.store(true, Ordering::Release);
        if let Some(id) = retained.lease {
            QuestPairCoordinator::update_hold(&mut state, id, Instant::now());
        }
    }
    fn invalidate(&self, run: RunKey) {
        if !self.registered.load(Ordering::Acquire) {
            return;
        }
        let mut state = self.coordinator.state.lock().expect("state mutex poisoned");
        let Some(entry) = state
            .entries
            .get(&self.account)
            .filter(|entry| entry.registration.run == run)
        else {
            return;
        };
        if let Some(id) = entry.lease {
            QuestPairCoordinator::cancel_locked(&mut state, id);
        }
        if let Some(entry) = state.entries.get_mut(&self.account) {
            entry.registration.ready = false;
            entry.gang = None;
            entry.admission_wait = false;
            entry.inventory = None;
        }
    }
    fn busy(&self) -> bool {
        self.coordinator
            .state
            .lock()
            .expect("state mutex poisoned")
            .entries
            .get(&self.account)
            .is_some_and(|entry| entry.lease.is_some())
    }
    fn world_changed(&self, host: &str, port: u16) {
        let mut world = self.world.lock().expect("world mutex poisoned");
        if world.host.as_ref() == host && world.port == port {
            return;
        }
        *world = World {
            host: Arc::from(host),
            port,
        };
        drop(world);
        let run = self
            .coordinator
            .state
            .lock()
            .expect("state mutex poisoned")
            .entries
            .get(&self.account)
            .map(|entry| entry.registration.run);
        if let Some(run) = run {
            self.invalidate(run);
        }
    }
    fn settings(&self, caller: RunKey) -> Result<PairSettings, PairError> {
        let state = self.coordinator.state.lock().expect("state mutex poisoned");
        let entry = state
            .entries
            .get(&self.account)
            .ok_or(PairError::NotReady)?;
        if entry.registration.run != caller {
            return Err(PairError::Stale);
        }
        if let Some(error) = &entry.cancelled {
            return Err(error.clone());
        }
        if !entry.registration.ready {
            return Err(PairError::NotReady);
        }
        entry
            .registration
            .settings
            .clone()
            .ok_or(PairError::PartnerNotInPlay)
    }
    fn observe_gang(
        &self,
        read: &api::quest_progress::JournalRead,
    ) -> Result<Knowledge<Option<Gang>>, PairError> {
        let mut state = self.coordinator.state.lock().expect("state mutex poisoned");
        self.actor(&state, read.closed.run)?;
        let entry = state
            .entries
            .get_mut(&self.account)
            .expect("account is registered in the pair coordinator");
        if read.quest.0.as_ref() != PairQuest::Arrav.path()
            || !read.acquired.meets(entry.ready_after)
            || !read.closed.meets(read.acquired)
            || read.closed == read.acquired
            || !entry.registration.evidence.meets(read.closed)
            || entry
                .gang
                .as_ref()
                .is_some_and(|(_, prior)| !read.closed.meets(*prior) || read.closed == *prior)
            || !entry.registration.ready
            || entry.cancelled.is_some()
        {
            return Err(PairError::Stale);
        }
        let evidence = script::quester::gang::resolve(read);
        let gang = evidence.gang;
        entry.gang = Some((gang.clone(), read.closed));
        Ok(gang)
    }
    fn gang(&self, caller: RunKey) -> Result<(Knowledge<Option<Gang>>, EvidenceStamp), PairError> {
        let state = self.coordinator.state.lock().expect("state mutex poisoned");
        self.actor(&state, caller)?;
        let entry = state
            .entries
            .get(&self.account)
            .expect("account is registered in the pair coordinator");
        if let Some(error) = &entry.cancelled {
            return Err(error.clone());
        }
        if !entry.registration.ready {
            return Err(PairError::NotReady);
        }
        entry.gang.clone().ok_or(PairError::UnknownGang)
    }
    fn partner_item_count(
        &self,
        caller: EvidenceStamp,
        request: &PairItemRequest,
    ) -> Result<i32, PairError> {
        let state = self.coordinator.state.lock().expect("state mutex poisoned");
        self.actor(&state, caller.run)?;
        if !PairQuest::from_path(request.path.0.as_ref())
            .is_some_and(|quest| !quest.recovery_items().is_empty())
        {
            return Err(PairError::Stale);
        }
        let partner = check_item_pair_accounts(&state, &self.account, caller)?;
        check_item_pair_pair(&state, &self.account, &partner)?;
        check_item_pair_settings(&state, &self.account, &partner, request)?;
        let peer = state
            .entries
            .get(&partner)
            .expect("partner is registered in the pair coordinator");
        let inventory = peer.inventory.as_ref().ok_or(PairError::NotReady)?;
        if inventory.evidence != peer.registration.evidence
            || !inventory.evidence.meets(peer.ready_after)
        {
            return Err(PairError::Stale);
        }
        Ok(inventory.count(request.obj))
    }
    fn waiting(&self, caller: RunKey) -> bool {
        if !self.registered.load(Ordering::Acquire) {
            return false;
        }
        let state = self.coordinator.state.lock().expect("state mutex poisoned");
        if self.actor(&state, caller).is_err() {
            return false;
        }
        let entry = state
            .entries
            .get(&self.account)
            .expect("account is registered in the pair coordinator");
        let Some(lease) = entry.lease.and_then(|id| state.leases.get(&id)) else {
            return entry.admission_wait;
        };
        let Ok(side) = lease.side(caller) else {
            return false;
        };
        !lease.complete()
            && (lease.paused_since.is_some()
                || (lease.joined[side].is_some()
                    && (lease.joined.iter().any(Option::is_none)
                        || lease.receipts[side].is_some())))
    }
    fn held(&self, caller: RunKey) -> bool {
        if !self.registered.load(Ordering::Acquire) {
            return false;
        }
        let state = self.coordinator.state.lock().expect("state mutex poisoned");
        state
            .entries
            .get(&self.account)
            .filter(|entry| entry.registration.run == caller)
            .and_then(|entry| entry.lease)
            .and_then(|id| state.leases.get(&id))
            .is_some_and(|lease| lease.paused_since.is_some())
    }
    fn token(
        &self,
        caller: RunKey,
        phase: &api::selected::FactKey,
    ) -> Result<PairToken, PairError> {
        let state = self.coordinator.state.lock().expect("state mutex poisoned");
        self.actor(&state, caller)?;
        let lease = state
            .entries
            .get(&self.account)
            .and_then(|entry| entry.lease)
            .and_then(|id| state.leases.get(&id))
            .ok_or(PairError::Stale)?;
        if &lease.plan.phase != phase {
            return Err(PairError::Stale);
        }
        QuestPairCoordinator::validate(&state, &lease.token, caller)?;
        Ok(lease.token)
    }
    fn register_action(
        &self,
        token: &PairToken,
        actor: RunKey,
        action: script::native::ActionRevoker,
    ) -> Result<(), PairError> {
        let mut state = self.coordinator.state.lock().expect("state mutex poisoned");
        self.actor(&state, actor)?;
        QuestPairCoordinator::validate_bookkeeping(&mut state, token, actor)?;
        if action.run() != actor {
            return Err(PairError::Stale);
        }
        let lease = state
            .leases
            .get_mut(&token.id)
            .expect("lease exists while its token is live");
        if lease.complete() {
            return Err(PairError::Stale);
        }
        let side = lease.side(actor)?;
        lease.actions[side] = Some(action);
        Ok(())
    }
    fn begin(&self, request: PairRequest) -> Result<PairToken, PairError> {
        self.coordinator
            .begin_at(&self.account, request, Instant::now())
    }
    fn poll(&self, token: &PairToken, caller: RunKey) -> Poll<Result<PairStep, PairError>> {
        let mut state = self.coordinator.state.lock().expect("state mutex poisoned");
        if let Err(error) = self.actor(&state, caller) {
            return Poll::Ready(Err(error));
        }
        if let Err(error) = QuestPairCoordinator::validate_live(&mut state, token, caller) {
            return Poll::Ready(Err(error));
        }
        let (side, complete) = {
            let lease = state
                .leases
                .get_mut(&token.id)
                .expect("lease exists while its token is live");
            (
                lease.side(caller).expect("caller is a member of the lease"),
                lease.complete(),
            )
        };
        if complete {
            let receipt = finish_completed_lease(&mut state, token, side);
            return Poll::Ready(Ok(PairStep::Done(receipt)));
        }
        let lease = state
            .leases
            .get_mut(&token.id)
            .expect("lease exists while its token is live");
        if let Some(command) = act_command(lease, token, caller, side) {
            return Poll::Ready(Ok(PairStep::Act(command)));
        }
        Poll::Ready(Ok(PairStep::Waiting {
            phase: lease.plan.phase.clone(),
            deadline: lease.deadline,
        }))
    }
    fn report(&self, token: &PairToken, receipt: RoleReceipt) -> Result<(), PairError> {
        let mut state = self.coordinator.state.lock().expect("state mutex poisoned");
        self.actor(&state, receipt.actor)?;
        QuestPairCoordinator::validate_bookkeeping(&mut state, token, receipt.actor)?;
        let observed = state
            .entries
            .get(&self.account)
            .expect("account is registered in the pair coordinator")
            .registration
            .evidence;
        let lease = state
            .leases
            .get_mut(&token.id)
            .expect("lease exists while its token is live");
        let side = lease.side(receipt.actor)?;
        if lease.joined.iter().any(Option::is_none) || lease.command[side] != receipt.command_id {
            return Err(PairError::Stale);
        }
        if lease.receipts[side].is_some() {
            return Err(PairError::Stale);
        }
        match receipt.outcome {
            Ok(outcome) => {
                let before = lease.joined[side]
                    .as_ref()
                    .expect("side has joined the lease")
                    .evidence;
                if outcome.evidence.run != receipt.actor
                    || !outcome.evidence.meets(before)
                    || outcome.evidence == before
                    || !observed.meets(outcome.evidence)
                {
                    return Err(PairError::Stale);
                }
                lease.receipts[side] = Some(outcome.evidence);
                Ok(())
            }
            Err(_) => {
                QuestPairCoordinator::cancel_locked(&mut state, token.id);
                Err(PairError::Cancelled)
            }
        }
    }
    fn trade_ready(
        &self,
        token: &PairToken,
        actor: RunKey,
        confirm: bool,
        evidence: EvidenceStamp,
    ) -> Result<bool, PairError> {
        let mut state = self.coordinator.state.lock().expect("state mutex poisoned");
        self.actor(&state, actor)?;
        match QuestPairCoordinator::validate_live(&mut state, token, actor) {
            Err(PairError::NotReady) => return Ok(false),
            result => result?,
        }
        let side = state
            .leases
            .get(&token.id)
            .expect("lease exists while its token is live")
            .side(actor)?;
        check_trade_evidence(
            &state.entries,
            state
                .leases
                .get(&token.id)
                .expect("lease exists while its token is live"),
            actor,
            side,
            confirm,
            evidence,
        )?;
        let lease = state
            .leases
            .get_mut(&token.id)
            .expect("lease exists while its token is live");
        let screen = if confirm {
            &mut lease.confirm
        } else {
            &mut lease.offer
        };
        screen[side] = Some(evidence);
        Ok(screen.iter().all(Option::is_some))
    }
    fn gameplay_progress(&self, actor: RunKey, evidence: EvidenceStamp, now: Instant) {
        if !self.registered.load(Ordering::Acquire) {
            return;
        }
        let owns = self
            .actor(
                &self.coordinator.state.lock().expect("state mutex poisoned"),
                actor,
            )
            .is_ok();
        if owns {
            self.coordinator.gameplay_progress(actor, evidence, now);
        }
    }
    fn cancel(&self, token: &PairToken) {
        let mut state = self.coordinator.state.lock().expect("state mutex poisoned");
        let owns = state.entries.get(&self.account).is_some_and(|entry| {
            entry.registration.run == token.left || entry.registration.run == token.right
        });
        if owns
            && state
                .leases
                .get(&token.id)
                .is_some_and(|lease| lease.token == *token)
        {
            QuestPairCoordinator::cancel_locked(&mut state, token.id);
        }
    }
}
