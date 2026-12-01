use super::oneop::{OneOp, OneOpArgs};
use super::select::TargetPlan;
use super::supply::method_ready;
use crate::interact::InteractReq;
use crate::native::{defer_budget, ActionContext, ActionError, NativeMachine};
use api::gather_methods::{known_rows, GatherCatalog, GatherMethod, TargetClass};
use api::selected::{EntityId, Knowledge};
use std::sync::Arc;
use std::task::Poll;

#[path = "gather_timing.rs"]
mod timing;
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
        if observe_target(snapshot, &args.catalog, &args.target) != Some(TargetObservation::Active)
        {
            return Err(ActionError::Unavailable(
                "gather target is no longer observed at its selected identity".into(),
            ));
        }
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
        let may_tend = machine.args.timing.as_ref().is_none_or(|timing| {
            timing.cycle.allows_stray_tend() && !timing.cycle.has_unresolved_requests()
        });
        if let Some(args) = may_tend.then(|| OneOpArgs::stray_modal(snapshot)).flatten() {
            machine.tend = Some(OneOp::begin(args, cx)?);
        } else if machine
            .args
            .timing
            .as_ref()
            .is_none_or(|timing| timing.cycle.allows_native_begin())
        {
            machine.emit_click(cx)?;
            if let Some(timing) = &mut machine.args.timing {
                let serial = snapshot
                    .local_player()
                    .and_then(|player| player.value.animation_update)
                    .map_or(0, |animation| animation.serial);
                timing
                    .cycle
                    .begin_native(cx.evidence().tick, serial, chat_since);
            }
        } else {
            machine.drive_timing(cx, false)?;
        }
        Ok(machine)
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        if let Some(tend) = &mut self.tend {
            match tend.poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(_)) => {
                    self.tend = None;
                    // Re-select and revalidate after a skill/unlock page.
                    return self.finish(GatherEnd::Refused);
                }
            }
        }
        let snapshot = cx.snapshot();
        let refused = self
            .request_id
            .and_then(|request_id| cx.interaction_receipt(request_id))
            .map(|receipt| {
                self.request_id = None;
                !receipt.accepted
            })
            .unwrap_or(false);

        let (inventory, stats) = match (snapshot.inventory(), snapshot.stats()) {
            (Some(inventory), Some(stats)) => (inventory, stats),
            _ => {
                // An unlock page can arrive before mapzoneexit restores the inventory.
                let may_tend = self.args.timing.as_ref().is_none_or(|timing| {
                    timing.cycle.allows_stray_tend() && !timing.cycle.has_unresolved_requests()
                });
                if may_tend {
                    if let Some(args) = OneOpArgs::stray_modal(snapshot) {
                        self.tend = Some(std::task::ready!(defer_budget(OneOp::begin(args, cx)))?);
                    }
                }
                return Poll::Pending;
            }
        };
        let current_products = product_count(inventory.value, &self.args.target);
        let current_xp = stat_xp(stats.value, self.args.target.skill_stat);
        let previous_gained = self.gained;
        let previous_xp_gain = self.xp_gain;
        self.gained = current_products
            .saturating_sub(self.baseline_products)
            .try_into()
            .unwrap_or(u32::MAX);
        self.xp_gain = current_xp.saturating_sub(self.baseline_xp);
        let progressed = self.gained > previous_gained || self.xp_gain > previous_xp_gain;
        let timed_progress = self.drive_timing(cx, progressed)?;
        if let Some(end) = self.pending_end {
            return self.finish(end);
        }
        let may_tend = self.args.timing.as_ref().is_none_or(|timing| {
            timing.cycle.allows_stray_tend() && !timing.cycle.has_unresolved_requests()
        });
        if may_tend {
            if let Some(args) = OneOpArgs::stray_modal(snapshot) {
                self.tend = Some(std::task::ready!(defer_budget(OneOp::begin(args, cx)))?);
                return Poll::Pending;
            }
        }

        let Some(capacity) = snapshot.inventory_capacity() else {
            return Poll::Pending;
        };
        if inventory.value.len() as i32 >= i32::from(capacity.value) {
            return self.finish(GatherEnd::Full);
        }
        // A live arm owns its Make menu and its content-refusal disposition.
        if self.args.timing.as_ref().is_none_or(|timing| {
            timing.cycle.allows_stray_tend() && !timing.cycle.has_unresolved_requests()
        }) {
            if let Some(reason) = refusal(snapshot, &mut self.chat_since) {
                return self.finish(reason);
            }
        }

        let Some(target_state) = observe_target(snapshot, &self.args.catalog, &self.args.target)
        else {
            return Poll::Pending;
        };
        if target_state != TargetObservation::Active {
            return self.finish(target_state.end());
        }
        // The host refused an unreachable target, or the sent click's approach
        // stopped moving the player: the target cannot be worked from here.
        // End it as stalled so the runner avoids it and selects another,
        // instead of waiting out the quiet-tick bound.
        if self
            .approach_request
            .is_some_and(|request_id| cx.approach_end(request_id).is_some())
        {
            return self.finish(GatherEnd::Idle);
        }
        if refused {
            return self.finish(GatherEnd::Refused);
        }

        let animated = snapshot
            .local_player()
            .is_some_and(|player| player.value.player.actor.animation != -1);
        let tick = cx.evidence().tick;
        if progressed || timed_progress || animated {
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

    fn cancel(&mut self) {}
}

impl GatherRun {
    pub(super) fn timing(&self) -> Option<GatherTiming> {
        self.args.timing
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

fn latest_chat(snapshot: api::snapshot::SnapshotView<'_>) -> Option<i32> {
    snapshot
        .chat_lines(0)
        .and_then(|lines| lines.value.iter().map(|line| line.sequence).max())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TargetObservation {
    Active,
    Depleted,
    Hazard,
    Gone,
}

impl TargetObservation {
    fn end(self) -> GatherEnd {
        match self {
            Self::Active => unreachable!("active targets do not end a gather run"),
            Self::Depleted => GatherEnd::Depleted,
            Self::Hazard => GatherEnd::Hazard,
            Self::Gone => GatherEnd::TargetGone,
        }
    }
}

pub(super) fn observe_target(
    snapshot: api::snapshot::SnapshotView<'_>,
    catalog: &GatherCatalog,
    target: &TargetPlan,
) -> Option<TargetObservation> {
    let locs = snapshot.locs()?;
    let npcs = snapshot.npcs()?;
    let method = catalog.methods().get(usize::from(target.method_index))?;
    Some(classify_target(
        target,
        method,
        locs.value,
        npcs.value,
        catalog.hazard_npcs(),
    ))
}

fn classify_target(
    target: &TargetPlan,
    method: &GatherMethod,
    locs: &[api::snapshot::LocView],
    npcs: &[api::snapshot::NpcView],
    hazard_npcs: &[i32],
) -> TargetObservation {
    match target.entity {
        EntityId::Loc(id) | EntityId::Obj(id) => {
            if locs
                .iter()
                .any(|loc| loc.tile == target.tile && loc.id == id)
            {
                return TargetObservation::Active;
            }
            for loc in locs.iter().filter(|loc| loc.tile == target.tile) {
                if let Some(class) = target_class(method, EntityId::Loc(loc.id)) {
                    match class {
                        TargetClass::Depleted => return TargetObservation::Depleted,
                        TargetClass::Hazard => return TargetObservation::Hazard,
                        TargetClass::Resource | TargetClass::Unclassified => {}
                    }
                }
            }
            if has_hazard_npc(npcs, hazard_npcs, target.tile) {
                TargetObservation::Hazard
            } else {
                TargetObservation::Gone
            }
        }
        EntityId::Npc(type_id) => {
            if target.npc_index >= 0
                && npcs.iter().any(|npc| {
                    npc.index == target.npc_index as usize
                        && npc.r#type.and_then(|id| i32::try_from(id).ok()) == Some(type_id)
                        && npc.network == target.tile
                })
            {
                return TargetObservation::Active;
            }
            for npc in npcs.iter().filter(|npc| npc.network == target.tile) {
                let Some(id) = npc.r#type.and_then(|id| i32::try_from(id).ok()) else {
                    continue;
                };
                if let Some(class) = target_class(method, EntityId::Npc(id)) {
                    match class {
                        TargetClass::Depleted => return TargetObservation::Depleted,
                        TargetClass::Hazard => return TargetObservation::Hazard,
                        TargetClass::Resource | TargetClass::Unclassified => {}
                    }
                }
            }
            if has_hazard_npc(npcs, hazard_npcs, target.tile) {
                TargetObservation::Hazard
            } else {
                TargetObservation::Gone
            }
        }
    }
}

fn target_class(method: &GatherMethod, entity: EntityId) -> Option<TargetClass> {
    known_rows(&method.targets)
        .iter()
        .find(|target| target.entity == entity && matches!(target.respawn, Knowledge::Known(_)))
        .map(|target| target.class)
}

fn has_hazard_npc(
    npcs: &[api::snapshot::NpcView],
    hazard_npcs: &[i32],
    tile: api::snapshot::WorldTile,
) -> bool {
    npcs.iter().any(|npc| {
        npc.network == tile
            && npc
                .r#type
                .and_then(|id| i32::try_from(id).ok())
                .is_some_and(|id| hazard_npcs.contains(&id))
    })
}

fn refusal(snapshot: api::snapshot::SnapshotView<'_>, chat_since: &mut i32) -> Option<GatherEnd> {
    if let Some(modal) = snapshot.main_modal() {
        if modal.value.root >= 0 {
            return Some(GatherEnd::Refused);
        }
    }
    if let Some(modal) = snapshot.chat_modal() {
        if modal.value.root >= 0 {
            return Some(GatherEnd::Refused);
        }
    }
    let lines = snapshot.chat_lines(*chat_since)?;
    let mut newest = *chat_since;
    for line in lines.value.iter() {
        if line.sequence <= *chat_since {
            continue;
        }
        newest = newest.max(line.sequence);
        if contains_any(
            &line.text,
            &[
                "too full",
                "inventory is full",
                "need a higher",
                "not members",
                "can't use",
                "cannot use",
                "need more",
                "no bait",
            ],
        ) {
            *chat_since = newest;
            return Some(GatherEnd::Refused);
        }
    }
    *chat_since = newest;
    None
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| {
        text.as_bytes()
            .windows(needle.len())
            .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
    })
}
