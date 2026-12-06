//! Play-owned bounded pair leases. Never takes a slot lock or retains a world.
use api::quest_progress::EvidenceStamp;
use api::selected::{Knowledge, RunKey};
use script::quester::pair::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

mod coordinator;
mod seat;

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

struct Seat {
    coordinator: Arc<QuestPairCoordinator>,
    account: AccountKey,
    identity: Option<u64>,
    world: Mutex<World>,
    shared: std::sync::Weak<Seat>,
    /// Tracks prior authority until an unpaired observation retires its entry.
    registered: AtomicBool,
}
