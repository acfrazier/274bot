//! Combat step execution for Quester v2.
//!
//! Walks to the target area, verifies the target NPC is alive in the scene,
//! and delegates to Neural PvE combat (`"pve"`) by default when compiled with
//! `neural-combat` (unless `neural: false` is set on the step). Falls back
//! seamlessly to deterministic `crate::combat::Combat` if neural policy load
//! fails or `neural: false`, and handles optional loot pickup after the kill.

use super::emit::PendingEmit;
use super::exec::walk_near;
use super::exec_approach::is_recoverable_walk_err;
use super::exec_lookup::find_nearest_ground;
use super::schema::{resolve_item_id, tile_from_array};
use crate::combat::{Combat, CombatEnd, CombatRequest, CombatTables, Pick, Target};
use crate::interact::InteractReq;
use crate::native::walk::Walk;
use crate::native::{
    ActionContext, ActionError, ActionHandle, NativeActions, PvpGlobals, WalkOptions,
};
use api::game_data::SelectedGameData;
use api::snapshot::SnapshotView;
use api::WorldTile;
#[cfg(feature = "neural-combat")]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::task::Poll;

#[cfg(feature = "neural-combat")]
static NEURAL_TOKENS: AtomicU64 = AtomicU64::new(0x274B_0000_0001);

#[derive(Debug, Clone)]
pub struct CombatStepArgs {
    pub npc_name: Option<String>,
    pub npc_id: Option<i32>,
    pub tile: Option<[i32; 3]>,
    pub radius: i32,
    pub use_neural: bool,
    pub loot_item: Option<String>,
    pub kill_count: u32,
    pub budget_ticks: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatStepPoll {
    Working { in_combat: bool, neural: bool },
    Done,
    Failed(&'static str),
}

enum CombatPhase {
    Approach(ActionHandle<Walk>),
    #[cfg(feature = "neural-combat")]
    OfferNeural {
        token: u64,
        npc_id: i32,
    },
    #[cfg(feature = "neural-combat")]
    RunningNeural {
        token: u64,
    },
    Legacy(Box<ActionHandle<Combat>>),
    Loot {
        item_id: i32,
        pre_held: i32,
        start_tick: Option<u64>,
    },
}

const MAX_COMBAT_RETRIES: u8 = 5;
const MAX_LOOT_REKILLS: u8 = 3;

pub struct CombatStepRunner {
    npc_name: Option<String>,
    npc_id: Option<i32>,
    tile: Option<WorldTile>,
    radius: i32,
    #[cfg(feature = "neural-combat")]
    use_neural: bool,
    loot_item: Option<String>,
    kills_left: u32,
    budget_ticks: u16,
    #[cfg(feature = "neural-combat")]
    neural_declined: bool,
    pre_kill_held: i32,
    timeout_retries: u8,
    loot_rekills: u8,
    pending_failure: Option<&'static str>,
    phase: Option<CombatPhase>,
    emit: PendingEmit,
    last_loot_tick: Option<u64>,
}

impl CombatStepRunner {
    pub fn new(args: CombatStepArgs) -> Self {
        Self {
            npc_name: args.npc_name,
            npc_id: args.npc_id,
            tile: args.tile.map(tile_from_array),
            radius: args.radius.max(1),
            #[cfg(feature = "neural-combat")]
            use_neural: args.use_neural,
            loot_item: args.loot_item,
            kills_left: args.kill_count.max(1),
            budget_ticks: args.budget_ticks.max(50),
            #[cfg(feature = "neural-combat")]
            neural_declined: false,
            pre_kill_held: 0,
            timeout_retries: 0,
            loot_rekills: 0,
            pending_failure: None,
            phase: None,
            emit: PendingEmit::new(),
            last_loot_tick: None,
        }
    }

    #[cfg(feature = "neural-combat")]
    pub fn neural_token(&self) -> Option<u64> {
        match self.phase {
            Some(CombatPhase::RunningNeural { token }) => Some(token),
            _ => None,
        }
    }

    #[cfg(feature = "neural-combat")]
    pub fn neural_offer(&self) -> Option<crate::neural_combat::NativeCombatNeuralOffer> {
        match self.phase {
            Some(CombatPhase::OfferNeural { token, npc_id }) => {
                Some(crate::neural_combat::NativeCombatNeuralOffer {
                    token,
                    target_npc_id: npc_id,
                    budget_ticks: self.budget_ticks,
                })
            }
            _ => None,
        }
    }

    #[cfg(feature = "neural-combat")]
    pub fn begin_neural(&mut self, token: u64) -> bool {
        match self.phase {
            Some(CombatPhase::OfferNeural { token: live, .. }) if live == token => {
                self.phase = Some(CombatPhase::RunningNeural { token });
                true
            }
            _ => false,
        }
    }

    #[cfg(feature = "neural-combat")]
    pub fn decline_neural(&mut self, token: u64) {
        if matches!(
            self.phase,
            Some(CombatPhase::OfferNeural { token: live, .. }) if live == token
        ) {
            self.neural_declined = true;
            self.phase = None;
        }
    }

    #[cfg(feature = "neural-combat")]
    pub fn finish_neural(
        &mut self,
        token: u64,
        outcome: crate::neural_combat::NeuralOutcome,
        selected: &SelectedGameData,
    ) -> bool {
        use crate::neural_combat::NeuralOutcome;
        if !matches!(
            self.phase,
            Some(CombatPhase::RunningNeural { token: live }) if live == token
        ) {
            return false;
        }
        match outcome {
            NeuralOutcome::TargetNpcDead => {
                self.timeout_retries = 0;
                self.on_kill_complete(selected);
            }
            NeuralOutcome::Failed => {
                self.neural_declined = true;
                self.phase = None;
            }
            NeuralOutcome::PlayerDead => {
                self.phase = None;
                self.pending_failure = Some("player died during quest combat");
            }
            NeuralOutcome::Flee(_) => {
                self.phase = None;
                self.pending_failure = Some("neural combat triggered emergency flee");
            }
            NeuralOutcome::MaxTicks => {
                self.phase = None;
                self.timeout_retries = self.timeout_retries.saturating_add(1);
                if self.timeout_retries >= 2 {
                    self.neural_declined = true;
                    self.timeout_retries = 0;
                }
            }
            NeuralOutcome::Stopped | NeuralOutcome::LoggedOut => {
                self.phase = None;
            }
        }
        true
    }

    fn on_kill_complete(&mut self, selected: &SelectedGameData) {
        self.kills_left = self.kills_left.saturating_sub(1);
        if let Some(loot) = self.loot_item.as_deref() {
            if let Some(item_id) = resolve_item_id(selected, loot) {
                self.phase = Some(CombatPhase::Loot {
                    item_id,
                    pre_held: self.pre_kill_held,
                    start_tick: None,
                });
                return;
            }
        }
        self.phase = None;
    }

    pub fn poll(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &Arc<SelectedGameData>,
        walk_opts: WalkOptions,
    ) -> Result<CombatStepPoll, ActionError> {
        if self.emit.busy() {
            self.emit.poll(actions, cx);
            return Ok(POLL_IDLE);
        }
        if let Some(reason) = self.pending_failure.take() {
            return Ok(CombatStepPoll::Failed(reason));
        }
        if self.kills_left == 0 && self.phase.is_none() {
            return Ok(CombatStepPoll::Done);
        }
        if self.phase.is_none() {
            return self.start_phase(actions, cx, selected, walk_opts);
        }
        self.poll_active(actions, cx, selected)
    }

    fn start_phase(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &Arc<SelectedGameData>,
        walk_opts: WalkOptions,
    ) -> Result<CombatStepPoll, ActionError> {
        let (live_npc, here, alive) = {
            let snapshot = cx.snapshot();
            (
                self.find_live_npc(&snapshot),
                snapshot.here().map(|o| o.value),
                current_hitpoints(&snapshot) > 0,
            )
        };
        if !alive {
            return Ok(POLL_IDLE);
        }
        if let Some(npc_id) = live_npc {
            return self.engage_npc(npc_id, actions, cx, selected);
        }
        let Some(dest) = self.tile else {
            return Ok(POLL_IDLE);
        };
        let approach_radius = self.radius.min(4);
        if here.is_some_and(|h| chebyshev(h, dest) <= approach_radius) {
            return Ok(POLL_IDLE);
        }
        let req = walk_near(dest, approach_radius, walk_opts, cx.evidence());
        let handle = actions.begin::<Walk>(req, cx)?;
        self.phase = Some(CombatPhase::Approach(handle));
        Ok(POLL_IDLE)
    }

    fn engage_npc(
        &mut self,
        npc_id: i32,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &Arc<SelectedGameData>,
    ) -> Result<CombatStepPoll, ActionError> {
        self.pre_kill_held = self.current_loot_held(selected, &cx.snapshot());
        #[cfg(feature = "neural-combat")]
        if self.use_neural && !self.neural_declined {
            let token = NEURAL_TOKENS.fetch_add(1, Ordering::Relaxed);
            self.phase = Some(CombatPhase::OfferNeural { token, npc_id });
            return Ok(POLL_NEURAL);
        }
        let tables = CombatTables::build(Arc::clone(selected))
            .map_err(|_| ActionError::Blocked("combat tables unavailable".into()))?;
        let req = Arc::new(self.build_legacy_request(npc_id));
        let handle = actions.begin::<Combat>((req, tables, PvpGlobals::fail_closed()), cx)?;
        self.phase = Some(CombatPhase::Legacy(Box::new(handle)));
        Ok(POLL_LEGACY)
    }

    fn poll_active(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &Arc<SelectedGameData>,
    ) -> Result<CombatStepPoll, ActionError> {
        match self.phase.take() {
            Some(CombatPhase::Approach(handle)) => self.poll_approach(handle, actions, cx),
            #[cfg(feature = "neural-combat")]
            Some(phase @ (CombatPhase::OfferNeural { .. } | CombatPhase::RunningNeural { .. })) => {
                self.phase = Some(phase);
                Ok(POLL_NEURAL)
            }
            Some(CombatPhase::Legacy(handle)) => self.poll_legacy(handle, actions, cx, selected),
            Some(CombatPhase::Loot {
                item_id,
                pre_held,
                start_tick,
            }) => self.poll_loot(actions, cx, item_id, pre_held, start_tick),
            None => Ok(CombatStepPoll::Done),
        }
    }

    fn poll_approach(
        &mut self,
        handle: ActionHandle<Walk>,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
    ) -> Result<CombatStepPoll, ActionError> {
        match actions.poll(&handle, cx) {
            Poll::Pending => {
                self.phase = Some(CombatPhase::Approach(handle));
                Ok(POLL_IDLE)
            }
            Poll::Ready(Ok(_)) => Ok(POLL_IDLE),
            Poll::Ready(Err(err)) if is_recoverable_walk_err(&err) => Ok(POLL_IDLE),
            Poll::Ready(Err(err)) => Err(err),
        }
    }

    fn poll_legacy(
        &mut self,
        handle: Box<ActionHandle<Combat>>,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &Arc<SelectedGameData>,
    ) -> Result<CombatStepPoll, ActionError> {
        match actions.poll(&handle, cx) {
            Poll::Pending => {
                self.phase = Some(CombatPhase::Legacy(handle));
                Ok(POLL_LEGACY)
            }
            Poll::Ready(Ok(report)) if report.end == CombatEnd::Killed => {
                self.timeout_retries = 0;
                self.on_kill_complete(selected);
                Ok(if self.kills_left == 0 && self.phase.is_none() {
                    CombatStepPoll::Done
                } else {
                    POLL_IDLE
                })
            }
            Poll::Ready(Ok(_)) => {
                self.timeout_retries = self.timeout_retries.saturating_add(1);
                if self.timeout_retries > MAX_COMBAT_RETRIES {
                    Ok(CombatStepPoll::Failed("combat did not defeat target"))
                } else {
                    Ok(POLL_IDLE)
                }
            }
            Poll::Ready(Err(err)) => Err(err),
        }
    }

    fn poll_loot(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        item_id: i32,
        pre_held: i32,
        start_tick: Option<u64>,
    ) -> Result<CombatStepPoll, ActionError> {
        const LOOT_WAIT_GAME_TICKS: u64 = 25;
        let tick = cx.evidence().tick;
        let started = start_tick.unwrap_or(tick);
        if self.emit.busy() {
            self.emit.poll(actions, cx);
            self.phase = Some(CombatPhase::Loot {
                item_id,
                pre_held,
                start_tick: Some(started),
            });
            return Ok(POLL_IDLE);
        }
        let (held, req) = {
            let snapshot = cx.snapshot();
            let held = snapshot.stock().held(item_id).unwrap_or(0);
            let req = find_ground_take_req(&snapshot, item_id);
            (held, req)
        };
        if held > pre_held {
            return Ok(self.loot_finished());
        }
        if tick.saturating_sub(started) >= LOOT_WAIT_GAME_TICKS {
            self.loot_rekills = self.loot_rekills.saturating_add(1);
            if self.loot_rekills > MAX_LOOT_REKILLS {
                return Ok(CombatStepPoll::Failed(
                    "required quest loot drop was not obtained",
                ));
            }
            self.kills_left = self.kills_left.saturating_add(1);
            return Ok(POLL_IDLE);
        }
        if let Some(req) = req {
            if self.last_loot_tick != Some(tick) && self.emit.send(actions, cx, req) {
                self.last_loot_tick = Some(tick);
            }
        }
        self.phase = Some(CombatPhase::Loot {
            item_id,
            pre_held,
            start_tick: Some(started),
        });
        Ok(POLL_IDLE)
    }

    fn current_loot_held(&self, selected: &SelectedGameData, snapshot: &SnapshotView<'_>) -> i32 {
        let Some(loot) = self.loot_item.as_deref() else {
            return 0;
        };
        resolve_item_id(selected, loot)
            .and_then(|id| snapshot.stock().held(id))
            .unwrap_or(0)
    }

    fn loot_finished(&self) -> CombatStepPoll {
        if self.kills_left == 0 {
            CombatStepPoll::Done
        } else {
            POLL_IDLE
        }
    }

    fn find_live_npc(&self, snapshot: &SnapshotView<'_>) -> Option<i32> {
        let npcs = snapshot.npcs()?.value;
        for npc in npcs {
            let Some(npc_type) = npc.r#type.and_then(|t| i32::try_from(t).ok()) else {
                continue;
            };
            if let Some(want_id) = self.npc_id {
                if npc_type == want_id {
                    return Some(npc_type);
                }
                continue;
            }
            if let Some(want_name) = self.npc_name.as_deref() {
                if npc
                    .name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(want_name))
                {
                    return Some(npc_type);
                }
            }
        }
        None
    }

    fn build_legacy_request(&self, npc_id: i32) -> CombatRequest {
        CombatRequest {
            target: Target::Npc {
                types: Arc::from([npc_id]),
                pick: Pick::Nearest,
                not_targeting_others: false,
            },
            budget_ticks: self.budget_ticks,
            ..CombatRequest::default()
        }
    }
}

const POLL_IDLE: CombatStepPoll = CombatStepPoll::Working {
    in_combat: false,
    neural: false,
};
const POLL_LEGACY: CombatStepPoll = CombatStepPoll::Working {
    in_combat: true,
    neural: false,
};
#[cfg(feature = "neural-combat")]
const POLL_NEURAL: CombatStepPoll = CombatStepPoll::Working {
    in_combat: true,
    neural: true,
};

fn chebyshev(a: WorldTile, b: WorldTile) -> i32 {
    if a.level != b.level {
        i32::MAX
    } else {
        (a.x - b.x).abs().max((a.z - b.z).abs())
    }
}

fn current_hitpoints(snapshot: &SnapshotView<'_>) -> i32 {
    let Some(stats) = snapshot.stats() else {
        return 1;
    };
    stats
        .value
        .iter()
        .find(|r| r.index == 3)
        .map_or(1, |r| r.effective)
}

fn find_ground_take_req(snapshot: &SnapshotView<'_>, item_id: i32) -> Option<InteractReq> {
    let ground = find_nearest_ground(snapshot, None, Some(item_id), None, None)?;
    Some(InteractReq::Obj {
        x: ground.tile.x,
        z: ground.tile.z,
        level: ground.tile.level,
        name: ground.def.name.clone(),
        action: "Take".to_owned(),
        id: Some(ground.def.id),
    })
}
