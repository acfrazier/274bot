//! Combat step execution for Quester.
//!
//! Walks to the target area, verifies the target NPC is alive in the scene,
//! and delegates to Neural PvE combat (`"pve"`) by default when compiled with
//! `neural-combat` (unless `neural: false` is set on the step). Falls back
//! seamlessly to deterministic `crate::combat::Combat` if neural policy load
//! fails or `neural: false`, and handles optional loot pickup after the kill.

use super::combat_helpers::{
    chebyshev, current_hitpoints, has_npc_type, infer_combat_style, next_active_prayer_button,
    next_loot_req, npc_morph_types, npc_type_matches, saw_fight_finished_chat,
};
use super::emit::PendingEmit;
use super::exec::latest_chat_seq;
use super::exec_approach::{poll_approach, ApproachGoal, ApproachState};
use super::schema::{resolve_item_id, tile_from_array};
use crate::combat::{
    Allowances, Combat, CombatEnd, CombatRequest, CombatTables, Fallback, IntruderPolicy,
    IntruderRule, Pick, PrayerMode, Style, SwitchPolicy, Target,
};
use crate::interact::InteractReq;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CombatStepPoll {
    Working { in_combat: bool, neural: bool },
    Done,
    Failed(Arc<str>),
}

enum CombatPhase {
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
    CleanupPrayers {
        attempts: u8,
    },
    Loot {
        item_id: i32,
        pre_held: i32,
        start_tick: Option<u64>,
    },
}

const MAX_COMBAT_RETRIES: u8 = 5;
const MAX_LOOT_REKILLS: u8 = 15;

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
    start_chat_seq: Option<i32>,
    timeout_retries: u8,
    loot_rekills: u8,
    pending_failure: Option<Arc<str>>,
    approach: ApproachState,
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
            radius: args.radius.max(0),
            #[cfg(feature = "neural-combat")]
            use_neural: args.use_neural,
            loot_item: args.loot_item,
            kills_left: args.kill_count.max(1),
            budget_ticks: args.budget_ticks.max(50),
            #[cfg(feature = "neural-combat")]
            neural_declined: false,
            pre_kill_held: 0,
            start_chat_seq: None,
            timeout_retries: 0,
            loot_rekills: 0,
            pending_failure: None,
            approach: ApproachState::default(),
            phase: None,
            emit: PendingEmit::new(),
            last_loot_tick: None,
        }
    }

    pub fn is_actively_fighting(&self) -> bool {
        #[cfg(feature = "neural-combat")]
        if matches!(
            self.phase,
            Some(CombatPhase::OfferNeural { .. } | CombatPhase::RunningNeural { .. })
        ) {
            return true;
        }
        matches!(self.phase, Some(CombatPhase::Legacy(_)))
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
                    budget_ticks: self.budget_ticks.max(600),
                    lock_equip_switches: true,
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
                self.pending_failure = Some(Arc::from("player died during quest combat"));
            }
            NeuralOutcome::Flee(_) => {
                self.phase = None;
                if !self.neural_declined {
                    self.neural_declined = true;
                } else {
                    self.pending_failure =
                        Some(Arc::from("neural combat triggered emergency flee"));
                }
            }
            NeuralOutcome::MaxTicks => {
                self.phase = None;
                self.timeout_retries = self.timeout_retries.saturating_add(1);
                if self.timeout_retries >= 4 {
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
        let snap = cx.snapshot();
        if current_hitpoints(&snap) <= 0 {
            return Ok(POLL_IDLE);
        }
        if self.target_already_done_early(&snap, selected)
            || self
                .start_chat_seq
                .is_some_and(|s| saw_fight_finished_chat(&snap, s))
        {
            self.kills_left = self.kills_left.saturating_sub(1);
            return Ok(if self.kills_left == 0 {
                CombatStepPoll::Done
            } else {
                POLL_IDLE
            });
        }
        let goal = ApproachGoal {
            tile: self.tile,
            radius: self.radius.min(4),
            require_reach: true,
            loc_id: None,
        };
        if !poll_approach(&mut self.approach, goal, actions, cx, walk_opts)? {
            return Ok(POLL_IDLE);
        }
        let live_npc = self.find_live_npc(&cx.snapshot());
        if let Some(npc_id) = live_npc {
            return self.engage_npc(npc_id, actions, cx, selected);
        }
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
        self.start_chat_seq = Some(latest_chat_seq(&cx.snapshot()));
        #[cfg(feature = "neural-combat")]
        if self.use_neural && !self.neural_declined {
            let token = NEURAL_TOKENS.fetch_add(1, Ordering::Relaxed);
            self.phase = Some(CombatPhase::OfferNeural { token, npc_id });
            return Ok(POLL_NEURAL);
        }
        let tables = CombatTables::shared_or_build(Arc::clone(selected))
            .map_err(|_| ActionError::Blocked("combat tables unavailable".into()))?;
        let req = Arc::new(self.build_legacy_request(npc_id, &cx.snapshot()));
        let handle = actions.begin::<Combat>((req, tables, PvpGlobals::fail_closed()), cx)?;
        let handle = Box::new(handle);
        if cx.may_continue_this_tick() {
            return self.poll_legacy(handle, actions, cx, selected);
        }
        self.phase = Some(CombatPhase::Legacy(handle));
        Ok(POLL_LEGACY)
    }

    fn poll_active(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &Arc<SelectedGameData>,
    ) -> Result<CombatStepPoll, ActionError> {
        match self.phase.take() {
            #[cfg(feature = "neural-combat")]
            Some(phase @ (CombatPhase::OfferNeural { .. } | CombatPhase::RunningNeural { .. })) => {
                self.phase = Some(phase);
                Ok(POLL_NEURAL)
            }
            Some(CombatPhase::Legacy(handle)) => self.poll_legacy(handle, actions, cx, selected),
            Some(CombatPhase::CleanupPrayers { attempts }) => {
                Ok(self.poll_cleanup_prayers(attempts, actions, cx, selected))
            }
            Some(CombatPhase::Loot {
                item_id,
                pre_held,
                start_tick,
            }) => self.poll_loot(actions, cx, selected, item_id, pre_held, start_tick),
            None => Ok(CombatStepPoll::Done),
        }
    }

    fn finish_early_done(
        &mut self,
        snap: &SnapshotView<'_>,
        selected: &SelectedGameData,
        cleanup_prayers: bool,
    ) -> CombatStepPoll {
        self.timeout_retries = 0;
        self.loot_rekills = 0;
        self.kills_left = self.kills_left.saturating_sub(1);
        if cleanup_prayers && next_active_prayer_button(snap, selected).is_some() {
            self.phase = Some(CombatPhase::CleanupPrayers { attempts: 0 });
            return POLL_IDLE;
        }
        if self.kills_left == 0 {
            CombatStepPoll::Done
        } else {
            POLL_IDLE
        }
    }

    fn poll_legacy(
        &mut self,
        handle: Box<ActionHandle<Combat>>,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &Arc<SelectedGameData>,
    ) -> Result<CombatStepPoll, ActionError> {
        let snap = cx.snapshot();
        if self.target_already_done_early(&snap, selected) {
            actions.cancel(*handle);
            return Ok(self.finish_early_done(&snap, selected, true));
        }
        if self.drifted_off_pinned_tile(&snap) {
            actions.cancel(*handle);
            self.approach.reset();
            return Ok(POLL_IDLE);
        }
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
            Poll::Ready(Ok(report)) => {
                let post = cx.snapshot();
                if self.target_already_done_early(&post, selected) {
                    return Ok(self.finish_early_done(&post, selected, false));
                }
                self.timeout_retries = self.timeout_retries.saturating_add(1);
                self.approach.reset();
                if self.timeout_retries > MAX_COMBAT_RETRIES {
                    Ok(CombatStepPoll::Failed(Arc::from(format!(
                        "combat did not defeat target ({:?})",
                        report.end
                    ))))
                } else {
                    Ok(POLL_IDLE)
                }
            }
            Poll::Ready(Err(err)) => Err(err),
        }
    }

    fn poll_cleanup_prayers(
        &mut self,
        attempts: u8,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
    ) -> CombatStepPoll {
        const MAX_CLEANUP_CLICKS: u8 = 8;
        let snap = cx.snapshot();
        if attempts >= MAX_CLEANUP_CLICKS {
            return if self.kills_left == 0 {
                CombatStepPoll::Done
            } else {
                POLL_IDLE
            };
        }
        if let Some(button_com) = next_active_prayer_button(&snap, selected) {
            if self.emit.send(
                actions,
                cx,
                InteractReq::IfButton {
                    component_id: button_com,
                },
            ) {
                self.phase = Some(CombatPhase::CleanupPrayers {
                    attempts: attempts.saturating_add(1),
                });
            } else {
                self.phase = Some(CombatPhase::CleanupPrayers { attempts });
            }
            return POLL_IDLE;
        }
        if self.kills_left == 0 {
            CombatStepPoll::Done
        } else {
            POLL_IDLE
        }
    }

    fn poll_loot(
        &mut self,
        actions: &mut NativeActions,
        cx: &mut ActionContext<'_>,
        selected: &SelectedGameData,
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
            (
                snapshot.stock().held(item_id).unwrap_or(0),
                next_loot_req(selected, &snapshot, item_id),
            )
        };
        if held > pre_held {
            self.pre_kill_held = held;
            return Ok(self.loot_finished());
        }
        if tick.saturating_sub(started) >= LOOT_WAIT_GAME_TICKS {
            self.loot_rekills = self.loot_rekills.saturating_add(1);
            if self.loot_rekills > MAX_LOOT_REKILLS {
                return Ok(CombatStepPoll::Failed(Arc::from(
                    "required quest loot drop was not obtained",
                )));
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

    fn target_already_done_early(
        &self,
        snapshot: &SnapshotView<'_>,
        selected: &SelectedGameData,
    ) -> bool {
        if self.start_chat_seq.is_some()
            && self.loot_item.is_some()
            && self.current_loot_held(selected, snapshot) > self.pre_kill_held
        {
            return true;
        }
        if let Some(since) = self.start_chat_seq {
            if saw_fight_finished_chat(snapshot, since) {
                return true;
            }
        }
        if let Some(id @ 1290..=1292) = self.npc_id {
            if ((id + 1)..=1293).any(|next| has_npc_type(snapshot, next)) {
                return true;
            }
        }
        false
    }

    fn current_loot_held(&self, selected: &SelectedGameData, snapshot: &SnapshotView<'_>) -> i32 {
        let Some(loot) = self.loot_item.as_deref() else {
            return 0;
        };
        resolve_item_id(selected, loot)
            .and_then(|id| snapshot.stock().held(id))
            .unwrap_or(0)
    }

    fn loot_finished(&mut self) -> CombatStepPoll {
        self.loot_rekills = 0;
        if self.kills_left == 0 {
            CombatStepPoll::Done
        } else {
            POLL_IDLE
        }
    }

    fn drifted_off_pinned_tile(&self, snapshot: &SnapshotView<'_>) -> bool {
        if self.radius != 0 {
            return false;
        }
        let Some(pin) = self.tile else {
            return false;
        };
        snapshot
            .local_player()
            .is_some_and(|player| player.value.player.actor.tile != pin)
    }

    fn pinned_tile_has_sight(&self, snapshot: &SnapshotView<'_>, target: WorldTile) -> bool {
        if self.radius != 0 {
            return true;
        }
        let Some(pin) = self.tile else {
            return true;
        };
        if !matches!(infer_combat_style(snapshot), Style::Ranged | Style::Mage) {
            return true;
        }
        snapshot.approach_sight(target, 1, 1, pin) != Some(false)
    }

    fn find_live_npc(&self, snapshot: &SnapshotView<'_>) -> Option<i32> {
        let npcs = snapshot.npcs()?.value;
        let max_dist = self.radius.max(12);
        for npc in npcs {
            let Some(npc_type) = npc.r#type.and_then(|t| i32::try_from(t).ok()) else {
                continue;
            };
            if self
                .tile
                .is_some_and(|dest| chebyshev(npc.tile, dest) > max_dist)
                || !self.pinned_tile_has_sight(snapshot, npc.tile)
            {
                continue;
            }
            if let Some(want_id) = self.npc_id {
                if npc_type_matches(want_id, npc_type) {
                    return Some(want_id);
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

    fn build_legacy_request(&self, npc_id: i32, snapshot: &SnapshotView<'_>) -> CombatRequest {
        let style = infer_combat_style(snapshot);
        let types: Arc<[i32]> = npc_morph_types(npc_id);
        CombatRequest {
            target: Target::Npc {
                types,
                pick: Pick::Nearest,
                not_targeting_others: false,
            },
            style,
            switch: SwitchPolicy::for_style(style),
            fallback_spells: true,
            budget_ticks: self.budget_ticks.max(600),
            allow: Allowances {
                equipment: false,
                ..Allowances::default()
            },
            fallback: Fallback::Fight,
            prayer_mode: PrayerMode::Hold,
            intruder: IntruderPolicy {
                player: IntruderRule::FightBack,
                npc: IntruderRule::FightBack,
            },
            engage_radius: self.radius.clamp(12, 32) as u8,
            lost_radius: self.radius.clamp(20, 40) as u8,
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
