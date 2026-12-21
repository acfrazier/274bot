//! Symmetric byte-barrier RL environment driver (`LockstepGymEnv`) over persistent real
//! [`client_adapter::Client`] slots and [`api::snapshot::GameSnapshot`].

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::{Pump, SlotInput};
use api::selected::ClientRevision;
use api::snapshot::{GameSnapshot, WorldTile};
use client_adapter::Client;
use nav_planner::world::NavWorld;
use script::combat::CombatTables;
use serde_json::Value;

use crate::friendly::FriendlySet;
use crate::SharedClientTemplate;

use super::action::{
    compute_action_mask_with_friendly, decode_and_dispatch_action, ActionDispatchCtx,
    ActionDispatchReport, GymAction, SlotCooldowns, ACTION_MASK_LEN, COMBAT_OP_CLEAN_LOGOUT,
};
use super::action_items::{stat_base, stat_effective, varp_value};
use super::obs::{Obs2196, ObsEncodeInput};
use super::obs_v3::{encode_obs_v3, ObsV3};
use super::observer::{self, LockstepWireObserver, SyncTarget};
use super::rpc::{out_bytes_for_slot, InspectReply, LockstepRpcClient, ResetReply, StepReply};
use super::{login, reward, LockstepGymError};

const DEFAULT_SYNC_TIMEOUT: Duration = Duration::from_secs(15);
const UNSOLICITED_DISCONNECT_POLL: Duration = Duration::from_millis(100);

/// Credentials and login identity for one persistent headless `Client` slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockstepSlotConfig {
    /// Account username (`1..=12` base37 chars).
    pub username: String,
    /// Account password.
    pub password: String,
    /// Client login UID (`Client.login_uid`).
    pub uid: i32,
}

/// Per-slot observation, legality mask, and action dispatch receipt emitted on `reset` / `step`.
#[derive(Debug, Clone)]
pub struct SlotObservation {
    /// 1-based server player slot (`NetworkPlayer.slot`).
    pub server_slot: i32,
    /// Flat `2,196`-byte observation vector (`[f32; 268]` + `[i32; 281]`).
    pub obs: Obs2196,
    /// Flat `2,276`-byte v3 observation vector (`[f32; 288]` + `[i32; 281]`).
    pub obs_v3: ObsV3,
    /// `51`-boolean legality mask across `MultiDiscrete([18, 5, 7, 5, 16])`.
    pub action_mask: [bool; ACTION_MASK_LEN],
    /// Current effective Hitpoints (preserved at escape HP on clean logout).
    pub hp_eff: i32,
    /// Current ego world tile (`None` only if logged out).
    pub tile: Option<WorldTile>,
    /// Wilderness level at `tile` (`0` outside Wilderness).
    pub wilderness_level: i32,
    /// True when this slot logged out cleanly during the current episode.
    pub logged_out: bool,
}

/// Batch returned by [`LockstepGymEnv::reset`].
#[derive(Debug, Clone)]
pub struct ResetBatch {
    /// Raw engine `reset` RPC metadata (`tick`, `scrubMs`, `resetMs`, `arenaNpcs`, `outBytes`).
    pub rpc: ResetReply,
    /// Ordered per-slot initial observations and legality masks.
    pub observations: Vec<SlotObservation>,
}

/// Batch returned by [`LockstepGymEnv::step`].
#[derive(Debug, Clone)]
pub struct StepBatch {
    /// Authoritative `World.currentTick` after the lockstep cycle.
    pub engine_tick: u64,
    /// Episode-relative tick index (`1..`).
    pub episode_tick: u32,
    /// Ordered per-slot observations and legality masks.
    pub observations: Vec<SlotObservation>,
    /// Per-slot step rewards (strictly zero-sum `[r0, -r0]` when 2 slots are connected).
    pub rewards: Vec<f32>,
    /// Per-slot outbound ISAAC wire byte counts sent into `step(1, expectedBytes)`.
    pub outbound_wire_bytes: Vec<u64>,
    /// Per-slot intra-tick serializer reports.
    pub dispatch_reports: Vec<ActionDispatchReport>,
    /// Ordered per-slot termination flags (`true` when that slot died or logged out cleanly).
    pub terminated: Vec<bool>,
}

impl StepBatch {
    /// True when at least one slot died (`hp_eff == 0 || varp[219] == 1`) or logged out cleanly.
    pub fn any_terminated(&self) -> bool {
        self.terminated.iter().copied().any(std::convert::identity)
    }
}

/// One connected headless `274bot` `Client` slot inside [`LockstepGymEnv`].
pub struct LockstepSlot {
    /// Slot username.
    pub username: String,
    pub(crate) password: String,
    /// 1-based server `NetworkPlayer.slot`.
    pub server_slot: i32,
    /// Real headless rev-289 `Client` (`draw = false`).
    pub client: Client,
    /// Host input & lineage tracker.
    pub slot_input: Arc<SlotInput>,
    /// Outbound ISAAC wire-byte observer installed on `client.out`.
    pub wire_observer: Arc<LockstepWireObserver>,
    /// Incremental packet-family generation pump.
    pub pump: Pump,
    /// Coherent host `GameSnapshot` rebuilt each tick after the byte barrier.
    pub snapshot: GameSnapshot,
    /// Host-side combat & logout cooldown schedule.
    pub cooldowns: SlotCooldowns,
    /// Effective HP from the previous tick (preserved across clean logout for escape rewards).
    pub prev_hp_eff: i32,
    pub(crate) prev_max_hp: i32,
    /// True once this slot has logged out cleanly during the active episode.
    pub logged_out: bool,
    pub(crate) logged_out_this_step: bool,
    /// Optional per-slot [`FriendlySet`] hard PvP target lockout and hostile-first observation sort.
    pub friendly: Option<FriendlySet>,
}

/// Multi-slot synchronous lockstep RL-Gym environment driving real `274bot` `Client`s.
pub struct LockstepGymEnv {
    rpc: LockstepRpcClient,
    slots: Vec<LockstepSlot>,
    server_loop_order: Vec<i32>,
    tables: Arc<CombatTables>,
    world: Option<Arc<NavWorld>>,
    retreat_anchor: Option<WorldTile>,
    episode_tick: u32,
    sync_timeout: Duration,
    pvp_reward_cfg: reward::ZeroSumPvpRewardConfig,
    escape_reward_cfg: reward::EscapeRewardConfig,
}

impl LockstepGymEnv {
    /// Connect `LockstepRpcClient` to `sock_path`, prepare and log in `slot_configs.len()` real
    /// headless `Client` slots concurrently with `wait_login`, and settle the initial map build.
    pub fn connect_slots(
        sock_path: &Path,
        template: &SharedClientTemplate,
        slot_configs: &[LockstepSlotConfig],
    ) -> Result<Self, LockstepGymError> {
        if slot_configs.is_empty() {
            return Err(LockstepGymError::Setup(
                "connect_slots requires at least one slot configuration".to_owned(),
            ));
        }
        let game_data = match template.game_data() {
            Some(data) => data,
            None => api::game_data::for_revision(ClientRevision::R289)
                .map_err(|e| LockstepGymError::Setup(format!("289 game data: {e}")))?,
        };
        let tables = CombatTables::build(game_data)
            .map_err(|e| LockstepGymError::Setup(format!("289 combat tables: {e:?}")))?;
        let mut rpc = LockstepRpcClient::connect(sock_path)?;
        rpc.set_timeout(Some(DEFAULT_SYNC_TIMEOUT))?;

        let (clients, login_reply) = login::login_clients_concurrently(
            &mut rpc,
            template,
            slot_configs,
            DEFAULT_SYNC_TIMEOUT,
        )?;
        let slots = login::initialize_logged_in_slots(
            clients,
            slot_configs,
            &login_reply,
            DEFAULT_SYNC_TIMEOUT,
        )?;
        let mut env = Self {
            rpc,
            slots,
            server_loop_order: login_reply.slots,
            tables,
            world: template.world(),
            retreat_anchor: None,
            episode_tick: 0,
            sync_timeout: DEFAULT_SYNC_TIMEOUT,
            pvp_reward_cfg: reward::ZeroSumPvpRewardConfig::default(),
            escape_reward_cfg: reward::EscapeRewardConfig::default(),
        };
        env.flush_initial_scene_settle()?;
        Ok(env)
    }

    /// Override the task retreat anchor used by `a_move == 17` (defaults to Wilderness ditch `z = 3519`).
    pub fn set_retreat_anchor(&mut self, anchor: Option<WorldTile>) {
        self.retreat_anchor = anchor;
    }

    /// Install or clear an optional per-slot [`FriendlySet`] for hard PvP friendly lockout.
    pub fn set_slot_friendly(&mut self, slot_idx: usize, friendly: Option<FriendlySet>) {
        if let Some(slot) = self.slots.get_mut(slot_idx) {
            slot.friendly = friendly;
        }
    }

    /// Clear every slot's [`FriendlySet`].
    pub fn clear_slot_friendlies(&mut self) {
        for slot in &mut self.slots {
            slot.friendly = None;
        }
    }

    /// Override the per-tick inbound TCP synchronization timeout (default `15 s`).
    pub fn set_sync_timeout(&mut self, timeout: Duration) -> Result<(), LockstepGymError> {
        self.sync_timeout = timeout;
        self.rpc.set_timeout(Some(timeout))
    }

    /// Borrow the connected `LockstepSlot` slice (for direct `Client` / `GameSnapshot` inspection).
    pub fn slots(&self) -> &[LockstepSlot] {
        &self.slots
    }

    /// Borrow the rev-289 `CombatTables`.
    pub fn tables(&self) -> &Arc<CombatTables> {
        &self.tables
    }

    /// Query authoritative engine state via `{"cmd": "inspect"}` without advancing `World.currentTick`.
    pub fn state(&mut self) -> Result<InspectReply, LockstepGymError> {
        self.rpc.state()
    }

    /// Re-login any slots that logged out cleanly in the prior episode, scrub persistent `Client`
    /// transients, invoke `reset(seed, spec)`, drain the settle cycle up to `outBytes[slot]`, and
    /// return initial [`Obs2196`] + action masks.
    pub fn reset(
        &mut self,
        seed: u64,
        spec: Option<&Value>,
    ) -> Result<ResetBatch, LockstepGymError> {
        if login::relogin_disconnected_slots(
            &mut self.rpc,
            &mut self.slots,
            &mut self.server_loop_order,
            self.sync_timeout,
        )? {
            self.flush_initial_scene_settle()?;
        }
        self.episode_tick = 0;
        let (target_pis, target_nis) = self.scrub_slots_before_reset();
        let aligned = login::align_spec_players(spec, &self.slots, &self.server_loop_order);
        let reply = self.rpc.reset(seed, aligned.as_deref())?;
        self.server_loop_order.clone_from(&reply.slots);
        self.sync_slots_after_reset(&reply, &target_pis, &target_nis)?;
        let observations = self.collect_observations();
        Ok(ResetBatch {
            rpc: reply,
            observations,
        })
    }

    fn scrub_slots_before_reset(&mut self) -> (Vec<u64>, Vec<u64>) {
        let mut target_pis = Vec::with_capacity(self.slots.len());
        let mut target_nis = Vec::with_capacity(self.slots.len());
        for slot in &mut self.slots {
            slot.logged_out = false;
            slot.logged_out_this_step = false;
            observer::scrub_client_for_reset(&mut slot.client);
            slot.cooldowns = SlotCooldowns::default();
            target_pis.push(slot.client.api_gens().player_info + 1);
            target_nis.push(slot.client.api_gens().npc_info + 1);
        }
        (target_pis, target_nis)
    }

    fn sync_slots_after_reset(
        &mut self,
        reply: &ResetReply,
        target_pis: &[u64],
        target_nis: &[u64],
    ) -> Result<(), LockstepGymError> {
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if slot.server_slot <= 0 {
                if let Some(&srv_slot) = reply.slots.get(idx) {
                    slot.server_slot = srv_slot;
                }
            }
            let target_bytes = out_bytes_for_slot(&reply.out_bytes, slot.server_slot)?;
            observer::poll_client_until_synced(
                &slot.username,
                &mut slot.client,
                &mut slot.pump,
                &mut slot.snapshot,
                SyncTarget {
                    target_out_bytes: target_bytes,
                    target_player_info: target_pis[idx],
                    target_npc_info: target_nis[idx],
                    require_scene_ready: true,
                },
                self.sync_timeout,
            )?;
            if slot.snapshot.self_slot() > 0 {
                slot.server_slot = slot.snapshot.self_slot();
            }
            slot.cooldowns = SlotCooldowns {
                last_anim_serial: current_anim_serial(&slot.snapshot),
                ..SlotCooldowns::default()
            };
            slot.prev_hp_eff = stat_effective(&slot.snapshot, 3);
            slot.prev_max_hp = stat_base(&slot.snapshot, 3).max(1);
        }
        Ok(())
    }

    /// Execute one lockstep RL tick: refresh `last_response`, emit `NO_TIMEOUT` + decoded actions,
    /// flush exact ISAAC wire bytes into `step(1, expectedBytes)`, drain TCP up to `outBytes` (or
    /// `ServerProt::LOGOUT` on clean logout), encode `Obs2196`, and compute step rewards.
    pub fn step(&mut self, actions: &[GymAction]) -> Result<StepBatch, LockstepGymError> {
        if actions.len() != self.slots.len() {
            return Err(LockstepGymError::SlotCountMismatch {
                expected: self.slots.len(),
                got: actions.len(),
            });
        }
        for action in actions {
            let _ = GymAction::new(
                action.move_op,
                action.consume_op,
                action.pray_op,
                action.equip_op,
                action.combat_op,
            )?;
        }

        self.episode_tick = self.episode_tick.saturating_add(1);
        let loop_cycle = (self.episode_tick as i32).saturating_mul(30);
        let batch = self.dispatch_and_flush_all(actions, loop_cycle)?;

        let step_reply: StepReply = self.rpc.step(1, &batch.expected_map)?;
        self.sync_all_after_step(&step_reply.out_bytes, &batch.targets)?;

        let observations = self.collect_observations();
        let (rewards, terminated) = self.evaluate_step_rewards();
        Ok(StepBatch {
            engine_tick: step_reply.tick,
            episode_tick: self.episode_tick,
            observations,
            rewards,
            outbound_wire_bytes: batch.wire_counts,
            dispatch_reports: batch.reports,
            terminated,
        })
    }

    fn flush_initial_scene_settle(&mut self) -> Result<(), LockstepGymError> {
        let mut expected_map = BTreeMap::new();
        let mut targets = Vec::with_capacity(self.slots.len());
        for slot in &mut self.slots {
            observer::queue_no_timeout(&mut slot.client)?;
            let flushed = observer::flush_outbound_wire(&mut slot.client, &slot.wire_observer)?;
            expected_map.insert(slot.server_slot.to_string(), flushed);
            targets.push(SlotStepTarget::Active {
                target_pi: slot.client.api_gens().player_info + 1,
                target_ni: slot.client.api_gens().npc_info + 1,
                logout_requested: false,
            });
        }
        let reply = self.rpc.step(1, &expected_map)?;
        self.sync_all_after_step(&reply.out_bytes, &targets)
    }

    fn dispatch_and_flush_all(
        &mut self,
        actions: &[GymAction],
        loop_cycle: i32,
    ) -> Result<DispatchedTickBatch, LockstepGymError> {
        let mut expected_map = BTreeMap::new();
        let mut wire_counts = Vec::with_capacity(self.slots.len());
        let mut reports = Vec::with_capacity(self.slots.len());
        let mut targets = Vec::with_capacity(self.slots.len());
        let tick_env = ActiveDispatchEnv {
            loop_cycle,
            episode_tick: self.episode_tick as u16,
            tables: &self.tables,
            world_ref: self.world.as_deref(),
            retreat_anchor: self.retreat_anchor,
        };

        for (slot, &action) in self.slots.iter_mut().zip(actions.iter()) {
            slot.logged_out_this_step = false;
            if slot.logged_out || !slot.client.ingame() || !slot.client.stream_connected() {
                slot.logged_out = true;
                wire_counts.push(0);
                reports.push(ActionDispatchReport::default());
                targets.push(SlotStepTarget::AlreadyLoggedOut);
                continue;
            }
            let (flushed, report, target) = dispatch_one_active_slot(slot, action, tick_env)?;
            expected_map.insert(slot.server_slot.to_string(), flushed);
            wire_counts.push(flushed);
            reports.push(report);
            targets.push(target);
        }
        Ok(DispatchedTickBatch {
            expected_map,
            wire_counts,
            reports,
            targets,
        })
    }

    fn sync_all_after_step(
        &mut self,
        out_bytes: &BTreeMap<String, u64>,
        targets: &[SlotStepTarget],
    ) -> Result<(), LockstepGymError> {
        for (slot, &target) in self.slots.iter_mut().zip(targets.iter()) {
            sync_one_slot_after_step(slot, out_bytes, target, &self.tables, self.sync_timeout)?;
        }
        Ok(())
    }

    fn collect_observations(&self) -> Vec<SlotObservation> {
        let world_ref = self.world.as_deref();
        self.slots
            .iter()
            .map(|slot| build_slot_observation(slot, &self.tables, world_ref))
            .collect()
    }

    fn evaluate_step_rewards(&mut self) -> (Vec<f32>, Vec<bool>) {
        if self.slots.len() == 2 {
            return self.evaluate_two_slot_rewards();
        }
        let mut rewards = Vec::with_capacity(self.slots.len());
        let mut terminated = Vec::with_capacity(self.slots.len());
        for slot in &mut self.slots {
            let (rew, term) = evaluate_single_slot_reward(slot, &self.escape_reward_cfg);
            rewards.push(rew);
            terminated.push(term);
        }
        (rewards, terminated)
    }

    fn evaluate_two_slot_rewards(&mut self) -> (Vec<f32>, Vec<bool>) {
        let m0 = slot_pvp_metrics(&self.slots[0]);
        let m1 = slot_pvp_metrics(&self.slots[1]);
        let dead0 = slot_is_dead(&self.slots[0]);
        let dead1 = slot_is_dead(&self.slots[1]);
        let out0 = self.slots[0].logged_out;
        let out1 = self.slots[1].logged_out;
        let outcome = match (dead0, dead1) {
            (true, true) => reward::PvpRewardOutcome::DoubleKo,
            (false, true) => reward::PvpRewardOutcome::Slot0Won,
            (true, false) => reward::PvpRewardOutcome::Slot1Won,
            (false, false) => reward::PvpRewardOutcome::Ongoing,
        };
        let mut pair =
            reward::compute_zero_sum_pvp_rewards(&self.pvp_reward_cfg, [m0, m1], outcome);
        if !dead0 && !dead1 {
            pair = apply_zero_sum_escape_bonus(
                pair,
                [
                    self.slots[0].logged_out_this_step,
                    self.slots[1].logged_out_this_step,
                ],
                self.pvp_reward_cfg.win_terminal,
            );
        }
        if !out0 {
            self.slots[0].prev_hp_eff = m0.hp;
            self.slots[0].prev_max_hp = m0.max_hp;
        }
        if !out1 {
            self.slots[1].prev_hp_eff = m1.hp;
            self.slots[1].prev_max_hp = m1.max_hp;
        }
        (vec![pair[0], pair[1]], vec![dead0 || out0, dead1 || out1])
    }
}

#[derive(Clone, Copy)]
enum SlotStepTarget {
    AlreadyLoggedOut,
    Active {
        target_pi: u64,
        target_ni: u64,
        logout_requested: bool,
    },
}

struct DispatchedTickBatch {
    expected_map: BTreeMap<String, u64>,
    wire_counts: Vec<u64>,
    reports: Vec<ActionDispatchReport>,
    targets: Vec<SlotStepTarget>,
}

#[derive(Clone, Copy)]
struct ActiveDispatchEnv<'a> {
    loop_cycle: i32,
    episode_tick: u16,
    tables: &'a CombatTables,
    world_ref: Option<&'a NavWorld>,
    retreat_anchor: Option<WorldTile>,
}

fn dispatch_one_active_slot(
    slot: &mut LockstepSlot,
    action: GymAction,
    env: ActiveDispatchEnv<'_>,
) -> Result<(u64, ActionDispatchReport, SlotStepTarget), LockstepGymError> {
    observer::refresh_watchdog_timestamps(&mut slot.client);
    slot.client.set_loop_cycle(env.loop_cycle);
    slot.cooldowns.episode_tick = env.episode_tick;
    let target_pi = slot.client.api_gens().player_info + 1;
    let target_ni = slot.client.api_gens().npc_info + 1;
    let wild = wilderness_level_for(env.world_ref, &slot.snapshot);
    let report = decode_and_dispatch_action(
        action,
        ActionDispatchCtx {
            client: &mut slot.client,
            snapshot: &slot.snapshot,
            tables: env.tables,
            cooldowns: &mut slot.cooldowns,
            wilderness_level: wild,
            world: env.world_ref,
            retreat_anchor: env.retreat_anchor,
            friendly: slot.friendly.as_ref(),
        },
    )?;
    let flushed = observer::flush_outbound_wire(&mut slot.client, &slot.wire_observer)?;
    let target = SlotStepTarget::Active {
        target_pi,
        target_ni,
        logout_requested: action.combat_op == COMBAT_OP_CLEAN_LOGOUT && report.terminal_op_sent,
    };
    Ok((flushed, report, target))
}

fn sync_one_slot_after_step(
    slot: &mut LockstepSlot,
    out_bytes: &BTreeMap<String, u64>,
    target: SlotStepTarget,
    tables: &CombatTables,
    sync_timeout: Duration,
) -> Result<(), LockstepGymError> {
    let SlotStepTarget::Active {
        target_pi,
        target_ni,
        logout_requested,
    } = target
    else {
        slot.logged_out = true;
        return Ok(());
    };
    if let Some(&target_bytes) = out_bytes.get(&slot.server_slot.to_string()) {
        observer::poll_client_until_synced(
            &slot.username,
            &mut slot.client,
            &mut slot.pump,
            &mut slot.snapshot,
            SyncTarget {
                target_out_bytes: target_bytes,
                target_player_info: target_pi,
                target_npc_info: target_ni,
                require_scene_ready: true,
            },
            sync_timeout,
        )?;
        if !slot.client.ingame() {
            slot.logged_out = true;
            slot.logged_out_this_step = true;
        } else {
            slot.cooldowns.observe_post_tick(&slot.snapshot, tables);
        }
        return Ok(());
    }
    let wait = if logout_requested {
        sync_timeout
    } else {
        UNSOLICITED_DISCONNECT_POLL
    };
    if observer::poll_client_until_logged_out(
        &mut slot.client,
        &mut slot.pump,
        &mut slot.snapshot,
        wait,
    )? {
        slot.logged_out = true;
        slot.logged_out_this_step = true;
        Ok(())
    } else {
        Err(LockstepGymError::MissingSlotOutBytes {
            server_slot: slot.server_slot,
        })
    }
}

fn apply_zero_sum_escape_bonus(
    base_pair: [f32; 2],
    escaped: [bool; 2],
    escape_bonus: f32,
) -> [f32; 2] {
    let delta = match escaped {
        [true, false] => escape_bonus,
        [false, true] => -escape_bonus,
        [true, true] => return [0.0, 0.0],
        [false, false] => 0.0,
    };
    let r0 = base_pair[0] + delta;
    if r0 == 0.0 {
        [0.0, 0.0]
    } else {
        [r0, -r0]
    }
}

fn evaluate_single_slot_reward(
    slot: &mut LockstepSlot,
    esc_cfg: &reward::EscapeRewardConfig,
) -> (f32, bool) {
    if slot.logged_out {
        if slot.logged_out_this_step {
            let rew = reward::compute_escape_reward(
                esc_cfg,
                reward::EscapeStepMetrics {
                    prev_dist: 0,
                    dist: 0,
                    hp: slot.prev_hp_eff,
                    max_hp: slot.prev_max_hp.max(1),
                },
                reward::EscapeOutcome::Escaped,
            );
            return (rew, true);
        }
        return (0.0, true);
    }
    let hp = stat_effective(&slot.snapshot, 3);
    let delta = (hp - slot.prev_hp_eff) as f32 / 99.0;
    slot.prev_hp_eff = hp;
    slot.prev_max_hp = stat_base(&slot.snapshot, 3).max(1);
    let dead = slot_is_dead(slot);
    (if dead { -1.0 } else { 0.1 * delta }, dead)
}

fn slot_pvp_metrics(slot: &LockstepSlot) -> reward::PvpStepMetrics {
    if slot.logged_out {
        return reward::PvpStepMetrics {
            prev_hp: slot.prev_hp_eff,
            hp: slot.prev_hp_eff,
            max_hp: slot.prev_max_hp.max(1),
            prayer: 0,
            max_prayer: 1,
        };
    }
    reward::PvpStepMetrics {
        prev_hp: slot.prev_hp_eff,
        hp: stat_effective(&slot.snapshot, 3),
        max_hp: stat_base(&slot.snapshot, 3).max(1),
        prayer: stat_effective(&slot.snapshot, 5),
        max_prayer: stat_base(&slot.snapshot, 5).max(1),
    }
}

fn slot_is_dead(slot: &LockstepSlot) -> bool {
    !slot.logged_out
        && (!slot.snapshot.ingame()
            || stat_effective(&slot.snapshot, 3) <= 0
            || varp_value(&slot.snapshot, 219) == 1)
}

fn wilderness_level_for(world: Option<&NavWorld>, snapshot: &GameSnapshot) -> i32 {
    let Some((x, z, level)) = snapshot.tile() else {
        return 0;
    };
    let tile = WorldTile::new(x, z, level);
    if let Some(nav_world) = world {
        return nav_world.wilderness_rules().level(tile);
    }
    if level == 0 && (2944..=3391).contains(&x) && (3520..=3967).contains(&z) {
        ((z - 3520) / 8) + 1
    } else {
        0
    }
}

fn current_anim_serial(snapshot: &GameSnapshot) -> Option<u32> {
    Some(snapshot.local_player()?.animation_update?.serial)
}

fn build_slot_observation(
    slot: &LockstepSlot,
    tables: &CombatTables,
    world_ref: Option<&NavWorld>,
) -> SlotObservation {
    let wild = wilderness_level_for(world_ref, &slot.snapshot);
    let obs_v3 = encode_obs_v3(ObsEncodeInput {
        snapshot: &slot.snapshot,
        client: &slot.client,
        tables,
        cooldowns: &slot.cooldowns,
        wilderness_level: wild,
        friendly: slot.friendly.as_ref(),
    });
    let obs = obs_v3.to_obs2196();
    let action_mask = compute_action_mask_with_friendly(
        &slot.snapshot,
        tables,
        &slot.cooldowns,
        wild,
        slot.friendly.as_ref(),
    );
    let tile = slot
        .snapshot
        .tile()
        .map(|(x, z, l)| WorldTile::new(x, z, l));
    let hp_eff = if slot.logged_out {
        slot.prev_hp_eff
    } else {
        stat_effective(&slot.snapshot, 3)
    };
    SlotObservation {
        server_slot: slot.server_slot,
        obs,
        obs_v3,
        action_mask,
        hp_eff,
        tile,
        wilderness_level: wild,
        logged_out: slot.logged_out,
    }
}
