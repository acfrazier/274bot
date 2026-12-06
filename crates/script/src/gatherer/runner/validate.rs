use super::*;
use crate::gatherer::area::{AreaError, WorkArea};
use crate::gatherer::card::Prepared;
use crate::gatherer::settings::{has_members_requirement, method_level};
use crate::gatherer::supply;
use crate::gatherer::widen::{site_anchor, SearchExclusions, SearchResult};
use crate::gatherer::RecoveryState;
use crate::native::NativeTick;
use api::selected::Truth;
use api::snapshot::{ItemView, StatView, WorldTile};
use std::sync::Arc;

/// The observations one admission pass reads, all from one snapshot.
struct ValidateInputs<'a> {
    members: bool,
    here: WorldTile,
    stats: &'a [StatView],
    skill: &'a StatView,
    inventory: &'a [ItemView],
    equipment: &'a [ItemView],
}
impl Gatherer {
    pub(super) fn observe_death(&mut self, tick: &mut NativeTick<'_>) -> bool {
        let latched = self.death.observe(tick.cx.snapshot());
        self.retained.death_seq = self.death.watermark();
        self.sync_retained(tick);
        latched
    }

    pub(super) fn apply_pending(&mut self, disposal_due: bool) -> Option<u64> {
        // A hold revokes the machine, not its full-batch reserve target.
        // Keep both the plan and its configuration stable until settlement.
        let parked = self.scratch.parked.is_some();
        if !parked && self.scratch.needs.is_some() {
            return None;
        }
        let next = self.pending.as_ref()?.get::<Arc<Prepared>>()?;
        let current = self.settings();
        let changed_bank = current.bank != next.settings.bank;
        // A bag is atomic: a disposition+bank edit is admitted together at
        // the disposal boundary that starts (or disables) the next bank trip.
        let next_disposal = disposal_due
            && self.trip == TripStep::Idle
            && current.disposition != next.settings.disposition;
        if !parked && changed_bank && self.trip != TripStep::Deposit && !next_disposal {
            return None;
        }
        if !parked
            && current.disposition != next.settings.disposition
            && (!disposal_due || self.trip != TripStep::Idle)
        {
            return None;
        }
        let config = self.pending.take()?;
        let Some(prepared) = config.get::<Arc<Prepared>>() else {
            self.fail(
                "config-identity",
                "pending Gatherer settings were malformed",
            );
            return None;
        };
        let revision = config.revision();
        if self.prepared.methods != prepared.methods {
            self.observed_progress = None;
        }
        self.prepared = Arc::clone(prepared);
        self.config = config;
        self.needs_validate = true;
        self.scratch.replan_once |= parked;
        self.scratch.rebuild_park_request |= parked;
        self.dirty = true;
        self.set_event("settings applied");
        Some(revision)
    }

    /// Admits the frame's observations and derives the work area and tool.
    pub(super) fn validate(&mut self, cx: &mut crate::native::ActionContext<'_>) -> Validation {
        let snapshot = cx.snapshot();
        let Some(inputs) = self.validate_inputs(&snapshot) else {
            return Validation::Pending;
        };
        if !self.methods_admitted(&inputs) {
            return Validation::Pending;
        }

        // Only watchdog-restamping admissions get a fresh gameplay baseline.
        // Widening and other revalidation must preserve the idle wait cap.
        // An existing wait deadline remains fixed, including across Resume.
        if self.rebaseline_gameplay {
            self.last_gameplay_tick = cx.evidence().tick;
            self.rebaseline_gameplay = false;
        }
        if self.retained.start_tile.is_none() {
            self.retained.start_tile = Some(inputs.here);
            self.sync_retained_from_context(cx);
        }
        if !self.resolve_location_anchor(cx, inputs.here) {
            return Validation::Pending;
        }
        let Some(area) = self.resolve_work_area(cx, inputs.here) else {
            return Validation::Pending;
        };
        self.area = Some(area);
        let tool = self.derive_tool(inputs.stats, inputs.inventory, inputs.equipment);
        self.tool = tool.unwrap_or(ToolState {
            id: -1,
            worn: false,
        });
        self.dirty = true;
        self.admission_after_area(cx)
    }

    /// Reads every observation a validation pass needs, or names the one
    /// still missing in the status line.
    fn validate_inputs<'a>(
        &mut self,
        snapshot: &api::snapshot::SnapshotView<'a>,
    ) -> Option<ValidateInputs<'a>> {
        let (members, here) = self.validate_scene(snapshot)?;
        let (stats, inventory, equipment) = self.validate_gear(snapshot)?;
        let skill = self.validate_skill(snapshot, stats)?;
        Some(ValidateInputs {
            members,
            here,
            stats,
            skill,
            inventory,
            equipment,
        })
    }

    fn validate_scene(
        &mut self,
        snapshot: &api::snapshot::SnapshotView<'_>,
    ) -> Option<(bool, WorldTile)> {
        let Some(_local) = snapshot.local_player() else {
            self.set_event("waiting for local player");
            return None;
        };
        let Some(world) = snapshot.world() else {
            self.set_event("waiting for world");
            return None;
        };
        let Some(here) = snapshot.here() else {
            self.set_event("waiting for player tile");
            return None;
        };
        Some((world.value.members, here.value))
    }

    fn validate_gear<'a>(
        &mut self,
        snapshot: &api::snapshot::SnapshotView<'a>,
    ) -> Option<(&'a [StatView], &'a [ItemView], &'a [ItemView])> {
        let Some(stats) = snapshot.stats() else {
            self.set_event("waiting for stats");
            return None;
        };
        let Some(inventory) = snapshot.inventory() else {
            self.set_event("waiting for inventory");
            return None;
        };
        let Some(_capacity) = snapshot.inventory_capacity() else {
            self.set_event("waiting for inventory capacity");
            return None;
        };
        let Some(equipment) = snapshot.equipment() else {
            self.set_event("waiting for equipment");
            return None;
        };
        Some((stats.value, inventory.value, equipment.value))
    }

    fn validate_skill<'a>(
        &mut self,
        snapshot: &api::snapshot::SnapshotView<'a>,
        stats: &'a [StatView],
    ) -> Option<&'a StatView> {
        let Some(_locs) = snapshot.locs() else {
            self.set_event("waiting for locations");
            return None;
        };
        if snapshot.npcs().is_none() {
            self.set_event("waiting for npcs");
            return None;
        }
        let skill = self.settings().skill_kind();
        let skill_stat = stats
            .iter()
            .find(|stat| stat.name.eq_ignore_ascii_case(skill.stat_name()));
        if skill_stat.is_none() {
            self.set_event("waiting for skill stats");
        }
        skill_stat
    }

    /// Every selected method meets its skill level and the world's
    /// membership. A failed gate records its refusal and returns false.
    fn methods_admitted(&mut self, inputs: &ValidateInputs<'_>) -> bool {
        for &index in self.prepared.methods.iter() {
            let Some(method) = self.prepared.catalog.methods().get(index) else {
                continue;
            };
            if !supply::meets_gate(
                inputs.stats,
                api::selected::SkillMinimum {
                    skill: inputs.skill.index as u8,
                    level: method_level(method, inputs.skill.index) as u16,
                },
            ) {
                self.fail("level-too-low", format!("level-too-low:{}", method.id.0));
                return false;
            }
            if !inputs.members && has_members_requirement(method) {
                self.fail("members-world", "selected method requires a members world");
                return false;
            }
        }
        true
    }

    /// Site and Auto locations choose their anchor before the area resolves.
    /// Returns false while that anchor is pending or has failed.
    fn resolve_location_anchor(
        &mut self,
        cx: &mut crate::native::ActionContext<'_>,
        here: WorldTile,
    ) -> bool {
        if self.settings().location.eq_ignore_ascii_case("site") && self.retained.anchor.is_none() {
            let site = self.prepared.site().expect("admitted Site setting");
            let Some(anchor) = site_anchor(
                &self.prepared.catalog,
                &self.prepared.methods,
                &site.region,
                &self.avoid,
                cx.evidence().tick,
            ) else {
                self.fail(
                    "area-invalid",
                    format!("no selected resource is accessible at {}", site.label),
                );
                return false;
            };
            self.retained.anchor = Some(anchor);
            self.sync_retained_from_context(cx);
        }
        if self.settings().location.eq_ignore_ascii_case("auto") && self.retained.anchor.is_none() {
            match self.widen.poll(
                &self.prepared.catalog,
                &self.prepared.methods,
                self.retained.start_tile.unwrap_or(here),
                self.prepared.settings.radius,
                SearchExclusions {
                    avoided: &self.avoid,
                    tried: &self.tried_groups,
                },
                cx.evidence().tick,
            ) {
                SearchResult::Pending => {
                    self.set_event("searching Auto within 128 tiles");
                    return false;
                }
                SearchResult::Found(anchor) => {
                    self.retained.anchor = Some(anchor);
                    self.sync_retained_from_context(cx);
                }
                SearchResult::Exhausted => {
                    self.fail(
                        "resource-unavailable",
                        "Auto searched 128 tiles without a usable group",
                    );
                    return false;
                }
            }
        }
        true
    }

    /// Resolves the configured work area and checks that a selected method
    /// has an accessible placement in it. None while the area is pending.
    fn resolve_work_area(
        &mut self,
        cx: &mut crate::native::ActionContext<'_>,
        here: WorldTile,
    ) -> Option<WorkArea> {
        let retained_anchor = self.retained.anchor;
        let area = match WorkArea::resolve(self.settings(), retained_anchor, Some(here)) {
            Ok(area) => area,
            Err(AreaError::NotReady) => {
                self.set_event("waiting for work-area anchor");
                return None;
            }
            Err(AreaError::Invalid) => {
                self.fail("area-invalid", "the configured work area is invalid");
                return None;
            }
        };
        if self.settings().location.eq_ignore_ascii_case("start") && self.retained.anchor.is_none()
        {
            self.retained.anchor = Some(area.anchor);
            self.retained.start_tile = Some(here);
            self.sync_retained_from_context(cx);
        }
        if !self.area_has_placement(&area) {
            self.fail(
                "area-invalid",
                "no selected method has an accessible placement in the area",
            );
            return None;
        }
        Some(area)
    }

    fn area_has_placement(&self, area: &WorkArea) -> bool {
        self.prepared
            .methods
            .iter()
            .filter_map(|index| self.prepared.catalog.methods().get(*index))
            .any(|method| self.method_places_in(method, area))
    }

    /// Whether the method has a spot in the region that access can reach.
    fn method_places_in(
        &self,
        method: &api::gather_methods::GatherMethod,
        area: &WorkArea,
    ) -> bool {
        let region = area.region();
        let Ok(spots) = self.prepared.catalog.spots(method, &region) else {
            return false;
        };
        spots.into_iter().any(|spot| {
            self.prepared
                .catalog
                .access(method, spot)
                .unwrap_or(Truth::False)
                != Truth::False
        })
    }

    /// Decides whether the admitted frame is ready, or whether a supply
    /// trip took it first (which may leave the frame pending).
    fn admission_after_area(&mut self, cx: &mut crate::native::ActionContext<'_>) -> Validation {
        if self.admission_skipped(cx) || !self.admit_supply(cx) {
            return Validation::Ready;
        }
        if self.failure.is_some() || self.scratch.parked.is_some() {
            Validation::Pending
        } else {
            Validation::Ready
        }
    }

    /// The admission checks that hand the frame straight to its owner, not
    /// to a new supply trip.
    fn admission_skipped(&self, cx: &crate::native::ActionContext<'_>) -> bool {
        // Recovery owns supply/equip admission until its observed step 4.
        if matches!(
            self.retained.recovery,
            RecoveryState::Pending { step: 1..=3 | 5 }
        ) {
            return true;
        }
        // Resume revalidates the area and account facts, not the retained
        // trip's supply/equipment boundary. Never equip inside an open bank.
        if self.trip != TripStep::Idle && self.trip != TripStep::Validate {
            return true;
        }
        if self.scratch.parked.is_some() {
            return true;
        }
        // Walk away from an active gather hazard before admitting a supply trip
        // or parking: mining gas (`macro_event_gas.rs2:15-19`) and woodcutting
        // ents (`macro_event_ent.rs2:7,17-19`) re-queue interaction immediately.
        if self.trip == TripStep::Idle && self.hazard_escape.is_some() {
            return true;
        }
        // A full-pack haul is deposited before a known supply shortage can
        // refuse the second request at the open bank.
        self.trip == TripStep::Idle
            && self.settings().disposition.eq_ignore_ascii_case("Bank")
            && cx.snapshot().stock().pack_full() == Some(true)
    }

    pub(super) fn sync_retained_from_context(&mut self, cx: &mut crate::native::ActionContext<'_>) {
        *cx.retained().gather() = self.retained;
    }

    pub(super) fn derive_tool(
        &self,
        stats: &[StatView],
        inventory: &[ItemView],
        equipment: &[ItemView],
    ) -> Option<ToolState> {
        supply::best_tool(&self.prepared, stats, inventory, equipment).map(|tool| ToolState {
            id: tool.id,
            worn: tool.worn,
        })
    }
}
