//! The gating facts a [`crate::router::find`] search checks transport
//! edges against, built from a `GameSnapshot` at find time: inventory
//! stacks, worn items, skill levels, varps, completed quests, and the
//! bound world's `map_members` fact — plus, when the caller holds it, the
//! resolved quest progress evidence stage gates are tested with.
//!
//! Missing facts fail closed — [`WorldState::allows`] is false for any
//! requirement the state cannot prove, so an unpaid toll, an incomplete
//! quest, a missing level, an unbound members world, or a stage gate the
//! evidence leaves `Unknown` never routes.
//! There is no "assume yes". `map_members` is WORLD membership
//! (`Environment.node.members`), never the account or cache flag.

use std::alloc::Layout;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use api::selected::{QuestGate, StageWindow, Truth};
use api::snapshot::GameSnapshot;

use crate::contract::{ContractError, NavLease, PackId};
use crate::quest_gates::{test_gate_list, QuestEvidence};
use crate::transport::{observe_values, Condition, EdgeFacts, StateVarId};

mod snapshot;

use snapshot::{
    base_combat_level, establishable_proves, owned_table_storage_bound, snapshot_inventory,
    worn_equipment_ids, ObservationReadiness,
};

/// The quest journal's "completed" green as the **client stores it**: the
/// server sends `if_setcolour` as 15-bit 5-5-5 (`^green_rgb = 0xFF00` →
/// `rgb24to15` = `0x3E0`), and the client decodes it back to
/// `r<<19 | g<<11 | b<<3` — full green reads back `0xF800`, not the raw
/// `0x00FF00`. A quest-tab entry painted this value is done. The
/// not-started red (`0xF80000` as stored) and started yellow are not.
pub const QUEST_COMPLETE_COLOUR: i32 = 0xF800;

/// The facts a route may be gated against. [`WorldState::from_snapshot`]
/// fills it from a live `GameSnapshot`; anything the snapshot does not
/// carry stays empty and an edge needing it fails closed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorldState {
    /// obj id → stacked count carried (the snapshot's `inv` family).
    pub inv: HashMap<i32, i32>,
    /// The held inventory has been observed, including empty slots.
    /// An empty, unobserved map cannot prove an item's absence.
    pub inventory_ready: bool,
    /// obj ids currently worn (the snapshot's `equipment` family).
    pub worn: HashSet<i32>,
    /// Equipment has been posted by the server, including an empty set.
    pub equipment_ready: bool,
    /// BankBudget may satisfy the legacy any-of `worn_req` from positive
    /// counts in its available inventory. Never observed equipment, and
    /// never considered by the strict `worn_all_req` gate.
    pub allow_fetchable_worn: bool,
    /// skill id → effective level (the snapshot's `stats` family).
    pub stats: HashMap<i32, i32>,
    /// Base-stat combat level; absent until all seven combat rows are ready.
    /// Unknown levels activate every level-rule danger zone.
    pub combat_level: Option<i32>,
    /// varp index → value (the snapshot's `varps` family).
    pub varps: HashMap<i32, i32>,
    /// Quest names completed (green in the quest journal).
    pub quests: HashSet<String>,
    /// WORLD membership (`Environment.node.members` / `MAP_MEMBERS`).
    /// Default false: [`WorldState::from_snapshot`] cannot honestly fill
    /// this from `GameSnapshot` (account `members` is a different fact).
    /// Host-play / panel / tui / scenario or-in the bound profile fact
    /// via [`WorldState::with_map_members`].
    pub map_members: bool,

    /// Stage windows that an API-owned prerequisite step can establish.
    /// This is diagnostic authority only; strict routing still requires
    /// every quest gate to be proven `True` by `quest_evidence`.
    pub establishable: Option<Arc<[StageWindow]>>,
    /// Resolved quest progress stage gates are tested with
    /// ([`TransportEdge::quest_gates`]). `None` — every caller without a
    /// pinned progress provider — leaves each gated edge `Unknown`, so it is
    /// never taken. [`WorldState::from_snapshot`] cannot fill it: the
    /// snapshot's varps and quest list are not stage evidence.
    pub quest_evidence: Option<QuestEvidence>,
    /// Completed observations belonging to one pack.
    pub loc_state: Option<Box<LocState>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocState {
    pub pack: PackId,
    /// Sorted by variable ID. An omitted variable is unknown.
    pub observed: Box<[(StateVarId, u8)]>,
}

/// Tri-state transport admission used by atlas proofs and routing diagnosis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeAdmission {
    /// Every required fact is observed and holds.
    Allowed,
    /// An observed fact disproves the edge.
    Denied,
    /// A required observation is missing.
    Unknown(MissingRequirement),
}

/// Why an edge cannot be proved or disproved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingRequirement {
    InventoryObservation,
    EquipmentObservation,
    SkillObservation { skill: i32 },
    VarpObservation { varp: i32 },
    QuestJournalObservation,
    WorldBinding,
    LocStateObservation { var: StateVarId },
}
/// A content entrance requirement that the route state cannot prove.
/// These are not bank-fetch requirements: diagnosis never changes the
/// player's held or worn items to make the entrance acceptable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum EntranceRequirement {
    /// The first inventory observation is pending. A later route request must
    /// check its contents before the edge can be used.
    #[error("inventory is not observed at entrance {at:?}")]
    InventoryNotObserved { at: api::WorldTile },
    /// The first equipment observation is pending. A later route request must
    /// check its contents before the edge can be used.
    #[error("equipment is not observed at entrance {at:?}")]
    EquipmentNotObserved { at: api::WorldTile },
    /// A forbidden item is held.
    #[error("item {id} must not be carried through entrance {at:?}")]
    ForbiddenHeld { id: i32, at: api::WorldTile },
    /// A forbidden item is equipped.
    #[error("item {id} must not be worn through entrance {at:?}")]
    ForbiddenWorn { id: i32, at: api::WorldTile },
    /// A conjunctive equipment prerequisite is not currently worn.
    #[error("item {id} must be worn through entrance {at:?}")]
    MissingWorn { id: i32, at: api::WorldTile },
}

/// Checked map-capacity accounting for a bounded bank-state update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldStateGrowthBound {
    /// Current inventory map bytes retained with the input state.
    pub inventory_old_bytes: usize,
    /// Prospective inventory allocation bytes during a rehash, or zero if
    /// the map has enough existing capacity.
    pub inventory_new_bytes: usize,
    /// Current worn-id set bytes retained with the input state.
    pub worn_old_bytes: usize,
    /// Prospective worn-id allocation bytes during a rehash, or zero if
    /// the set has enough existing capacity.
    pub worn_new_bytes: usize,
}

// HashMap's current RawTable layout uses a 16-byte SIMD control group on the
// supported x86_64/aarch64 targets. The size bound follows its source layout:
// aligned bucket storage + one control byte per bucket + one trailing group.
const HASH_TABLE_GROUP_WIDTH: usize = 16;

fn map_bucket_count(capacity: usize, entry_bytes: usize) -> Option<usize> {
    if capacity == 0 {
        return Some(0);
    }
    if capacity < 15 {
        // RawTable's small-capacity branch raises the minimum for narrow
        // entries so the bucket bytes cover the control alignment.
        let min_capacity = match entry_bytes {
            0..=1 => 14,
            2..=3 => 7,
            _ => 3,
        };
        let adjusted = capacity.max(min_capacity);
        return Some(if adjusted < 4 {
            4
        } else if adjusted < 8 {
            8
        } else {
            16
        });
    }
    capacity
        .checked_mul(8)?
        .checked_div(7)?
        .checked_next_power_of_two()
}

pub(crate) fn map_storage_bound(
    capacity: usize,
    entry_bytes: usize,
    entry_alignment: usize,
) -> Option<usize> {
    let buckets = map_bucket_count(capacity, entry_bytes)?;
    if buckets == 0 {
        return Some(0);
    }
    let control_alignment = entry_alignment.max(HASH_TABLE_GROUP_WIDTH);
    if !control_alignment.is_power_of_two() {
        return None;
    }
    let bucket_bytes = entry_bytes.checked_mul(buckets)?;
    let control_offset =
        bucket_bytes.checked_add(control_alignment.checked_sub(1)?)? & !(control_alignment - 1);
    control_offset
        .checked_add(buckets)?
        .checked_add(HASH_TABLE_GROUP_WIDTH)
}

fn map_growth_bound(
    len: usize,
    capacity: usize,
    additions: usize,
    entry_bytes: usize,
    entry_alignment: usize,
) -> Option<usize> {
    let required = len.checked_add(additions)?;
    if required <= capacity {
        return Some(0);
    }
    map_storage_bound(required, entry_bytes, entry_alignment)
}

impl WorldState {
    /// The fail-closed empty state: no facts, so no requirement passes.
    pub fn empty() -> Self {
        WorldState::default()
    }

    /// Checked bytes retained by one shared `Arc<WorldState>` backing.
    ///
    /// Includes the Arc strong/weak counters, this value's inline storage,
    /// each owned hash-table allocation, and completed-quest string buffers.
    /// A request-owned quest provider is charged here; providers retained by
    /// another owner carry a zero local byte bound.
    pub fn try_shared_retained_bytes(&self) -> Option<usize> {
        let (arc_layout, _) = Layout::new::<[AtomicUsize; 2]>()
            .extend(Layout::new::<WorldState>())
            .ok()?;
        let bytes = arc_layout.pad_to_align().size();
        let bytes = bytes.checked_add(owned_table_storage_bound(self)?)?;
        let bytes = self
            .quests
            .iter()
            .try_fold(bytes, |total, quest| total.checked_add(quest.capacity()))?;
        let bytes = bytes.checked_add(
            self.quest_evidence
                .as_ref()
                .map_or(0, QuestEvidence::owned_provider_bytes),
        )?;
        if let Some(state) = self.loc_state.as_deref() {
            bytes
                .checked_add(std::mem::size_of::<LocState>())?
                .checked_add(std::mem::size_of_val(state.observed.as_ref()))
        } else {
            Some(bytes)
        }
    }

    /// Bound the existing and prospective capacity of the bank-mutated
    /// inventory and worn collections. Addition counts must be upper bounds
    /// on distinct new IDs. Charge old bytes with the captured input and new
    /// bytes as scratch for possible rehash overlap; this does not clone or
    /// mutate the state.
    ///
    /// The checked capacity estimate follows the current hash-table raw
    /// layout: aligned entry buckets, one control byte per bucket, and a
    /// trailing control group. The maximum supported 16-byte group also
    /// accounts for the small-table alignment padding.
    pub fn growth_bound(
        &self,
        inventory_new_distinct_ids: usize,
        worn_new_distinct_ids: usize,
    ) -> Option<WorldStateGrowthBound> {
        let inventory_entry_bytes = std::mem::size_of::<(i32, i32)>();
        let inventory_entry_alignment = std::mem::align_of::<(i32, i32)>();
        let worn_entry_bytes = std::mem::size_of::<i32>();
        let worn_entry_alignment = std::mem::align_of::<i32>();
        Some(WorldStateGrowthBound {
            inventory_old_bytes: map_storage_bound(
                self.inv.capacity(),
                inventory_entry_bytes,
                inventory_entry_alignment,
            )?,
            inventory_new_bytes: map_growth_bound(
                self.inv.len(),
                self.inv.capacity(),
                inventory_new_distinct_ids,
                inventory_entry_bytes,
                inventory_entry_alignment,
            )?,
            worn_old_bytes: map_storage_bound(
                self.worn.capacity(),
                worn_entry_bytes,
                worn_entry_alignment,
            )?,
            worn_new_bytes: map_growth_bound(
                self.worn.len(),
                self.worn.capacity(),
                worn_new_distinct_ids,
                worn_entry_bytes,
                worn_entry_alignment,
            )?,
        })
    }

    /// Build from a `GameSnapshot`'s inv, equipment, stats, varps, and
    /// quest-status views. Families the snapshot has not loaded (an empty
    /// inv, an unopened quest tab, …) stay empty — edges needing them
    /// fail closed.
    pub fn from_snapshot(s: &GameSnapshot) -> Self {
        let inv = snapshot_inventory(s);
        let worn = worn_equipment_ids(s);
        let stats: HashMap<i32, i32> = s
            .stats()
            .iter()
            .map(|st| (st.index, st.effective))
            .collect();
        let combat_level = base_combat_level(s);
        let varps: HashMap<i32, i32> = s.varps().iter().map(|v| (v.index, v.value)).collect();
        let quests: HashSet<String> = s
            .quest_statuses()
            .iter()
            .filter(|q| q.colour == QUEST_COMPLETE_COLOUR)
            .map(|q| q.name.clone())
            .collect();
        WorldState {
            inv,
            inventory_ready: s.inventory_packet_generation().is_some(),
            worn,
            equipment_ready: s.equipment_packet_generation().is_some(),
            stats,
            combat_level,
            varps,
            quests,
            allow_fetchable_worn: false,
            map_members: false,
            establishable: None,
            quest_evidence: None,
            loc_state: None,
        }
    }
    /// Attach the prerequisite-stage windows that an API-owned step can
    /// establish. Strict route admission does not consult this list.
    pub fn with_establishable(mut self, windows: Arc<[StageWindow]>) -> Self {
        self.establishable = Some(windows);
        self
    }

    /// Whether an unproven quest gate can be established by a prerequisite
    /// step. The API owns the implication rule; this method only applies it
    /// to the caller-supplied candidate list.
    pub(crate) fn gate_actionable(&self, gate: &QuestGate) -> bool {
        let truth = self
            .quest_evidence
            .as_ref()
            .map_or(Truth::Unknown, |evidence| evidence.test(gate));
        truth != Truth::True
            && self
                .establishable
                .as_deref()
                .is_some_and(|windows| establishable_proves(windows, gate))
    }

    /// Bind the WORLD `map_members` fact from the selected server profile.
    /// `from_snapshot` always leaves this false; routing callers that can
    /// reach a members-required edge must apply the profile fact here.
    pub fn with_map_members(mut self, map_members: bool) -> Self {
        self.map_members = map_members;
        self
    }

    /// Attach the caller's resolved quest progress evidence (its immutable
    /// provider snapshot and causal freshness floor). A refreshed provider
    /// replaces the previous evidence wholesale.
    pub fn with_quest_evidence(mut self, evidence: QuestEvidence) -> Self {
        self.quest_evidence = Some(evidence);
        self
    }

    /// Attach completed loc observations from one snapshot to their pack.
    pub fn with_loc_state(mut self, lease: &NavLease, snapshot: &GameSnapshot) -> Self {
        let observed = observe_values(lease.graph().state_vars(), snapshot);
        self.loc_state = (!observed.is_empty()).then(|| {
            Box::new(LocState {
                pack: lease.identity().pack(),
                observed,
            })
        });
        self
    }

    pub(crate) fn check_loc_pack(&self, pack: PackId) -> Result<(), ContractError> {
        if self
            .loc_state
            .as_ref()
            .is_some_and(|state| state.pack != pack)
        {
            return Err(ContractError::PackMismatch);
        }
        Ok(())
    }

    pub(crate) fn state_value(&self, var: StateVarId) -> Option<u8> {
        let state = self.loc_state.as_deref()?;
        let index = state
            .observed
            .binary_search_by_key(&var, |&(id, _)| id)
            .ok()?;
        Some(state.observed[index].1)
    }

    pub(crate) fn conditions_hold(&self, conditions: &[Condition]) -> bool {
        conditions.iter().all(|condition| match condition {
            Condition::State(term) => self.state_value(term.var) == Some(term.want),
        })
    }

    /// Whether the edge's requirements are all satisfied: every
    /// `skill_req` level met, every held `item_req` and per-hop
    /// `consumed_req` count carried, every `quest_req` completed, every
    /// `varp_req` value reached, **any** `worn_req` alternative equipped (or
    /// available to the BankBudget probe), every `worn_all_req` item equipped
    /// in the observed state, a `members_req` edge only when
    /// [`Self::map_members`] is true, and every quest-stage gate `True` under
    /// [`Self::quest_evidence`]. Any requirement the state cannot prove fails
    /// the edge.
    pub fn allows<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        self.snapshot_allows(e) && self.quest_gates(e) == Truth::True
    }

    /// Strict tri-state admission. Unknown observations stay unknown.
    /// `allows` is the Allowed wrapper and still fails closed.
    pub fn admission<'a>(&self, e: impl EdgeFacts<'a>) -> EdgeAdmission {
        if let Some(admission) = self.admission_observations(e) {
            return admission;
        }
        match self.quest_gates(e) {
            Truth::Unknown => {
                return EdgeAdmission::Unknown(MissingRequirement::QuestJournalObservation)
            }
            Truth::False => return EdgeAdmission::Denied,
            Truth::True => {}
        }
        if self.snapshot_allows(e) {
            EdgeAdmission::Allowed
        } else {
            EdgeAdmission::Denied
        }
    }

    /// First observation failure in the admission check order, or `None`
    /// when every observed requirement family is complete.
    fn admission_observations<'a>(&self, e: impl EdgeFacts<'a>) -> Option<EdgeAdmission> {
        if let Some(admission) = self.loc_condition_admission(e) {
            return Some(admission);
        }
        if let Some(admission) = self.carry_observation_admission(e) {
            return Some(admission);
        }
        if let Some(admission) = self.equipment_observation_admission(e) {
            return Some(admission);
        }
        if let Some(admission) = self.forbidden_held_observation_admission(e) {
            return Some(admission);
        }
        if let Some(admission) = self.skill_observation_admission(e) {
            return Some(admission);
        }
        self.varp_observation_admission(e)
    }

    fn loc_condition_admission<'a>(&self, e: impl EdgeFacts<'a>) -> Option<EdgeAdmission> {
        if e.members_req() && !self.map_members {
            return Some(EdgeAdmission::Denied);
        }
        for condition in e.conditions() {
            match condition {
                Condition::State(term) => match self.state_value(term.var) {
                    Some(value) if value == term.want => {}
                    Some(_) => return Some(EdgeAdmission::Denied),
                    None => {
                        return Some(EdgeAdmission::Unknown(
                            MissingRequirement::LocStateObservation { var: term.var },
                        ))
                    }
                },
            }
        }
        None
    }

    fn carry_observation_admission<'a>(&self, e: impl EdgeFacts<'a>) -> Option<EdgeAdmission> {
        if (!e.item_req().is_empty() || !e.consumed_req().is_empty()) && !self.inventory_ready {
            return Some(EdgeAdmission::Unknown(
                MissingRequirement::InventoryObservation,
            ));
        }
        None
    }

    fn equipment_observation_admission<'a>(&self, e: impl EdgeFacts<'a>) -> Option<EdgeAdmission> {
        if (!e.worn_req().is_empty()
            || !e.worn_all_req().is_empty()
            || !e.forbidden_worn().is_empty())
            && !self.equipment_ready
        {
            return Some(EdgeAdmission::Unknown(
                MissingRequirement::EquipmentObservation,
            ));
        }
        None
    }

    fn forbidden_held_observation_admission<'a>(
        &self,
        e: impl EdgeFacts<'a>,
    ) -> Option<EdgeAdmission> {
        if !e.forbidden_held().is_empty() && !self.inventory_ready {
            return Some(EdgeAdmission::Unknown(
                MissingRequirement::InventoryObservation,
            ));
        }
        None
    }

    fn skill_observation_admission<'a>(&self, e: impl EdgeFacts<'a>) -> Option<EdgeAdmission> {
        if let Some(&(skill, _)) = e
            .skill_req()
            .iter()
            .find(|(skill, _)| !self.stats.contains_key(skill))
        {
            return Some(EdgeAdmission::Unknown(
                MissingRequirement::SkillObservation { skill },
            ));
        }
        None
    }

    fn varp_observation_admission<'a>(&self, e: impl EdgeFacts<'a>) -> Option<EdgeAdmission> {
        if let Some(&(varp, _)) = e
            .varp_req()
            .iter()
            .find(|(varp, _)| !self.varps.contains_key(varp))
        {
            return Some(EdgeAdmission::Unknown(
                MissingRequirement::VarpObservation { varp },
            ));
        }
        None
    }

    /// The edge's quest-stage gates under [`Self::quest_evidence`]: `True`
    /// for an ungated edge or proven gates, `False` when evidence disproves
    /// one, otherwise `Unknown` (no evidence, stale evidence, another quest
    /// family, possible values straddling a window bound). Only `True`
    /// authorizes a crossing, here and when it is rechecked.
    pub fn quest_gates<'a>(&self, e: impl EdgeFacts<'a>) -> Truth {
        let gates = e.quest_gates();
        if gates.is_empty() {
            Truth::True
        } else {
            test_gate_list(gates, self.quest_evidence.as_ref())
        }
    }

    /// Every gate on the edge is already proven or can be established by a
    /// catalog-backed prerequisite window. Snapshot requirements are checked
    /// separately and remain strict.
    pub(crate) fn quest_gates_actionable<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        let gates = e.quest_gates();
        gates.is_empty() || gates.iter().all(|gate| self.gate_is_actionable(gate))
    }

    /// Whether a single gate is proven or can be established.
    fn gate_is_actionable(&self, gate: &QuestGate) -> bool {
        self.quest_evidence
            .as_ref()
            .map_or(Truth::Unknown, |evidence| evidence.test(gate))
            == Truth::True
            || self.gate_actionable(gate)
    }

    /// Every requirement except the quest-stage gates.
    pub(crate) fn snapshot_allows<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        self.fixed_reqs_allow(e)
            && self.carry_requirements_allow(e)
            && self.worn_req_allows(e)
            && self.worn_all_req_allows(e)
    }

    /// Held-item and per-hop consumed-supply requirements against inventory.
    fn carry_requirements_allow<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        e.item_req()
            .iter()
            .all(|&(id, n)| self.item_carried_enough(id, n))
            && e.consumed_req()
                .iter()
                .all(|&(id, packed_count)| self.consumed_requirement_met(e, id, packed_count))
    }

    /// Whether the inventory carries at least `n` of item `id`.
    fn item_carried_enough(&self, id: i32, n: i32) -> bool {
        self.inv.get(&id).is_some_and(|&c| c >= n)
    }

    /// Whether the consumed-supply requirement for `id` is met.
    fn consumed_requirement_met<'a>(
        &self,
        e: impl EdgeFacts<'a>,
        id: i32,
        packed_count: i32,
    ) -> bool {
        let carried = self.inv.get(&id).copied().unwrap_or(0);
        carried >= e.consumption_count(id, packed_count, carried)
    }

    /// Check the snapshot gates used by entrance diagnosis. Exclusions and
    /// conjunctive worn prerequisites are reported as typed failures, never
    /// relaxed by ordinary routing or bank/item diagnostics.
    pub(crate) fn snapshot_allows_ignoring_exclusions<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        self.fixed_reqs_allow_ignoring_exclusions(e)
            && self.carry_requirements_allow(e)
            && self.worn_req_allows(e)
    }

    /// The legacy any-of gate also accepts items explicitly made available
    /// to a BankBudget route probe. `worn_all_req` deliberately does not.
    pub(crate) fn worn_req_allows<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        e.worn_req().is_empty() || e.worn_req().iter().any(|id| self.worn_or_fetchable(id))
    }

    /// Whether `id` is currently worn, or carried for a BankBudget probe.
    fn worn_or_fetchable(&self, id: &i32) -> bool {
        self.worn.contains(id)
            || (self.allow_fetchable_worn && self.inv.get(id).is_some_and(|&count| count > 0))
    }

    /// Every item in the conjunctive equipment gate must be currently worn.
    #[inline(always)]
    pub(crate) fn worn_all_req_allows<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        e.worn_all_req().is_empty() || self.worn_all_items_allow(e.worn_all_req())
    }

    // Keep the equipment lookup loop out of the common ungated edge predicate.
    #[inline(never)]
    fn worn_all_items_allow(&self, ids: &[i32]) -> bool {
        ids.iter().all(|id| self.worn.contains(id))
    }

    /// The first failed content exclusion, with the actual item and loc
    /// anchor. Empty requirements need no observation. Positive item gates
    /// retain their existing semantics.
    pub fn exclusion_failure<'a>(&self, e: impl EdgeFacts<'a>) -> Option<EntranceRequirement> {
        Self::exclusion_failure_with(
            e,
            ObservationReadiness {
                inventory_ready: self.inventory_ready,
                equipment_ready: self.equipment_ready,
            },
            self.inv
                .iter()
                .filter_map(|(&id, &count)| (count > 0).then_some(id)),
            self.worn.iter().copied(),
        )
    }

    /// Recheck the same exclusions against live observations without
    /// allocating a route-state copy on each traveller poll.
    pub fn snapshot_exclusion_failure<'a>(
        e: impl EdgeFacts<'a>,
        snapshot: &GameSnapshot,
    ) -> Option<EntranceRequirement> {
        Self::exclusion_failure_with(
            e,
            ObservationReadiness {
                inventory_ready: snapshot.inventory_packet_generation().is_some(),
                equipment_ready: snapshot.equipment_packet_generation().is_some(),
            },
            snapshot
                .inv()
                .iter()
                .filter_map(|&(id, count)| (count > 0).then_some(id)),
            snapshot
                .equipment()
                .iter()
                .filter(|item| item.count > 0)
                .map(|item| item.def.id),
        )
    }

    fn exclusion_failure_with<'a>(
        e: impl EdgeFacts<'a>,
        readiness: ObservationReadiness,
        held_ids: impl Iterator<Item = i32>,
        worn_ids: impl Iterator<Item = i32>,
    ) -> Option<EntranceRequirement> {
        if !e.forbidden_held().is_empty() {
            if !readiness.inventory_ready {
                return Some(EntranceRequirement::InventoryNotObserved { at: e.at() });
            }
            if let Some(id) = held_ids
                .filter(|id| e.forbidden_held().binary_search(id).is_ok())
                .min()
            {
                return Some(EntranceRequirement::ForbiddenHeld { id, at: e.at() });
            }
        }
        if !e.forbidden_worn().is_empty() {
            if !readiness.equipment_ready {
                return Some(EntranceRequirement::EquipmentNotObserved { at: e.at() });
            }
            if let Some(id) = worn_ids
                .filter(|id| e.forbidden_worn().binary_search(id).is_ok())
                .min()
            {
                return Some(EntranceRequirement::ForbiddenWorn { id, at: e.at() });
            }
        }
        None
    }

    #[inline(always)]
    pub(crate) fn exclusions_allow<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        (e.forbidden_held().is_empty() && e.forbidden_worn().is_empty())
            || self.exclusion_failure(e).is_none()
    }

    /// Like [`WorldState::allows`] but ignoring the `item_req`/`worn_req`
    /// gates: every other requirement, including `worn_all_req` and
    /// quest-stage gates, still fails closed. This is the BankBudget
    /// diagnosis arm only ([`crate::router::find_missing_item_reqs`]
    /// feeds it the search's relaxed gate) — [`find`] and [`find_with`]
    /// never skip a carry/wear gate.
    pub fn allows_without_carry_worn<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        self.fixed_reqs_allow(e)
            && self.worn_all_req_allows(e)
            && self.quest_gates(e) == Truth::True
    }

    /// The fixed snapshot requirements neither a bank trip nor a journal
    /// read can supply, plus the content exclusions. This excludes
    /// `item_req`/`worn_req` and quest-stage gates.
    // Keep this strict predicate flat in the hot edge path. Its entrance
    // diagnosis sibling repeats these checks to omit exclusions.
    #[inline(always)]
    pub(crate) fn fixed_reqs_allow<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        self.fixed_reqs_allow_without_loc_state(e) && self.conditions_hold(e.conditions())
    }

    /// Fixed requirements against the snapshot, except loc conditions that a
    /// finished-route pass checks against the preceding route operations.
    #[inline(always)]
    pub(crate) fn fixed_reqs_allow_without_loc_state<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        self.fixed_reqs_common(e) && self.exclusions_allow(e)
    }

    #[inline(always)]
    fn fixed_reqs_common<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        self.members_ok(e)
            && self.skill_requirements_allow(e)
            && e.quest_req().iter().all(|q| self.quests.contains(q))
            && self.varp_requirements_allow(e)
    }

    fn skill_requirements_allow<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        e.skill_req()
            .iter()
            .all(|&(skill, level)| self.skill_level_reached(skill, level))
    }

    /// Whether the effective level for `skill` is at least `level`.
    fn skill_level_reached(&self, skill: i32, level: i32) -> bool {
        self.stats.get(&skill).is_some_and(|&l| l >= level)
    }

    fn varp_requirements_allow<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        e.varp_req()
            .iter()
            .all(|&(varp, min)| self.varp_value_reached(varp, min))
    }

    /// Whether the varp `varp` has value at least `min`.
    fn varp_value_reached(&self, varp: i32, min: i32) -> bool {
        self.varps.get(&varp).is_some_and(|&v| v >= min)
    }

    /// The fixed snapshot requirements other than content exclusions.
    #[inline(always)]
    pub(crate) fn fixed_reqs_allow_ignoring_exclusions<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        self.fixed_reqs_common(e) && self.conditions_hold(e.conditions())
    }

    fn members_ok<'a>(&self, e: impl EdgeFacts<'a>) -> bool {
        !e.members_req() || self.map_members
    }
}
