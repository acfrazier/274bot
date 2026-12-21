//! Per-bot pure-Rust `NeuralCombatDriver` owning only a `1 KB` recurrent [`GruState`] (`[f32; 256]`)
//! and pre-allocated [`GruScratch`] over a shared [`NeuralPolicyHandle`].

use std::sync::Arc;

use api::snapshot::GameSnapshot;
use client_adapter::Client;
use nav_planner::world::NavWorld;
use script::combat::tables::PotionKind;
use script::combat::CombatTables;
use script::neural_combat::{
    NeuralCombatConfig, NeuralCombatStopReason, NeuralRipcord, NeuralRipcordReason,
};

use crate::friendly::FriendlySet;
use crate::lockstep_gym::{
    compute_action_mask_with_scope, decode_and_dispatch_action_with_target,
    encode_obs_v3_with_target, potion_doses_of, sanitize_pvp_duel_mask_v3,
    snapshot_wilderness_level, ActionDispatchCtx, ActionDispatchReport, ActionSampling,
    CombatMaskScope, GruScratch, GruState, GymAction, ObsEncodeInput, SlotCooldowns, Xorshift64,
};

use super::{NeuralCombatError, NeuralPolicyCache, NeuralPolicyHandle};

/// Outcome of one per-tick [`NeuralCombatDriver::step`] evaluation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NeuralCombatStepOutcome {
    /// Policy evaluated `Obs2196` and dispatched `action` into the live `Client`.
    Stepped {
        /// 1-based tick count dispatched by this driver since start/reset.
        tick: u32,
        /// Selected 5-head `MultiDiscrete([18, 5, 7, 5, 16])` action.
        action: GymAction,
        /// Critic scalar state-value estimate $V(s_t)$.
        value: f32,
        /// Outbound `USER_EVENT` dispatch summary.
        report: ActionDispatchReport,
    },
    /// Session reached a terminal stop condition and emitted no game actions.
    Stopped(NeuralCombatStopReason),
}

/// Per-slot recurrent neural combat driver (`0` steady-state heap allocations per tick).
pub struct NeuralCombatDriver {
    handle: NeuralPolicyHandle,
    config: NeuralCombatConfig,
    state: GruState,
    scratch: GruScratch,
    cooldowns: SlotCooldowns,
    world: Option<Arc<NavWorld>>,
    ticks_elapsed: u32,
    last_snapshot_tick: Option<u32>,
    target_npc_seen_alive: bool,
    target_npc_low_hp_seen: bool,
    engaged_npc_index: Option<usize>,
    stopped: Option<NeuralCombatStopReason>,
    last_action: Option<GymAction>,
    last_value: Option<f32>,
}

impl NeuralCombatDriver {
    /// Construct a driver over an already-loaded [`NeuralPolicyHandle`] with zeroed hidden state.
    pub fn new(handle: NeuralPolicyHandle, config: NeuralCombatConfig) -> Self {
        let state = handle.policy().new_state();
        let scratch = handle.policy().new_scratch();
        Self {
            handle,
            config,
            state,
            scratch,
            cooldowns: SlotCooldowns::default(),
            world: None,
            ticks_elapsed: 0,
            last_snapshot_tick: None,
            target_npc_seen_alive: false,
            target_npc_low_hp_seen: false,
            engaged_npc_index: None,
            stopped: None,
            last_action: None,
            last_value: None,
        }
    }

    /// Load (or reuse cached) `config.policy_path` from `cache` and construct a fresh driver.
    pub fn from_cache(
        cache: &NeuralPolicyCache,
        config: NeuralCombatConfig,
    ) -> Result<Self, NeuralCombatError> {
        let handle = cache.load_file(&config.policy_path)?;
        Ok(Self::new(handle, config))
    }

    /// Attach an optional [`NavWorld`] for exact Wilderness level lookup and `a_move == 17` retreat steps.
    pub fn with_nav_world(mut self, world: Option<Arc<NavWorld>>) -> Self {
        self.world = world;
        self
    }

    /// Reset the GRU hidden state `h_t = 0`, cooldown tracker, and stop latches in place (`0` allocs).
    pub fn reset(&mut self) {
        self.state.reset();
        self.cooldowns = SlotCooldowns::default();
        self.ticks_elapsed = 0;
        self.last_snapshot_tick = None;
        self.target_npc_seen_alive = false;
        self.target_npc_low_hp_seen = false;
        self.engaged_npc_index = None;
        self.stopped = None;
        self.last_action = None;
        self.last_value = None;
    }

    /// Explicitly stop this driver (`ExplicitStop` unless an earlier stop reason already latched).
    pub fn stop(&mut self) -> NeuralCombatStopReason {
        *self
            .stopped
            .get_or_insert(NeuralCombatStopReason::ExplicitStop)
    }

    /// Borrow the shared [`NeuralPolicyHandle`].
    pub const fn policy_handle(&self) -> &NeuralPolicyHandle {
        &self.handle
    }

    /// Current recurrent GRU hidden state vector $h_t$.
    pub fn hidden_state(&self) -> &[f32] {
        self.state.as_slice()
    }

    /// Active session configuration.
    pub const fn config(&self) -> &NeuralCombatConfig {
        &self.config
    }

    /// Number of ticks dispatched since start or last [`Self::reset`].
    pub const fn ticks_elapsed(&self) -> u32 {
        self.ticks_elapsed
    }

    /// Terminal stop reason if this session has finished.
    pub const fn stop_reason(&self) -> Option<NeuralCombatStopReason> {
        self.stopped
    }

    /// Most recently dispatched 5-head action.
    pub const fn last_action(&self) -> Option<GymAction> {
        self.last_action
    }

    /// Most recent critic value estimate $V(s_t)$.
    pub const fn last_value(&self) -> Option<f32> {
        self.last_value
    }

    /// Evaluate one 600ms game tick: check stop conditions, encode [` crate::lockstep_gym::Obs2196`]
    /// and 51-bit legality mask (with [`FriendlySet`] hard lockout), run `GruPolicy::eval_and_sample`,
    /// and dispatch the 5-head joint action into `client` (`0` steady-state heap allocations).
    pub fn step(
        &mut self,
        client: &mut Client,
        snapshot: &GameSnapshot,
        tables: &CombatTables,
        friendly: Option<&FriendlySet>,
        rng: &mut Xorshift64,
    ) -> Result<NeuralCombatStepOutcome, NeuralCombatError> {
        if let Some(reason) = self.evaluate_stop_conditions(snapshot, tables) {
            self.stopped = Some(reason);
            return Ok(NeuralCombatStepOutcome::Stopped(reason));
        }
        self.observe_cooldowns_for_tick(snapshot, tables);
        let wild = snapshot_wilderness_level(self.world.as_deref(), snapshot);
        let target_npc_id = self.config.stop_on_npc_dead;
        let obs = encode_obs_v3_with_target(
            ObsEncodeInput {
                snapshot,
                client,
                tables,
                cooldowns: &self.cooldowns,
                wilderness_level: wild,
                friendly,
            },
            target_npc_id,
        );
        let mut mask = compute_action_mask_with_scope(
            snapshot,
            tables,
            &self.cooldowns,
            wild,
            CombatMaskScope {
                friendly,
                target_npc_id,
            },
        );
        self.sanitize_step_mask(wild, &obs, tables, &mut mask);
        let sampling = ActionSampling::from_config(self.config.stochastic, self.config.temperature);
        let (eval, mut action) = self.handle.policy().eval_and_sample_v3(
            &obs,
            &mask,
            (&mut self.state, &mut self.scratch),
            (sampling, rng),
        );
        self.apply_post_policy_guards(wild, snapshot, tables, &mask, &mut action);
        // Match lockstep_gym/driver.rs:497,557: observe at tick t, then advance to t + 1
        // right before stamping outgoing action cooldowns.
        self.cooldowns.episode_tick = self.cooldowns.episode_tick.wrapping_add(1);
        let report = decode_and_dispatch_action_with_target(
            action,
            ActionDispatchCtx {
                client,
                snapshot,
                tables,
                cooldowns: &mut self.cooldowns,
                wilderness_level: wild,
                world: self.world.as_deref(),
                retreat_anchor: None,
                friendly,
            },
            target_npc_id,
        )?;
        self.ticks_elapsed = self.ticks_elapsed.saturating_add(1);
        self.last_action = Some(action);
        self.last_value = Some(eval.value);
        Ok(NeuralCombatStepOutcome::Stepped {
            tick: self.ticks_elapsed,
            action,
            value: eval.value,
            report,
        })
    }

    fn sanitize_step_mask(
        &self,
        wild: i32,
        obs: &crate::lockstep_gym::ObsV3,
        tables: &CombatTables,
        mask: &mut [bool; 51],
    ) {
        let boss_pve = wild == 0 && self.config.stop_on_npc_dead.is_some();
        let wildy_pvp = wild > 0 && self.config.stop_on_npc_dead.is_none();
        if boss_pve {
            if self.handle.policy().is_v3() {
                mask_prayers_to_slot0_threats(obs, tables, self.config.stop_on_npc_dead, mask);
                mask[27] = false;
                mask[41..=45].fill(false);
                mask[48..=50].fill(false);
            } else {
                sanitize_boss_pve_mask(tables, self.config.stop_on_npc_dead, mask);
            }
        } else if wildy_pvp {
            sanitize_pvp_duel_mask_v3(obs, mask);
        }
        if self.config.lock_equip_switches {
            mask[31..=34].fill(false);
        }
    }

    fn apply_post_policy_guards(
        &self,
        wild: i32,
        snapshot: &GameSnapshot,
        tables: &CombatTables,
        mask: &[bool; 51],
        action: &mut GymAction,
    ) {
        if wild != 0 || self.config.stop_on_npc_dead.is_none() {
            return;
        }
        if self.handle.policy().is_v3() {
            if matches!(action.combat_op, 13..=15) {
                action.combat_op = 0;
            }
            apply_v3_ppot_safety_sip(snapshot, mask, action);
        } else {
            apply_boss_pve_guards(snapshot, tables, mask, self.config.stop_on_npc_dead, action);
        }
    }

    fn observe_cooldowns_for_tick(&mut self, snapshot: &GameSnapshot, tables: &CombatTables) {
        let now_tick = snapshot.tick();
        if self.ticks_elapsed == 0 {
            self.cooldowns.last_anim_serial = snapshot
                .local_player()
                .and_then(|lp| lp.animation_update)
                .map(|anim| anim.serial);
        } else {
            if let Some(prev_tick) = self.last_snapshot_tick {
                let extra = now_tick.saturating_sub(prev_tick).saturating_sub(1);
                if extra > 0 {
                    let delta = u16::try_from(extra.min(u32::from(u16::MAX))).unwrap_or(u16::MAX);
                    self.cooldowns.episode_tick = self.cooldowns.episode_tick.wrapping_add(delta);
                }
            }
            self.cooldowns.observe_post_tick(snapshot, tables);
        }
        self.last_snapshot_tick = Some(now_tick);
    }

    fn evaluate_stop_conditions(
        &mut self,
        snapshot: &GameSnapshot,
        tables: &CombatTables,
    ) -> Option<NeuralCombatStopReason> {
        if let Some(reason) = self.stopped {
            return Some(reason);
        }
        if !snapshot.ingame() {
            return Some(NeuralCombatStopReason::LoggedOut);
        }
        if local_player_dead(snapshot) {
            return Some(NeuralCombatStopReason::PlayerDead);
        }
        self.check_target_ripcord_or_budget(snapshot, tables)
    }

    fn check_target_ripcord_or_budget(
        &mut self,
        snapshot: &GameSnapshot,
        tables: &CombatTables,
    ) -> Option<NeuralCombatStopReason> {
        if let Some(target_npc_id) = self.config.stop_on_npc_dead {
            if self.observe_target_npc_dead(snapshot, target_npc_id) {
                return Some(NeuralCombatStopReason::TargetNpcDead);
            }
        }
        if let Some(reason) = evaluate_ripcord(self.config.ripcord, snapshot, tables) {
            return Some(NeuralCombatStopReason::Flee(reason));
        }
        self.config
            .max_ticks
            .is_some_and(|max| self.ticks_elapsed >= max)
            .then_some(NeuralCombatStopReason::MaxTicksReached)
    }

    fn observe_target_npc_dead(&mut self, snapshot: &GameSnapshot, target_npc_id: i32) -> bool {
        let Ok(want_type) = usize::try_from(target_npc_id) else {
            return false;
        };
        let player_target = snapshot
            .local_player()
            .and_then(|lp| lp.player.actor.target)
            .filter(|t| t.kind == api::snapshot::ActorKind::Npc)
            .map(|t| t.index);
        let mut any_present = false;
        let mut engaged_present = false;
        for npc in snapshot.npcs() {
            if npc.r#type != Some(want_type) {
                continue;
            }
            any_present = true;
            if player_target == Some(npc.index) {
                self.engaged_npc_index = Some(npc.index);
            }
            let is_ours = self.engaged_npc_index.is_none_or(|idx| idx == npc.index);
            if self.engaged_npc_index == Some(npc.index) {
                engaged_present = true;
            }
            if npc.total_health > 0 && npc.health <= 0 {
                if self.target_npc_seen_alive && is_ours {
                    return true;
                }
                continue;
            }
            if is_ours {
                self.target_npc_seen_alive = true;
                if npc.total_health > 0 && npc.health.saturating_mul(4) <= npc.total_health {
                    self.target_npc_low_hp_seen = true;
                }
            }
        }
        let engaged_gone =
            self.engaged_npc_index.is_some() && !engaged_present && self.ticks_elapsed >= 4;
        let all_gone = !any_present && self.target_npc_low_hp_seen;
        snapshot.scene_state() == 2 && self.target_npc_seen_alive && (engaged_gone || all_gone)
    }
}

fn local_player_dead(snapshot: &GameSnapshot) -> bool {
    let Some(hp) = snapshot.stats().iter().find(|s| s.index == 3) else {
        return false;
    };
    hp.base > 0 && hp.effective <= 0
}

fn apply_boss_pve_guards(
    snapshot: &GameSnapshot,
    tables: &CombatTables,
    mask: &[bool; 51],
    target_npc_id: Option<i32>,
    action: &mut GymAction,
) {
    if matches!(action.combat_op, 13..=15) {
        action.combat_op = 0;
    }
    if action.pray_op == 4 {
        action.pray_op = 0;
    }
    let (hp, max_hp) = stat_pair(snapshot, 3);
    let (prayer, _) = stat_pair(snapshot, 5);
    let eat_at = (max_hp - 16).max(20).min(max_hp - 1);
    if action.consume_op == 0 && hp > 0 && hp <= eat_at && mask[19] {
        action.consume_op = 1;
    } else if action.consume_op == 0 && prayer <= 15 && mask[21] {
        action.consume_op = 3;
    }
    let use_magic = target_is_magic_only(tables, target_npc_id);
    let want_varp = if use_magic { 95 } else { 97 };
    if prayer > 0 && !varp_is_one(snapshot, want_varp) {
        if use_magic && mask[26] {
            action.pray_op = 3;
        } else if !use_magic && mask[24] {
            action.pray_op = 1;
        }
    }
}

fn mask_prayers_to_slot0_threats(
    obs: &crate::lockstep_gym::ObsV3,
    tables: &CombatTables,
    target_npc_id: Option<i32>,
    mask: &mut [bool; 51],
) {
    let f = obs.f32_slice();
    if f[172] <= 0.5 {
        return;
    }
    if let Some(fact) = target_npc_id
        .and_then(|id| tables.npc(id))
        .filter(|fact| fact.bespoke && fact.attack_kind.is_none())
    {
        if fact.magic < 40 && fact.dragonfire.is_none() {
            mask[26] = false;
        }
        return;
    }
    let (t_mel, t_rng, t_mag) = (f[281] > 0.5, f[282] > 0.5, f[283] > 0.5);
    if !(t_mel || t_rng || t_mag) {
        return;
    }
    mask[24] &= t_mel;
    mask[25] &= t_rng;
    mask[26] &= t_mag;
}

fn apply_v3_ppot_safety_sip(snapshot: &GameSnapshot, mask: &[bool; 51], action: &mut GymAction) {
    if action.consume_op != 0 || !mask[21] {
        return;
    }
    let (hp, max_hp) = stat_pair(snapshot, 3);
    let eat_at = (max_hp - 16).max(20).min(max_hp - 1);
    if hp > 0 && hp <= eat_at && mask[19] {
        return;
    }
    let (prayer, max_prayer) = stat_pair(snapshot, 5);
    let active_ovh = crate::lockstep_gym::active_protect_varp(snapshot).is_some();
    if max_prayer >= 37 && prayer <= 12 && active_ovh {
        action.consume_op = 3;
    }
}

fn sanitize_boss_pve_mask(
    tables: &CombatTables,
    target_npc_id: Option<i32>,
    mask: &mut [bool; 51],
) {
    if target_is_magic_only(tables, target_npc_id) {
        mask[24] = false;
        mask[25] = false;
    } else {
        mask[25] = false;
        mask[26] = false;
    }
    mask[27] = false;
    mask[31..=34].fill(false);
    mask[41..=45].fill(false);
}

fn stat_pair(snapshot: &GameSnapshot, index: i32) -> (i32, i32) {
    snapshot
        .stats()
        .iter()
        .find(|s| s.index == index)
        .map_or((40, 40), |s| (s.effective, s.base.max(1)))
}

fn varp_is_one(snapshot: &GameSnapshot, index: i32) -> bool {
    snapshot
        .varps()
        .iter()
        .any(|v| v.index == index && v.value == 1)
}

fn target_is_magic_only(tables: &CombatTables, target_npc_id: Option<i32>) -> bool {
    let Some(id) = target_npc_id else {
        return false;
    };
    tables
        .npc(id)
        .is_some_and(|c| c.attack_kind == Some(api::game_data::NpcAttackKind::Magic))
}

/// Count edible food items and prayer-potion doses in the backpack (`0` heap allocations).
fn tally_ripcord_supplies(snapshot: &GameSnapshot, tables: &CombatTables) -> (u32, u32) {
    let mut food_count = 0u32;
    let mut prayer_potion_doses = 0u32;
    for item in snapshot.inventory() {
        if item.def.id < 0 || !(0..28).contains(&item.slot) {
            continue;
        }
        if let Some(food) = tables.food(item.def.id) {
            if food.heal > 0 || food.eat_delay_arg.is_none() {
                food_count = food_count.saturating_add(1);
            }
        } else if let Some((PotionKind::Prayer, doses)) = potion_doses_of(tables, item.def.id) {
            prayer_potion_doses = prayer_potion_doses.saturating_add(u32::from(doses));
        }
    }
    (food_count, prayer_potion_doses)
}

/// Deterministic pre-policy ripcord check (`0` heap allocations).
fn evaluate_ripcord(
    ripcord: NeuralRipcord,
    snapshot: &GameSnapshot,
    tables: &CombatTables,
) -> Option<NeuralRipcordReason> {
    if !ripcord.is_active() {
        return None;
    }
    let (food_count, prayer_potion_doses) = tally_ripcord_supplies(snapshot, tables);
    if food_count == 0 {
        if let Some(hp_view) = snapshot.stats().iter().find(|s| s.index == 3 && s.base > 0) {
            let hp = hp_view.effective.max(0);
            if ripcord.emergency_hp.is_some_and(|t| hp <= i32::from(t)) {
                return Some(NeuralRipcordReason::EmergencyHp);
            }
            if ripcord.flee_out_of_food_hp_pct.is_some_and(|pct| {
                hp.saturating_mul(100) <= hp_view.base.saturating_mul(i32::from(pct))
            }) {
                return Some(NeuralRipcordReason::OutOfFood);
            }
        }
    }
    let out_of_prayer = ripcord.flee_out_of_prayer
        && prayer_potion_doses == 0
        && snapshot
            .stats()
            .iter()
            .any(|s| s.index == 5 && s.base > 0 && s.effective <= 5);
    out_of_prayer.then_some(NeuralRipcordReason::OutOfPrayer)
}
