//! Requirement-predicate evaluation for [`WorldState`]: the fixed
//! snapshot gates (members, skills, varps, quests), held-item and
//! consumed-supply carry checks, and the conjunctive/any-of worn-equipment
//! gates. Split out of the root module so the admission and exclusion
//! logic in [`crate::world_state`] reads as one surface.

use crate::transport::EdgeFacts;

use super::WorldState;

impl WorldState {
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
