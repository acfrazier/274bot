//! Play-owned bounded pair leases. Never takes a slot lock or retains a world.
use api::quest_progress::EvidenceStamp;
use api::selected::{Knowledge, RunKey};
use script::quester::pair::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant};

const INACTIVITY: Duration = Duration::from_secs(10 * 60);
const TOTAL: Duration = Duration::from_secs(60 * 60);
const TOTAL_LIMIT_REASON: &str =
    "pair phase exceeded 60-minute wall-clock limit; Stop and Start both accounts";
const MAX_PHASES: usize = 128;

#[derive(Clone, PartialEq, Eq)]
struct World {
    host: Arc<str>,
    port: u16,
}
struct Entry {
    world: World,
    registration: PairRegistration,
    lease: Option<u64>,
    cancelled: Option<PairError>,
    admission_wait: bool,
    gang: Option<(Knowledge<Option<Gang>>, EvidenceStamp)>,
    ready_after: EvidenceStamp,
    identity: Option<u64>,
    binding: Option<Binding>,
    inventory: Option<ItemReceipt>,
}
impl Entry {
    fn effective_gang(&self) -> Result<Gang, PairError> {
        let settings = self
            .registration
            .settings
            .as_ref()
            .ok_or(PairError::PartnerNotInPlay)?;
        match self.gang.as_ref() {
            Some((Knowledge::Known(Some(gang)), evidence)) if evidence.meets(self.ready_after) => {
                if settings.gang.is_some_and(|declared| declared != *gang) {
                    return Err(PairError::WrongGang);
                }
                Ok(*gang)
            }
            Some((Knowledge::Known(None), evidence)) if evidence.meets(self.ready_after) => {
                settings.gang.ok_or(PairError::WrongGang)
            }
            _ => Err(PairError::UnknownGang),
        }
    }
}
struct Binding {
    path: api::selected::FactKey,
    protocol: api::selected::FactKey,
    digest: [u8; 32],
    role: api::selected::FactKey,
}
impl Binding {
    fn matches(&self, current: PairBinding<'_>) -> bool {
        &self.path == current.path
            && &self.protocol == current.protocol
            && &self.digest == current.digest
            && &self.role == current.role
    }
    fn matches_request(&self, request: &PairItemRequest, role: &api::selected::FactKey) -> bool {
        self.path == request.path
            && self.protocol == request.protocol
            && self.digest == request.digest
            && &self.role == role
    }
    fn matches_plan(&self, plan: &CompiledPairPlan, role: &api::selected::FactKey) -> bool {
        self.path == plan.path
            && self.protocol == plan.protocol
            && self.digest == plan.digest
            && &self.role == role
    }
}
impl From<PairBinding<'_>> for Binding {
    fn from(current: PairBinding<'_>) -> Self {
        Self {
            path: current.path.clone(),
            protocol: current.protocol.clone(),
            digest: *current.digest,
            role: current.role.clone(),
        }
    }
}
struct ItemReceipt {
    slots: [(i32, i32); 28],
    evidence: EvidenceStamp,
}
impl ItemReceipt {
    fn capture(observed: api::snapshot::Observed<&[api::snapshot::ItemView]>) -> Option<Self> {
        if observed.value.len() > 28 {
            return None;
        }
        let mut slots = [(-1, 0); 28];
        for item in observed.value {
            let slot = usize::try_from(item.slot).ok()?;
            if slot >= slots.len()
                || slots[slot].0 >= 0
                || item.def.id < 0
                || item.count <= 0
                || item.container != api::snapshot::ItemContainer::Inventory
            {
                return None;
            }
            slots[slot] = (item.def.id, if item.def.noted { 0 } else { item.count });
        }
        Some(Self {
            slots,
            evidence: observed.stamp,
        })
    }
    fn count(&self, obj: i32) -> i32 {
        self.slots
            .iter()
            .filter(|(id, _)| *id == obj)
            .fold(0i32, |total, (_, count)| total.saturating_add(*count))
    }
}
struct Joined {
    role: usize,
    evidence: EvidenceStamp,
}
struct Lease {
    token: PairToken,
    plan: Arc<CompiledPairPlan>,
    joined: [Option<Joined>; 2],
    receipts: [Option<EvidenceStamp>; 2],
    offer: [Option<EvidenceStamp>; 2],
    confirm: [Option<EvidenceStamp>; 2],
    command: [u64; 2],
    actions: [Option<script::native::ActionRevoker>; 2],
    done_seen: [bool; 2],
    deadline: Instant,
    total_deadline: Instant,
    paused_since: Option<Instant>,
    progress: [Option<EvidenceStamp>; 2],
}
impl Lease {
    fn side(&self, actor: RunKey) -> Result<usize, PairError> {
        if actor == self.token.left {
            Ok(0)
        } else if actor == self.token.right {
            Ok(1)
        } else {
            Err(PairError::Stale)
        }
    }
    fn complete(&self) -> bool {
        self.receipts.iter().all(Option::is_some)
    }
}
#[derive(Default)]
struct State {
    profiles: HashSet<AccountKey>,
    accounts: Arc<[AccountKey]>,
    authoritative: bool,
    entries: HashMap<AccountKey, Entry>,
    leases: HashMap<u64, Lease>,
    next: u64,
}
#[derive(Default)]
pub struct QuestPairCoordinator {
    state: Mutex<State>,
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
            .map(|name| {
                state
                    .profiles
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| AccountKey(Arc::from(name)))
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
    fn cancel_locked(state: &mut State, id: u64) {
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
    fn update_hold(state: &mut State, id: u64, now: Instant) {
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
        let held = [lease.token.left, lease.token.right].iter().any(|run| {
            state
                .entries
                .values()
                .any(|entry| entry.registration.run == *run && !entry.registration.ready)
        });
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
    fn validate(state: &State, token: &PairToken, actor: RunKey) -> Result<(), PairError> {
        let lease = state.leases.get(&token.id).ok_or_else(|| {
            state
                .entries
                .values()
                .find(|entry| entry.registration.run == actor)
                .and_then(|entry| entry.cancelled.clone())
                .unwrap_or(PairError::Cancelled)
        })?;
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
    fn validate_live(state: &mut State, token: &PairToken, actor: RunKey) -> Result<(), PairError> {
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
    fn validate_bookkeeping(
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
    fn begin_at(
        &self,
        account: &AccountKey,
        request: PairRequest,
        now: Instant,
    ) -> Result<PairToken, PairError> {
        let mut state = self.state.lock().expect("state mutex poisoned");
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
        let own = state
            .entries
            .get(account)
            .ok_or(PairError::PartnerNotInPlay)?;
        let Some(peer) = state.entries.get(&request.partner) else {
            if let Some(own) = state
                .entries
                .get_mut(account)
                .filter(|own| own.registration.run == request.caller)
            {
                own.admission_wait = true;
            }
            return Err(PairError::PartnerNotInPlay);
        };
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
        match (&own.gang, &request.observed_gang) {
            (Some((Knowledge::Known(owned), evidence)), Knowledge::Known(reported))
                if owned == reported && evidence.run == request.caller => {}
            _ => return Err(PairError::UnknownGang),
        }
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
        if let Some(id) = existing {
            let lease = state.leases.get_mut(&id).ok_or(PairError::Stale)?;
            if lease.token.left != left || lease.token.right != right {
                return Err(PairError::Busy);
            }
            if now >= lease.total_deadline {
                let error = PairError::Failed(Arc::from(TOTAL_LIMIT_REASON));
                Self::cancel_with_error(&mut state, id, error.clone());
                return Err(error);
            }
            if now >= lease.deadline {
                Self::cancel_locked(&mut state, id);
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
            if let Some(joined) = &lease.joined[side] {
                if joined.role != role {
                    return Err(PairError::WrongGang);
                }
                return Ok(lease.token);
            }
            if lease.joined[1 - side]
                .as_ref()
                .is_some_and(|joined| joined.role == role)
            {
                Self::cancel_locked(&mut state, id);
                return Err(PairError::WrongGang);
            }
            lease.joined[side] = Some(Joined {
                role,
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
        } else {
            let State {
                entries, leases, ..
            } = &mut *state;
            leases.retain(|_, lease| {
                !lease.complete()
                    || (!lease.done_seen.iter().all(|seen| *seen)
                        && [lease.token.left, lease.token.right].iter().all(|run| {
                            entries.values().any(|entry| entry.registration.run == *run)
                        }))
            });
            if state.leases.len() >= MAX_PHASES {
                return Err(PairError::Busy);
            }
            state.next = state.next.checked_add(1).ok_or(PairError::Busy)?;
            let id = state.next;
            let token = PairToken {
                id,
                generation: id,
                left,
                right,
            };
            let mut joined = [None, None];
            joined[side] = Some(Joined {
                role,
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
    }
    pub(crate) fn gameplay_progress(&self, actor: RunKey, evidence: EvidenceStamp, now: Instant) {
        let mut state = self.state.lock().expect("state mutex poisoned");
        let Some(entry) = state
            .entries
            .values()
            .find(|entry| entry.registration.run == actor)
        else {
            return;
        };
        if !entry.registration.ready
            || evidence.run != actor
            || !entry.registration.evidence.meets(evidence)
        {
            return;
        }
        let Some(id) = entry.lease else {
            return;
        };
        let Some(lease) = state.leases.get(&id) else {
            return;
        };
        let Ok(side) = lease.side(actor) else {
            return;
        };
        if lease.joined[side].is_none()
            && !entry.binding.as_ref().is_some_and(|binding| {
                lease
                    .plan
                    .roles
                    .iter()
                    .any(|role| binding.matches_plan(&lease.plan, &role.id))
            })
        {
            return;
        }
        if lease.complete()
            || lease.paused_since.is_some()
            || now >= lease.deadline
            || now >= lease.total_deadline
        {
            return;
        }
        if lease.progress[side].is_some_and(|before| !evidence.meets(before) || evidence == before)
        {
            return;
        }
        let lease = state
            .leases
            .get_mut(&id)
            .expect("lease exists while its token is live");
        lease.progress[side] = Some(evidence);
        lease.deadline = (now + INACTIVITY).min(lease.total_deadline);
    }
}
struct Seat {
    coordinator: Arc<QuestPairCoordinator>,
    account: AccountKey,
    identity: Option<u64>,
    world: Mutex<World>,
    shared: std::sync::Weak<Seat>,
    /// Tracks prior authority until an unpaired observation retires its entry.
    registered: AtomicBool,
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
            let changed = old.registration.run != registration.run
                || old.registration.settings != registration.settings
                || old.world != world
                || old.binding.as_ref().is_some_and(|prior| {
                    !frame.binding.is_some_and(|current| prior.matches(current))
                });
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
        let binding = frame.binding.map(|current| {
            prior_binding
                .filter(|prior| prior.matches(current))
                .unwrap_or_else(|| Binding::from(current))
        });
        let inventory = frame
            .inventory
            .filter(|observed| {
                registration.ready && binding.is_some() && observed.stamp == registration.evidence
            })
            .and_then(ItemReceipt::capture);
        let mut ready_after = registration.evidence;
        let (lease, cancelled, gang) = old
            .filter(|old| old.registration.run == registration.run)
            .map_or((None, None, None), |old| {
                // A reserved role's owned membership survives a transient hold.
                // Re-reading it would compete with the retained phase action.
                let same_ready_epoch = old.world == world
                    && ((old.registration.ready && registration.ready) || old.lease.is_some());
                let gang = if same_ready_epoch {
                    ready_after = old.ready_after;
                    old.gang
                } else {
                    None
                };
                (old.lease, old.cancelled, gang)
            });
        state.entries.insert(
            self.account.clone(),
            Entry {
                world,
                registration,
                lease,
                cancelled,
                admission_wait,
                gang,
                ready_after,
                identity: self.identity,
                binding,
                inventory,
            },
        );
        self.registered.store(true, Ordering::Release);
        if let Some(id) = lease {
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
        if !state.profiles.contains(&self.account) {
            return Err(PairError::UnknownAccount);
        }
        let own = state
            .entries
            .get(&self.account)
            .expect("account is registered in the pair coordinator");
        if own.registration.evidence != caller {
            return Err(PairError::Stale);
        }
        let settings = own
            .registration
            .settings
            .as_ref()
            .ok_or(PairError::PartnerNotInPlay)?;
        let partner = settings.partner.as_ref().ok_or(PairError::MissingPartner)?;
        if !state.profiles.contains(partner) {
            return Err(PairError::UnknownAccount);
        }
        let peer = state
            .entries
            .get(partner)
            .ok_or(PairError::PartnerNotInPlay)?;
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
        let peer_settings = peer
            .registration
            .settings
            .as_ref()
            .ok_or(PairError::PartnerNotInPlay)?;
        if peer_settings.partner.as_ref() != Some(&self.account) {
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
        let lease = state
            .leases
            .get_mut(&token.id)
            .expect("lease exists while its token is live");
        let side = lease.side(caller).expect("caller is a member of the lease");
        if lease.complete() {
            let receipt = PairReceipt {
                token: *token,
                phase: lease.plan.phase.clone(),
                evidence: [
                    lease.receipts[0]
                        .expect("both receipts are recorded before the pair is complete"),
                    lease.receipts[1]
                        .expect("both receipts are recorded before the pair is complete"),
                ],
            };
            lease.done_seen[side] = true;
            let forget = lease.done_seen.iter().all(|seen| *seen);
            for entry in state.entries.values_mut() {
                if entry.lease == Some(token.id) {
                    entry.lease = None;
                }
            }
            if forget {
                state.leases.remove(&token.id);
            }
            return Poll::Ready(Ok(PairStep::Done(receipt)));
        }
        if lease.joined.iter().all(Option::is_some) && lease.receipts[side].is_none() {
            let role = lease.joined[side]
                .as_ref()
                .expect("side has joined the lease")
                .role;
            if let Some(actions) = &lease.plan.actions {
                return Poll::Ready(Ok(PairStep::Act(RoleCommand {
                    token: *token,
                    recipient: caller,
                    phase: lease.plan.phase.clone(),
                    command_id: lease.command[side],
                    plan: Arc::clone(&actions[role]),
                })));
            }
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
        let entry = state
            .entries
            .values()
            .find(|entry| entry.registration.run == actor)
            .ok_or(PairError::Stale)?;
        if evidence.run != actor || !entry.registration.evidence.meets(evidence) {
            return Err(PairError::Stale);
        }
        let lease = state
            .leases
            .get_mut(&token.id)
            .expect("lease exists while its token is live");
        let side = lease.side(actor)?;
        if lease.joined.iter().any(Option::is_none) {
            return Err(PairError::NotReady);
        }
        if confirm && lease.offer.iter().any(Option::is_none) {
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
            &mut lease.confirm
        } else {
            &mut lease.offer
        };
        if screen[side].is_some_and(|before| !evidence.meets(before)) {
            return Err(PairError::Stale);
        }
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
