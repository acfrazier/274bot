//! Loot collection after a kill: the ground rows a combat step takes, and the settle of each take.
use super::super::super::compile::{StepContext, StepOutcome};
use super::super::reach::{self, ReachArgs, ReachKind};
use super::*;
use api::selected::Truth;
use std::task::Poll;

pub(super) enum LootStart {
    Waiting,
    Started,
    Complete,
}

struct LootWait {
    deadline_expired: bool,
    drop_landed: bool,
}
/// Waiting for the loot evidence; once the wait expires the missing evidence is a failure.
fn loot_waiting(wait_expired: bool) -> Result<LootStart, ActionError> {
    if wait_expired {
        Err(ActionError::NeedsEvidence(Arc::from([])))
    } else {
        Ok(LootStart::Waiting)
    }
}

/// The ground rows exactly on `tile`: `npc_death` drops on the dead NPC's own coordinate, so an
/// adjacent tile's drop from a third party is not ours.
fn ground_count_on(
    snapshot: &api::snapshot::SnapshotView<'_>,
    tile: api::WorldTile,
) -> Option<usize> {
    let rows = snapshot.ground_items()?;
    Some(
        rows.value
            .iter()
            .filter(|row| tile_distance(row.tile, tile) <= 1)
            .count(),
    )
}

impl CombatRun {
    /// Begins the loot pass of a kill: each row has until `LOOT_ITEM_WAIT_TICKS` to appear, or
    /// ends early once a fresh death drop lands on the kill tile without the wanted item.
    pub(super) fn enter_loot(
        &mut self,
        cx: &StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.phase = Phase::Loot;
        self.loot_index = 0;
        self.loot_wait_deadline = Some(
            cx.tick
                .cx
                .evidence()
                .tick
                .saturating_add(LOOT_ITEM_WAIT_TICKS),
        );
        let snapshot = cx.tick.cx.snapshot();
        self.loot_drop_baseline = match self.last_target_tile {
            Some(tile) => ground_count_on(&snapshot, tile).map(|count| (tile, count)),
            None => None,
        };
        self.loot_missing_this_kill = false;
        self.loot_retake_tick = None;
        Poll::Pending
    }

    fn drop_landed(&self, snapshot: &api::snapshot::SnapshotView<'_>) -> bool {
        let Some((tile, before)) = self.loot_drop_baseline else {
            return false;
        };
        ground_count_on(snapshot, tile).is_some_and(|now| now > before)
    }

    pub(super) fn begin_loot(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<LootStart, ActionError> {
        if self.loot.is_empty() {
            return Ok(LootStart::Complete);
        }
        let snapshot = cx.tick.cx.snapshot();
        let tick = cx.tick.cx.evidence().tick;
        let wait = LootWait {
            deadline_expired: self
                .loot_wait_deadline
                .is_some_and(|deadline| tick > deadline),
            drop_landed: self.drop_landed(&snapshot),
        };
        let Some(inventory) = snapshot.inventory() else {
            return loot_waiting(wait.deadline_expired);
        };
        let radius = reach::ground_area(self.request.stand, i32::from(self.request.lost_radius))
            .radius
            .max(reach::PROBE_RADIUS);
        let area = reach::Area::new(self.request.stand, radius);
        let loot = Arc::clone(&self.loot);
        while let Some(item) = loot.get(self.loot_index) {
            let held = inventory
                .value
                .iter()
                .filter(|row| row.def.id == item.id)
                .map(|row| i64::from(row.count))
                .sum::<i64>();
            if held >= i64::from(item.qty) {
                self.skip_loot_row();
                continue;
            }
            if let Some(started) = self.begin_loot_row(cx, item, area, radius, &wait) {
                return started;
            }
        }
        Ok(LootStart::Complete)
    }

    /// Starts the take of one loot row. `None` moves on to the next row.
    fn begin_loot_row(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        item: &LootItem,
        area: reach::Area,
        radius: i32,
        wait: &LootWait,
    ) -> Option<Result<LootStart, ActionError>> {
        let target_tile = match self.ground_loot_tile(cx, item, area) {
            Some(Some(tile)) => tile,
            Some(None) if wait.deadline_expired || wait.drop_landed => {
                self.loot_missing_this_kill = true;
                self.skip_loot_row();
                return None;
            }
            Some(None) => return Some(Ok(LootStart::Waiting)),
            None => return Some(loot_waiting(wait.deadline_expired)),
        };
        Some(self.take_ground_item(cx, item, radius, target_tile))
    }

    pub(super) fn take_ground_item(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        item: &LootItem,
        radius: i32,
        target_tile: api::WorldTile,
    ) -> Result<LootStart, ActionError> {
        let handle = cx.tick.actions.begin::<Reach>(
            ReachArgs {
                kind: ReachKind::Ground {
                    id: item.id,
                    obj: Arc::clone(&item.name),
                },
                op: Arc::from("Take"),
                anchor: self.request.stand,
                radius,
                wait_if_missing: false,
                target_tile: Some(target_tile),
                reachable_only: false,
                approach: Default::default(),
            },
            &mut cx.tick.cx,
        )?;
        self.action = Some(Action::Loot(handle));
        Ok(LootStart::Started)
    }

    /// Moves the loot pass to its next row and clears that row's retake mark.
    pub(super) fn skip_loot_row(&mut self) {
        self.loot_index += 1;
        self.loot_retake_tick = None;
    }

    pub(super) fn ground_loot_tile(
        &self,
        cx: &StepContext<'_, '_>,
        item: &LootItem,
        area: reach::Area,
    ) -> Option<Option<api::WorldTile>> {
        cx.tick.cx.snapshot().ground_items()?;
        Some(
            reach::choose_ground(&cx.tick.cx, item.id, None, area, &reach::Avoid::default())
                .any()
                .map(|choice| choice.tile),
        )
    }

    pub(super) fn next_loot_or_reengage(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        match std::task::ready!(crate::native::defer_budget(self.begin_loot(cx))) {
            Ok(LootStart::Waiting | LootStart::Started) => Poll::Pending,
            Ok(LootStart::Complete) => self.after_loot_complete(cx),
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    /// Decide whether a settled loot pass completed the step or may re-engage.
    pub(super) fn after_loot_complete(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        let should_stop = self.should_stop(cx);
        let missing_required_loot = !should_stop
            && self.until_drop.is_none()
            && self.loot_missing_this_kill
            && self
                .until
                .as_ref()
                .is_some_and(|predicate| self.evaluate_predicate(predicate, cx) == Truth::False);
        self.loot_wait_deadline = None;
        self.loot_drop_baseline = None;
        self.loot_missing_this_kill = false;
        if should_stop {
            return self.finish(cx);
        }
        if let Some(until_drop) = &self.until_drop {
            if self.kills >= until_drop.max_kills {
                return Poll::Ready(Err(ActionError::Blocked(Arc::clone(&until_drop.stop))));
            }
            return self.rebegin_combat(cx, false);
        }
        if missing_required_loot {
            if self.kills >= DROP_LOOP_KILL_BUDGET {
                return self.drop_loop_budget_failure();
            }
            return self.rebegin_combat(cx, false);
        }
        if self.until.is_none() && self.win.is_none() {
            self.finish(cx)
        } else {
            self.rebegin_combat(cx, false)
        }
    }

    pub(super) fn drop_loop_budget_failure(&self) -> Poll<Result<StepOutcome, ActionError>> {
        let detail = self.last_report.as_ref().map_or_else(
            || {
                format!(
                    "required combat loot was not acquired within {DROP_LOOP_KILL_BUDGET} kills"
                )
            },
            |report| {
                format!(
                    "required combat loot was not acquired within {DROP_LOOP_KILL_BUDGET} kills; last report: {report:?}"
                )
            },
        );
        Poll::Ready(Err(ActionError::Failed(Arc::from(detail))))
    }

    /// A settled Take: `taken` is false for a stale or absent drop, which is not evidence for
    /// another click.
    pub(super) fn settle_loot_taken(
        &mut self,
        taken: bool,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        self.skip_loot_row();
        if !taken {
            self.loot_missing_this_kill = true;
        }
        self.next_loot_or_reengage(cx)
    }

    /// An unrouteable loot row counts as missed when this step still
    /// needs loot; optional drops remain non-blocking.
    pub(super) fn loot_row_missed(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.action = None;
        self.skip_loot_row();
        self.loot_missing_this_kill = true;
        self.next_loot_or_reengage(cx)
    }

    /// A rebuilt scene cancelled the queued ground Take: the same row is retaken once, then it
    /// counts as missed.
    pub(super) fn loot_row_stale(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        // A rebuilt scene cancels the queued ground Take before the
        // item op runs, but the item stays on the floor: a rebuild
        // only rewrites the player's build area (`BuildArea.ts:57-91`),
        // the op removes the object when it takes it
        // (`ObjOps.ts:137-164`, `pickup.rs2:15`), and a click inside
        // origin ± 52 is still accepted (`OpObjHandler.ts:19-28`).
        // Re-address the same item once, on the next observed tick so
        // the new Take binds the new scene; a second cancel for that
        // item is missed loot like an unreachable drop.
        self.action = None;
        if self.loot_retake_tick.is_some() {
            self.loot_retake_tick = None;
            self.loot_index += 1;
            self.loot_missing_this_kill = true;
            self.next_loot_or_reengage(cx)
        } else {
            self.loot_retake_tick = Some(cx.tick.cx.evidence().tick);
            Poll::Pending
        }
    }
}
