use super::*;
use crate::gatherer::gather::{observe_target, TargetObservation};
use crate::gatherer::select::{select, PlacementClass, SelectedTarget, Selection};
use crate::gatherer::settings::Skill;
use crate::gatherer::widen::remember_group;
use crate::native::NativeTick;
use api::snapshot::WorldTile;
use nav_planner::contract::ArrivalKind;

impl Gatherer {
    pub(super) fn begin_idle(&mut self, tick: &mut NativeTick<'_>, handoff: bool) {
        if !self.idle_ready(tick) {
            return;
        }
        if self.idle_escape_hazard(tick) {
            return;
        }
        if self.idle_dispose_or_supply(tick) {
            return;
        }
        self.idle_select(tick, handoff);
    }

    /// Settles validation, recovery and any trip in progress. Returns true
    /// when the frame is free to dispose, supply or select a resource.
    fn idle_ready(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if self.needs_validate {
            match self.validate(&mut tick.cx) {
                Validation::Pending => return false,
                Validation::Ready => self.needs_validate = false,
            }
        }
        if self.scratch.parked.is_some() {
            return false;
        }
        if self.poll_walk_recovery(tick) {
            return false;
        }
        if matches!(self.active, Active::Acquire(_) | Active::ParkClose(_))
            || self.trip != TripStep::Idle
        {
            self.begin_trip(tick);
            return false;
        }
        true
    }

    /// Returns true when the frame ends here.
    fn idle_escape_hazard(&mut self, tick: &mut NativeTick<'_>) -> bool {
        if self.hazard_escape.is_none() {
            return false;
        }
        // Escape an observed hazard before disposing, supplying, or
        // selecting another nearby resource: mining gas (`macro_event_gas.rs2:17-19`)
        // and woodcutting ents (`macro_event_ent.rs2:17-19`) immediately queue
        // `p_oploc(1)` / `p_opnpc(1)`, and a plain walk clears that pending
        // interaction (`MoveClickHandler.ts:30-32`, `Player.ts:970-973`).
        self.escape_hazard(tick);
        self.hazard_escape.is_some() || !self.active_matches_none() || self.failure.is_some()
    }

    /// Returns true when the frame ends here.
    fn idle_dispose_or_supply(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let pack_full = tick.cx.snapshot().stock().pack_full() == Some(true);
        if pack_full && self.settings().disposition.eq_ignore_ascii_case("Bank") {
            self.start_dispose(tick);
            self.begin_trip(tick);
            return true;
        }
        if !pack_full
            && self.settings().disposition.eq_ignore_ascii_case("Power")
            && self.has_empty_vial(tick)
        {
            self.start_drop(tick, false);
            return true;
        }
        if self.admit_supply(&tick.cx) {
            if self.trip != TripStep::Idle {
                self.begin_trip(tick);
            }
            return true;
        }
        if self.area.is_none() {
            self.needs_validate = true;
            return true;
        }
        if pack_full {
            self.start_dispose(tick);
            if self.trip != TripStep::Idle {
                self.begin_trip(tick);
            }
            return true;
        }
        self.begin_stray_modal(tick)
    }

    fn has_empty_vial(&self, tick: &NativeTick<'_>) -> bool {
        let empty_vial = self
            .prepared
            .selected
            .item_by_alias("vial_empty")
            .map(|item| item.id);
        let Some(inventory) = tick.cx.snapshot().inventory() else {
            return false;
        };
        inventory
            .value
            .iter()
            .any(|item| item.count > 0 && empty_vial == Some(item.def.id))
    }

    fn idle_select(&mut self, tick: &mut NativeTick<'_>, handoff: bool) {
        let Some(area) = self.area else {
            self.needs_validate = true;
            return;
        };
        let snapshot = tick.cx.snapshot();
        let (Some(world), Some(locs), Some(here), Some(npcs)) = (
            snapshot.world(),
            snapshot.locs(),
            snapshot.here(),
            snapshot.npcs(),
        ) else {
            self.needs_validate = true;
            self.set_event(idle_wait_event(&snapshot));
            return;
        };
        if let Some(selected) = self.kept_target_ready(tick) {
            self.wait_until = None;
            self.absent = 0;
            self.start_target(selected, tick);
            return;
        }
        let skill_stat = self.skill_stat(snapshot.stats());
        let selected = select(
            &self.prepared.catalog,
            &self.prepared.methods,
            &self.prepared.settings,
            area,
            &self.avoid,
            super::super::select::SelectionObservation {
                snapshot: Some(snapshot),
                walk_danger: tick.walk_danger,
                world: world.value,
                locs: locs.value,
                npcs: npcs.value,
                here: here.value,
                now: tick.cx.evidence().tick,
                skill_stat,
                fishing: &mut self.scratch.fishing,
                collision: tick.frame.compiled.collision,
            },
        );
        self.zone_gated = selected.zone_gated;
        let selecting_alternative = self.scratch.walk.attempt.is_some();
        if selecting_alternative && self.selection_repeats_prior(&selected) {
            self.no_walk_alternative();
            return;
        }
        // Completion can precede its inventory/XP packet. Only an available
        // target warrants a same-frame handoff; confirm terminal unavailability
        // on the next observation so the last yield is accounted before blocking.
        if handoff && selected.target.is_none() {
            return;
        }
        self.settle_selection(selected, here.value, tick);
    }

    /// The alternative search reached the exhausted sentinel or the plan
    /// already walked, so no distinct target is left to walk to.
    fn selection_repeats_prior(&self, selected: &super::super::select::SelectionResult) -> bool {
        if let Selection::Exhausted { wait_until, .. } = selected.outcome {
            if wait_until == u64::from(u32::MAX) {
                return true;
            }
        }
        match (selected.target.as_ref(), self.target.as_ref()) {
            (Some(next), Some(prior)) => prior.tile == next.plan.tile,
            _ => false,
        }
    }

    fn fishing(&self) -> bool {
        self.settings().skill_kind() == Skill::Fishing
    }

    fn progress_deadline(&self) -> u64 {
        if self.fishing() {
            self.scratch.last_yield_tick
        } else {
            self.last_gameplay_tick
        }
        .saturating_add(WAIT_GAMEPLAY_TICKS)
    }

    /// The target kept from the last walk, when it is still the live stand.
    fn kept_target_ready(&mut self, tick: &NativeTick<'_>) -> Option<SelectedTarget> {
        let plan = self
            .target
            .take_if(|_| self.scratch.walk.attempt.is_none())?;
        let snapshot = tick.cx.snapshot();
        let observation = observe_target(snapshot, &self.prepared.catalog, &plan);
        let enabled = self
            .prepared
            .methods
            .contains(&usize::from(plan.method_index));
        let selected = SelectedTarget {
            plan,
            class: PlacementClass::Live,
            observation_goals: None,
        };
        if enabled
            && observation == Some(TargetObservation::Active)
            && (selected.plan.npc_index >= 0
                || super::super::select::resource_arrived(
                    Some(snapshot),
                    selected.plan.entity,
                    selected.plan.tile,
                ))
            && tick.walk_danger.is_none_or(|query| {
                !matches!(
                    query.check(
                        selected.plan.tile,
                        match selected.plan.entity {
                            api::selected::EntityId::Loc(id) => Some(id),
                            _ => None,
                        },
                        super::super::select::RESOURCE_APPROACH_RADIUS,
                        ArrivalKind::Reach,
                    ),
                    crate::native::WalkDanger::Denied { .. }
                )
            })
        {
            return Some(selected);
        }
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "gather-approach clear reason=arrival-revalidation target={:?} observation={observation:?} enabled={enabled}",
            (selected.plan.entity, selected.plan.tile),
        );
        None
    }

    fn settle_selection(
        &mut self,
        selected: super::super::select::SelectionResult,
        here: WorldTile,
        tick: &mut NativeTick<'_>,
    ) {
        let fishing = self.fishing();
        if fishing
            && tick.cx.evidence().tick >= self.progress_deadline()
            && matches!(
                selected.outcome,
                Selection::Target(PlacementClass::Unloaded)
                    | Selection::Absent { .. }
                    | Selection::Exhausted { .. }
            )
        {
            self.fail(
                "resource-unavailable",
                self.block_context(Some(here), "no fishing spot observed for 800 ticks"),
            );
            return;
        }
        match selected.target {
            Some(target) => {
                self.wait_until = None;
                self.absent = 0;
                self.start_target(target, tick);
            }
            None => self.unselected(selected.outcome, here, tick),
        }
    }

    fn unselected(&mut self, outcome: Selection, here: WorldTile, tick: &mut NativeTick<'_>) {
        match outcome {
            Selection::NoStand => {
                let place = self
                    .prepared
                    .site()
                    .map(|site| site.label.as_str())
                    .filter(|label| !label.is_empty())
                    .unwrap_or("the fishing area");
                self.fail(
                    "resource-unavailable",
                    self.block_context(
                        Some(here),
                        &format!("no usable observation stand at {place}"),
                    ),
                );
            }
            Selection::InvalidGoals(error) => {
                self.fail(
                    "resource-unavailable",
                    format!("observation goals: {error}"),
                );
            }
            Selection::Danger(failure) => {
                self.fail(
                    "resource-unavailable",
                    self.block_context(Some(here), &failure.to_string()),
                );
            }
            Selection::Absent { absent } => self.absent_selection(absent, here, tick),
            Selection::Exhausted { wait_until, absent } => {
                self.exhausted_selection(wait_until, absent, here, tick);
            }
            Selection::Target(_) => unreachable!(),
        }
    }

    fn absent_selection(&mut self, absent: u16, here: WorldTile, tick: &mut NativeTick<'_>) {
        self.absent = absent;
        if self.fishing() {
            // Fishing's authored NPCs move and temporarily change
            // type; an empty actor view is not permanent absence.
            self.scratch.fishing.progress();
            self.wait_until = None;
            self.set_event("looking for another fishing spot");
        } else if self.scratch.walk.attempt.is_some()
            && tick.cx.evidence().tick < self.progress_deadline()
        {
            self.set_event("waiting for a resource");
        } else {
            self.fail(
                "resource-unavailable",
                self.block_context(
                    Some(here),
                    &format!("resource-unavailable: absent: {absent}"),
                ),
            );
        }
    }

    fn exhausted_selection(
        &mut self,
        wait_until: u64,
        absent: u16,
        here: WorldTile,
        tick: &mut NativeTick<'_>,
    ) {
        self.absent = absent;
        let fishing = self.fishing();
        let progress_deadline = self.progress_deadline();
        let next_deadline = wait_until.min(progress_deadline);
        // An alternative can stay depleted past its expected respawn
        // observation. Keep this episode until the normal progress cap.
        if self.scratch.walk.attempt.is_some()
            && !fishing
            && tick.cx.evidence().tick < progress_deadline
        {
            self.wait_until = Some(next_deadline);
            self.set_event("waiting for a resource");
            return;
        }
        let deadline = *self.wait_until.get_or_insert(next_deadline);
        if tick.cx.evidence().tick < deadline {
            self.set_event("waiting for a resource");
        } else if fishing {
            // Expiry renews the observation search, not a claim
            // that a content-authored fishing spot cannot exist.
            self.scratch.fishing.progress();
            self.wait_until = None;
            self.set_event("looking for another fishing spot");
        } else if self.settings().location.eq_ignore_ascii_case("auto") {
            self.begin_widen(wait_until, tick);
        } else {
            self.fail(
                "resource-unavailable",
                self.block_context(Some(here), "resource-unavailable"),
            );
        }
    }

    pub(super) fn begin_widen(&mut self, exhausted_until: u64, tick: &mut NativeTick<'_>) {
        let now = tick.cx.evidence().tick;
        let Some(area) = self.area else { return };
        if !remember_group(&mut self.tried_groups, area.anchor, now, exhausted_until) {
            self.fail(
                "widen-limit",
                "Auto widening limit: tried: 4 (within 128 tiles)",
            );
            return;
        }
        self.retained.anchor = None;
        self.area = None;
        self.wait_until = None;
        self.widen.reset();
        self.needs_validate = true;
        self.sync_retained(tick);
        self.set_event("widening Auto within 128 tiles");
    }
}

/// The status line names the first observation the idle pass still lacks.
fn idle_wait_event(snapshot: &api::snapshot::SnapshotView<'_>) -> &'static str {
    if snapshot.world().is_none() {
        "waiting for world"
    } else if snapshot.locs().is_none() {
        "waiting for locations"
    } else if snapshot.here().is_none() {
        "waiting for player tile"
    } else {
        "waiting for npcs"
    }
}
