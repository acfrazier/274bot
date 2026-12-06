use super::oneop::{OneOp, OneOpArgs};
use super::select::TargetPlan;
use super::supply::method_ready;
use crate::interact::InteractReq;
use crate::native::{defer_budget, ActionContext, ActionError, NativeMachine};
use api::gather_methods::{known_rows, GatherCatalog, GatherMethod, TargetClass};
use api::selected::EntityId;
use api::snapshot::{ItemView, SnapshotView, StatView};
use std::sync::Arc;
use std::task::Poll;

mod chat;
mod observe;
#[path = "gather_timing.rs"]
mod timing;
use chat::{contains_any, latest_chat, refusal};
use observe::target_class;
pub(super) use observe::{observe_target, TargetObservation};
pub(super) use timing::item_count as timing_item_count;
pub(crate) use timing::GatherTiming;

pub const DEFAULT_STALL_TICKS: u64 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatherEnd {
    Full,
    Depleted,
    Hazard,
    TargetGone,
    Refused,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatherResult {
    pub end: GatherEnd,
    pub gained: u32,
    pub xp: i32,
    pub(crate) timing: Option<GatherTiming>,
}

pub struct GatherRunArgs {
    pub target: TargetPlan,
    pub catalog: Arc<GatherCatalog>,
    pub stall_ticks: u64,
    /// Stage gates are enforced by an enclosing quest Path, not Gatherer.
    pub quest_owned: bool,
    /// Built-in Gatherer timing only. Quest-owned gathering stays at native cadence.
    pub(crate) timing: Option<GatherTiming>,
}

pub struct GatherRun {
    args: GatherRunArgs,
    request_id: Option<u64>,
    last_emit_tick: u64,
    chat_since: i32,
    baseline_products: i32,
    baseline_xp: i32,
    gained: u32,
    xp_gain: i32,
    quiet_ticks: u64,
    last_quiet_tick: u64,
    retried: bool,
    tend: Option<OneOp>,
    previous_logs: i32,
    previous_fletch_xp: i32,
    waiting_target_change: bool,
    pending_end: Option<GatherEnd>,
    /// The latest click's request, kept after its receipt is read so the
    /// approach end can still be matched to it.
    approach_request: Option<u64>,
}

impl NativeMachine for GatherRun {
    type Args = GatherRunArgs;
    type Output = GatherResult;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let snapshot = cx.snapshot();
        admit_target(&args, snapshot)?;
        let Some(inventory) = snapshot.inventory() else {
            return Err(ActionError::Unavailable(
                "gather inventory is not ready".into(),
            ));
        };
        let Some(stats) = snapshot.stats() else {
            return Err(ActionError::Unavailable(
                "gather stats are not ready".into(),
            ));
        };
        let baseline_products = product_count(inventory.value, &args.target);
        let baseline_xp = stat_xp(stats.value, args.target.skill_stat);
        let chat_since = latest_chat(snapshot).unwrap_or(0);
        let previous_logs = args.timing.as_ref().map_or(0, |timing| {
            timing::item_count(inventory.value, timing.kit[1])
        });
        let previous_fletch_xp = stat_xp(stats.value, 9);
        let mut machine = Self {
            args,
            request_id: None,
            last_emit_tick: cx.evidence().tick.wrapping_sub(1),
            chat_since,
            baseline_products,
            baseline_xp,
            gained: 0,
            xp_gain: 0,
            quiet_ticks: 0,
            last_quiet_tick: cx.evidence().tick,
            retried: false,
            tend: None,
            previous_logs,
            previous_fletch_xp,
            pending_end: None,
            waiting_target_change: false,
            approach_request: None,
        };
        machine.start(snapshot, cx)?;
        Ok(machine)
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        if let Some(result) = self.poll_tend(cx) {
            return result;
        }
        let snapshot = cx.snapshot();
        let refused = self.take_receipt(cx);

        let (inventory, stats) = match (snapshot.inventory(), snapshot.stats()) {
            (Some(inventory), Some(stats)) => (inventory, stats),
            _ => return self.await_snapshot(cx, snapshot),
        };
        let progressed = self.advance_counts(inventory.value, stats.value);
        let timed_progress = self.drive_timing(cx, progressed)?;
        if let Some(poll) = self
            .pending_exit(cx, snapshot)
            .or_else(|| self.inventory_exit(snapshot, inventory.value.len()))
            .or_else(|| self.target_exit(cx, snapshot, refused))
        {
            return poll;
        }
        self.stall_poll(cx, snapshot, progressed || timed_progress)
    }

    fn cancel(&mut self) {}
}

impl GatherRun {
    pub(super) fn timing(&self) -> Option<GatherTiming> {
        self.args.timing
    }

    /// Whether a stray modal may be tended now: no native click is in flight.
    fn may_tend(&self) -> bool {
        self.args.timing.as_ref().is_none_or(|timing| {
            timing.cycle.allows_stray_tend() && !timing.cycle.has_unresolved_requests()
        })
    }

    /// The first click of the run: a stray modal's tend, a native begin, or a timed drive.
    fn start(
        &mut self,
        snapshot: SnapshotView<'_>,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let may_tend = self.may_tend();
        if let Some(args) = may_tend.then(|| OneOpArgs::stray_modal(snapshot)).flatten() {
            self.tend = Some(OneOp::begin(args, cx)?);
        } else if self
            .args
            .timing
            .as_ref()
            .is_none_or(|timing| timing.cycle.allows_native_begin())
        {
            self.emit_click(cx)?;
            if let Some(timing) = &mut self.args.timing {
                let serial = snapshot
                    .local_player()
                    .and_then(|player| player.value.animation_update)
                    .map_or(0, |animation| animation.serial);
                timing
                    .cycle
                    .begin_native(cx.evidence().tick, serial, self.chat_since);
            }
        } else {
            self.drive_timing(cx, false)?;
        }
        Ok(())
    }

    /// Advance the stray modal's tend, when one is open; `Some` while it owns the tick.
    fn poll_tend(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Option<Poll<Result<GatherResult, ActionError>>> {
        let tend = self.tend.as_mut()?;
        Some(match tend.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => {
                self.tend = None;
                // Re-select and revalidate after a skill/unlock page.
                self.finish(GatherEnd::Refused)
            }
        })
    }

    /// Read and clear the latest click's receipt; `true` when the host refused it.
    fn take_receipt(&mut self, cx: &mut ActionContext<'_>) -> bool {
        self.request_id
            .and_then(|request_id| cx.interaction_receipt(request_id))
            .map(|receipt| {
                self.request_id = None;
                !receipt.accepted
            })
            .unwrap_or(false)
    }

    /// An unlock page can arrive before mapzoneexit restores the inventory.
    fn await_snapshot(
        &mut self,
        cx: &mut ActionContext<'_>,
        snapshot: SnapshotView<'_>,
    ) -> Poll<Result<GatherResult, ActionError>> {
        if self.may_tend() {
            if let Some(args) = OneOpArgs::stray_modal(snapshot) {
                self.tend = Some(std::task::ready!(defer_budget(OneOp::begin(args, cx)))?);
            }
        }
        Poll::Pending
    }

    /// Fold the current pack and XP into the run's gain; `true` when either grew.
    fn advance_counts(&mut self, items: &[ItemView], stats: &[StatView]) -> bool {
        let current_products = product_count(items, &self.args.target);
        let current_xp = stat_xp(stats, self.args.target.skill_stat);
        let previous_gained = self.gained;
        let previous_xp_gain = self.xp_gain;
        self.gained = current_products
            .saturating_sub(self.baseline_products)
            .try_into()
            .unwrap_or(u32::MAX);
        self.xp_gain = current_xp.saturating_sub(self.baseline_xp);
        self.gained > previous_gained || self.xp_gain > previous_xp_gain
    }

    /// A pending end, or a stray modal that starts its tend: `Some` owns the tick.
    fn pending_exit(
        &mut self,
        cx: &mut ActionContext<'_>,
        snapshot: SnapshotView<'_>,
    ) -> Option<Poll<Result<GatherResult, ActionError>>> {
        if let Some(end) = self.pending_end {
            return Some(self.finish(end));
        }
        if !self.may_tend() {
            return None;
        }
        let args = OneOpArgs::stray_modal(snapshot)?;
        match defer_budget(OneOp::begin(args, cx)) {
            Poll::Pending => Some(Poll::Pending),
            Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
            Poll::Ready(Ok(tend)) => {
                self.tend = Some(tend);
                Some(Poll::Pending)
            }
        }
    }

    /// Inventory capacity, a full pack, and a refusal the modal or chat reports.
    fn inventory_exit(
        &mut self,
        snapshot: SnapshotView<'_>,
        len: usize,
    ) -> Option<Poll<Result<GatherResult, ActionError>>> {
        let Some(capacity) = snapshot.inventory_capacity() else {
            return Some(Poll::Pending);
        };
        if len as i32 >= i32::from(capacity.value) {
            return Some(self.finish(GatherEnd::Full));
        }
        // A live arm owns its Make menu and its content-refusal disposition.
        if self.may_tend() {
            if let Some(reason) = refusal(snapshot, &mut self.chat_since) {
                return Some(self.finish(reason));
            }
        }
        None
    }

    /// The target's observed state, an approach the host ended, and a refused click.
    fn target_exit(
        &mut self,
        cx: &mut ActionContext<'_>,
        snapshot: SnapshotView<'_>,
        refused: bool,
    ) -> Option<Poll<Result<GatherResult, ActionError>>> {
        let Some(target_state) = observe_target(snapshot, &self.args.catalog, &self.args.target)
        else {
            return Some(Poll::Pending);
        };
        if target_state != TargetObservation::Active {
            return Some(self.finish(target_state.end()));
        }
        // The host refused an unreachable target, or the sent click's approach
        // stopped moving the player: the target cannot be worked from here.
        // End it as stalled so the runner avoids it and selects another,
        // instead of waiting out the quiet-tick bound.
        if self
            .approach_request
            .is_some_and(|request_id| cx.approach_end(request_id).is_some())
        {
            return Some(self.finish(GatherEnd::Idle));
        }
        if refused {
            return Some(self.finish(GatherEnd::Refused));
        }
        None
    }

    /// Count quiet ticks toward the stall bound, then retry the click once or end idle.
    fn stall_poll(
        &mut self,
        cx: &mut ActionContext<'_>,
        snapshot: SnapshotView<'_>,
        progressed: bool,
    ) -> Poll<Result<GatherResult, ActionError>> {
        let animated = snapshot
            .local_player()
            .is_some_and(|player| player.value.player.actor.animation != -1);
        let tick = cx.evidence().tick;
        if progressed || animated {
            self.quiet_ticks = 0;
            self.last_quiet_tick = tick;
        } else if self.last_quiet_tick != tick {
            self.quiet_ticks = self.quiet_ticks.saturating_add(1);
            self.last_quiet_tick = tick;
        }
        if self.quiet_ticks < self.args.stall_ticks {
            return Poll::Pending;
        }
        if !self.retried
            && self.args.timing.as_ref().is_none_or(|timing| {
                timing.cycle.allows_native_begin() && !timing.cycle.has_unresolved_requests()
            })
        {
            if cx.evidence().tick > self.last_emit_tick {
                std::task::ready!(defer_budget(self.emit_click(cx)))?;
            }
            self.retried = true;
            self.quiet_ticks = 0;
            return Poll::Pending;
        }
        self.finish(GatherEnd::Idle)
    }

    fn finish(&mut self, end: GatherEnd) -> Poll<Result<GatherResult, ActionError>> {
        if self
            .args
            .timing
            .as_ref()
            .is_some_and(|timing| timing.cycle.has_unresolved_requests())
        {
            // Complete Asked requests while their real ActionHandle owner is live.
            self.pending_end = Some(end);
            return Poll::Pending;
        }
        Poll::Ready(Ok(GatherResult {
            end,
            gained: self.gained,
            xp: self.xp_gain,
            timing: self.args.timing.take(),
        }))
    }
    fn emit_click(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        if cx.evidence().tick == self.last_emit_tick {
            return Ok(());
        }
        let request = click_request(&self.args.target)?;
        let request_id = cx.emit(request)?;
        self.request_id = Some(request_id);
        self.approach_request = Some(request_id);
        self.last_emit_tick = cx.evidence().tick;
        Ok(())
    }
}

/// The admission checks a gather target must pass before the run begins.
fn admit_target(args: &GatherRunArgs, snapshot: SnapshotView<'_>) -> Result<(), ActionError> {
    let Some(method) = args
        .catalog
        .methods()
        .get(usize::from(args.target.method_index))
    else {
        return Err(ActionError::Unavailable(
            "gather method is not in the prepared catalog".into(),
        ));
    };
    if args.quest_owned
        && !method_ready(snapshot, method, true)
            .map_err(|reason| ActionError::Unavailable(reason.into()))?
    {
        return Err(ActionError::Unavailable(
            "gather prerequisites are not observed".into(),
        ));
    }
    if target_class(method, args.target.entity) != Some(TargetClass::Resource) {
        return Err(ActionError::Unavailable(
            "gather target is not a resource".into(),
        ));
    }
    if matches!(args.target.entity, EntityId::Npc(_)) && args.target.npc_index < 0 {
        return Err(ActionError::Unavailable(
            "gather NPC target has no observed instance index".into(),
        ));
    }
    if observe_target(snapshot, &args.catalog, &args.target) != Some(TargetObservation::Active) {
        return Err(ActionError::Unavailable(
            "gather target is no longer observed at its selected identity".into(),
        ));
    }
    Ok(())
}

fn click_request(target: &TargetPlan) -> Result<InteractReq, ActionError> {
    Ok(match target.entity {
        EntityId::Loc(id) => InteractReq::Loc {
            x: target.tile.x,
            z: target.tile.z,
            level: target.tile.level,
            action: target.op.to_string(),
            id: Some(id),
        },
        EntityId::Npc(_) if target.npc_index >= 0 => InteractReq::Npc {
            name: target.alias.to_string(),
            action: target.op.to_string(),
            index: Some(target.npc_index),
        },
        EntityId::Npc(_) => {
            return Err(ActionError::Unavailable(
                "gather NPC target has no observed instance index".into(),
            ));
        }
        EntityId::Obj(id) => InteractReq::Obj {
            x: target.tile.x,
            z: target.tile.z,
            level: target.tile.level,
            id: Some(id),
            name: Some(target.alias.to_string()),
            action: target.op.to_string(),
        },
    })
}

fn product_count(rows: &[api::snapshot::ItemView], target: &TargetPlan) -> i32 {
    rows.iter()
        .filter(|row| target.products[..target.products_len as usize].contains(&row.def.id))
        .map(|row| row.count.max(0))
        .sum()
}

fn stat_xp(rows: &[api::snapshot::StatView], index: i32) -> i32 {
    rows.iter()
        .find(|row| row.index == index)
        .map_or(0, |row| row.xp)
}
