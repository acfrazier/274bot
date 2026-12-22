use super::*;
use crate::gatherer::card::Prepared;
use crate::gatherer::drop::{DropBatch, DropBatchArgs, DropEnd, DropResult};
use crate::gatherer::gather::{
    GatherEnd, GatherResult, GatherRun, GatherRunArgs, DEFAULT_STALL_TICKS,
};
use crate::gatherer::select::{SelectedTarget, TargetPlan};
use crate::gatherer::supply;
use crate::gatherer::RecoveryState;
use crate::native::NativeTick;
use api::game_data::GatherForbiddenState;
use api::snapshot::{ItemView, StatView, WorldTile};
use std::sync::Arc;

impl Gatherer {
    pub(super) fn start_drop(&mut self, tick: &mut NativeTick<'_>, include_products: bool) {
        self.parked_cycle = None;
        let snapshot = tick.cx.snapshot();
        let Some(inventory) = snapshot.inventory() else {
            return;
        };
        let products = Arc::clone(&self.prepared.products);
        let empty_vial = self
            .prepared
            .selected
            .item_by_alias("vial_empty")
            .map(|item| item.id);
        let mut protected = [0; super::super::drop::MAX_PROTECTED];
        let ids = supply::protected_ids(&self.prepared, self.tool.id);
        let protected_len = ids.as_slice().len();
        protected[..protected_len].copy_from_slice(ids.as_slice());
        let args = DropBatchArgs {
            products: Arc::clone(&products),
            include_products,
            empty_vial,
            protected,
            protected_len: protected_len as u8,
        };
        if !inventory.value.iter().any(|row| {
            row.count > 0
                && row.def.name.is_some()
                && ((include_products && products.contains(&row.def.id))
                    || empty_vial == Some(row.def.id))
                && !protected[..protected_len].contains(&row.def.id)
        }) {
            self.fail(
                "inventory-blocked",
                "no observed product rows can be dropped",
            );
            return;
        }
        match tick.actions.begin::<DropBatch>(args, &mut tick.cx) {
            Ok(handle) => {
                self.active = Active::Drop(handle);
                self.set_event("dropping observed products");
                if tick.cx.may_continue_this_tick() {
                    self.poll_active(tick);
                }
            }
            Err(error) => self.action_failure(error),
        }
    }

    pub(super) fn start_target(&mut self, selected: SelectedTarget, tick: &mut NativeTick<'_>) {
        if api::hostlog::debug_enabled() {
            self.log_target_selected(&selected, tick);
        }
        let prepared = Arc::clone(&self.prepared);
        let Some(method) = prepared
            .catalog
            .methods()
            .get(usize::from(selected.plan.method_index))
        else {
            self.fail("gather-catalog", "selected target names no catalog method");
            return;
        };
        match prepared.catalog.forbidden_states(method) {
            Ok(states) if states.contains(&GatherForbiddenState::MonkeyForm) => {
                if self.refuse_greegree(&selected, &prepared, tick) {
                    return;
                }
            }
            Ok(_) => {}
            Err(error) => {
                self.fail("gather-catalog", format!("selected facts: {error:?}"));
                return;
            }
        }
        self.method = Arc::clone(&selected.plan.alias);
        self.target = Some(selected.plan.clone());
        let approach =
            match selected.approach(tick.cx.snapshot(), tick.cx.evidence(), tick.walk_danger) {
                Ok(approach) => approach,
                Err(error) => {
                    self.refuse_approach(error);
                    return;
                }
            };
        if let Some(request) = approach {
            self.submit_walk(request, GatherWalkKind::Resource, tick);
            return;
        }
        self.reset_walk_retry();
        let plan = selected.plan;
        let timing = self.timing_for_target(&plan, &tick.cx);
        self.begin_gather_target(plan, timing, tick);
    }

    fn log_target_selected(&self, selected: &SelectedTarget, tick: &NativeTick<'_>) {
        let loc = tick
            .cx
            .snapshot()
            .locs()
            .and_then(|locs| find_selected_loc(locs.value, selected));
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "gather-approach select tick={} id={:?} tile={:?} class={:?} footprint={:?} server={:?}",
            tick.cx.evidence().tick,
            selected.plan.entity,
            selected.plan.tile,
            selected.class,
            loc.map(|loc| (loc.footprint_width, loc.footprint_length, loc.shape, loc.angle, loc.force_approach)),
            tick.cx.snapshot().local_player().map(|player| player.value.player.network),
        );
    }

    /// Content refuses a monkey-form method while a greegree is worn. True
    /// when the start ends here.
    fn refuse_greegree(
        &mut self,
        selected: &SelectedTarget,
        prepared: &Prepared,
        tick: &NativeTick<'_>,
    ) -> bool {
        let Some(equipment) = tick.cx.snapshot().equipment() else {
            self.needs_validate = true;
            return true;
        };
        let greegree_worn = equipment
            .value
            .iter()
            .any(|worn| item_is_greegree(prepared, worn.def.id));
        if greegree_worn {
            self.fail(
                "forbidden-state:monkey-form",
                format!(
                    "{} refuses to start while a greegree is worn",
                    selected.plan.alias
                ),
            );
        }
        greegree_worn
    }

    fn refuse_approach(&mut self, error: impl std::fmt::Display) {
        let code = if self.trip == TripStep::Return {
            "return-failed"
        } else {
            "resource-unavailable"
        };
        let context = format!("safe resource access goals: {error}");
        if !self.fail_last_walk(code, &context) {
            self.fail(code, context);
        }
    }

    pub(super) fn begin_gather_target(
        &mut self,
        plan: TargetPlan,
        timing: Option<super::super::gather::GatherTiming>,
        tick: &mut NativeTick<'_>,
    ) {
        match tick.actions.begin::<GatherRun>(
            GatherRunArgs {
                target: plan,
                stall_ticks: DEFAULT_STALL_TICKS,
                catalog: Arc::clone(&self.prepared.catalog),
                quest_owned: false,
                timing,
            },
            &mut tick.cx,
        ) {
            Ok(handle) => {
                self.active = Active::Gather(handle);
                self.set_event("gathering");
            }
            Err(error) => self.action_failure(error),
        }
    }

    pub(super) fn observe_progress(&mut self, tick: &mut NativeTick<'_>) {
        let snapshot = tick.cx.snapshot();
        let current = self.progress_sample(&snapshot);
        let previous = self.observed_progress;
        self.observed_progress = current;
        if matches!(self.retained.recovery, RecoveryState::Pending { .. }) {
            return;
        }
        if let (Some(now), Some(before)) = (current, previous) {
            self.credit_progress(now, before, tick);
        }
    }

    /// The product count, skill XP and tile observed this frame, when the
    /// inventory, stats and position are all present.
    fn progress_sample(
        &self,
        snapshot: &api::snapshot::SnapshotView<'_>,
    ) -> Option<(u32, i32, WorldTile)> {
        let inventory = snapshot.inventory()?;
        let stats = snapshot.stats()?;
        let xp = self.skill_xp(stats.value)?;
        Some((
            self.product_count(inventory.value),
            xp,
            snapshot.here()?.value,
        ))
    }

    fn skill_xp(&self, stats: &[StatView]) -> Option<i32> {
        stats
            .iter()
            .find(|stat| {
                stat.name
                    .eq_ignore_ascii_case(self.settings().skill_kind().stat_name())
            })
            .map(|stat| stat.xp)
    }

    fn product_count(&self, inventory: &[ItemView]) -> u32 {
        inventory
            .iter()
            .filter(|row| self.prepared.products.contains(&row.def.id))
            .fold(0u32, |total, row| {
                total.saturating_add(row.count.max(0) as u32)
            })
    }

    /// Credits the products and XP gained since the last frame.
    fn credit_progress(
        &mut self,
        (products, xp, tile): (u32, i32, WorldTile),
        (old_products, old_xp, old_tile): (u32, i32, WorldTile),
        tick: &mut NativeTick<'_>,
    ) {
        let gained = products.saturating_sub(old_products);
        let xp = xp.saturating_sub(old_xp).max(0);
        if self.retained.recovery == RecoveryState::Proving {
            self.proof_evidence |= u8::from(gained > 0) | (u8::from(xp > 0) << 1);
            if self.proof_evidence == 3 {
                self.retained.recovery = RecoveryState::Idle;
                self.retained.recoveries = self.retained.recoveries.saturating_add(1);
                self.set_event(&format!("recovered after death {}", self.retained.deaths));
            }
        }
        if tile != old_tile || xp != 0 {
            self.last_gameplay_tick = tick.cx.evidence().tick;
        }
        if gained != 0 || xp != 0 {
            self.clear_transient_retries();
            self.scratch.last_yield_tick = tick.cx.evidence().tick;
            self.scratch.fishing.progress();
            self.yielded = self.yielded.saturating_add(gained);
            self.retained.yielded = self.yielded;
            self.xp = self.xp.saturating_add(xp);
            self.wait_until = None;
            self.dirty = true;
            self.sync_retained(tick);
        }
    }

    pub(super) fn handle_gather(&mut self, result: GatherResult, tick: &mut NativeTick<'_>) {
        if let Some(timing) = result.timing {
            self.tick_policy = timing.policy;
            self.parked_cycle = Some(timing.cycle);
        }
        self.needs_validate = true;
        if result.gained > 0 || result.xp > 0 {
            self.last_gameplay_tick = tick.cx.evidence().tick;
            self.scratch.last_yield_tick = tick.cx.evidence().tick;
            self.wait_until = None;
        }
        let target = self.target.take();
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "gather-approach clear reason=gather-end end={:?} target={:?}",
            result.end,
            target.as_ref().map(|target| (target.entity, target.tile)),
        );
        self.gather_ended(result.end, target, tick);
        self.dirty = true;
        if self.retained.recovery == RecoveryState::Proving {
            self.proving_runs = self.proving_runs.saturating_add(1);
            if self.proving_runs >= MAX_PROVING_RUNS {
                self.fail(
                    "recovery-no-yield",
                    format!("{MAX_PROVING_RUNS} gather runs without product and XP"),
                );
            }
        }
    }

    fn gather_ended(
        &mut self,
        end: GatherEnd,
        target: Option<TargetPlan>,
        tick: &mut NativeTick<'_>,
    ) {
        match end {
            GatherEnd::Full => {
                self.set_event("inventory full");
            }
            GatherEnd::TargetGone => self.set_event("target gone"),
            GatherEnd::Depleted => {
                self.set_event("resource depleted");
            }
            GatherEnd::Hazard => self.hazard_ended(target, tick),
            GatherEnd::Idle => {
                if let Some(target) = target {
                    self.avoid(
                        target.tile,
                        tick.cx.evidence().tick.saturating_add(IDLE_AVOID_TICKS),
                    );
                }
                self.set_event("target stalled");
            }
            GatherEnd::Refused => {
                if !self.begin_stray_modal(tick) {
                    self.set_event("server refused gather");
                }
                self.needs_validate = true;
            }
        }
    }

    fn hazard_ended(&mut self, target: Option<TargetPlan>, tick: &mut NativeTick<'_>) {
        // Content duration is 60 ticks for mining gas (`macro_event_gas.rs2:15-17`),
        // woodcutting ents (`macro_event_ent.rs2:7,17`), and whirlpools
        // (`macro_event_whirlpool.rs2:7`).
        if let Some(target) = &target {
            self.avoid(target.tile, tick.cx.evidence().tick.saturating_add(60));
        }
        self.hazard_escape = target.map(|target| target.tile);
        self.set_event("hazard observed; cancelling queued gather");
    }

    pub(super) fn handle_drop(&mut self, result: DropResult, tick: &mut NativeTick<'_>) {
        match result.end {
            DropEnd::Cleared if tick.cx.snapshot().stock().pack_full() == Some(true) => {
                self.fail(
                    "inventory-blocked",
                    "full inventory has nothing left to drop",
                );
            }
            DropEnd::Cleared => {
                self.scratch.drop_retries = 0;
                self.scratch.transient_action_retries = 0;
                if self.retained.recovery == RecoveryState::Idle {
                    self.retained.haul_since_death = true;
                    self.sync_retained(tick);
                }
                self.set_event("drop confirmed by empty slots");
            }
            DropEnd::Blocked { remaining } => {
                if self.scratch.drop_retries < MAX_DROP_RETRIES {
                    self.scratch.drop_retries = self.scratch.drop_retries.saturating_add(1);
                    let attempt = self.scratch.drop_retries;
                    api::host_log!(
                        api::hostlog::Category::ScriptLifecycle,
                        api::hostlog::Level::Info,
                        "gatherer-drop-retry attempt={attempt}/{MAX_DROP_RETRIES} remaining={remaining}",
                    );
                    self.needs_validate = true;
                    if !self.begin_stray_modal(tick) {
                        self.set_event("drop did not settle; retrying");
                    }
                } else {
                    self.fail(
                        "inventory-blocked",
                        format!("inventory-blocked: {remaining} product slots remain"),
                    );
                }
            }
        }
        self.dirty = true;
    }
}

fn find_selected_loc<'a>(
    locs: &'a [api::snapshot::LocView],
    selected: &SelectedTarget,
) -> Option<&'a api::snapshot::LocView> {
    locs.iter().find(|loc| {
        selected.plan.entity == api::selected::EntityId::Loc(loc.id)
            && selected.plan.tile == loc.tile
    })
}

fn item_is_greegree(prepared: &Prepared, id: i32) -> bool {
    prepared
        .selected
        .item_by_id(id)
        .and_then(|item| item.category.as_deref())
        == Some("mm_greegree")
}

#[cfg(test)]
#[path = "gather_run_tests.rs"]
mod tests;
