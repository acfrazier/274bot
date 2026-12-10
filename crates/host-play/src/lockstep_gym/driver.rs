//! Symmetric byte-barrier RL environment driver (`LockstepGymEnv`) over persistent real
//! [`client::client::Client`] slots and [`api::snapshot::GameSnapshot`].

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use api::selected::ClientRevision;
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::Client;
use host::{Pump, SlotInput};
use nav_planner::world::NavWorld;
use script::combat::CombatTables;
use serde_json::Value;

use crate::SharedClientTemplate;

use super::action::{
    compute_action_mask, decode_and_dispatch_action, ActionDispatchCtx, ActionDispatchReport,
    GymAction, SlotCooldowns, ACTION_MASK_LEN,
};
use super::action_items::{stat_base, stat_effective, varp_value};
use super::obs::{encode_obs2196, Obs2196, ObsEncodeInput};
use super::observer::{self, LockstepWireObserver, SyncTarget};
use super::reward::{
    compute_zero_sum_pvp_rewards, PvpRewardOutcome, PvpStepMetrics, ZeroSumPvpRewardConfig,
};
use super::rpc::{
    out_bytes_for_slot, InspectReply, LockstepRpcClient, ResetReply, StepReply, WaitLoginReply,
};
use super::LockstepGymError;

const DEFAULT_SYNC_TIMEOUT: Duration = Duration::from_secs(15);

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
    /// `47`-boolean legality mask across `MultiDiscrete([18, 5, 7, 17])`.
    pub action_mask: [bool; ACTION_MASK_LEN],
    /// Current effective Hitpoints.
    pub hp_eff: i32,
    /// Current ego world tile (`None` only if logged out).
    pub tile: Option<WorldTile>,
    /// Wilderness level at `tile` (`0` outside Wilderness).
    pub wilderness_level: i32,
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
    /// True when any slot died (`hp_eff == 0 || varp[219] == 1`) or logged out cleanly.
    pub terminated: bool,
}

/// One connected headless `274bot` `Client` slot inside [`LockstepGymEnv`].
pub struct LockstepSlot {
    /// Slot username.
    pub username: String,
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
    /// Effective HP from the previous tick (for dense zero-sum damage rewards).
    pub prev_hp_eff: i32,
}

/// Multi-slot synchronous lockstep RL-Gym environment driving real `274bot` `Client`s.
pub struct LockstepGymEnv {
    rpc: LockstepRpcClient,
    slots: Vec<LockstepSlot>,
    tables: Arc<CombatTables>,
    world: Option<Arc<NavWorld>>,
    retreat_anchor: Option<WorldTile>,
    episode_tick: u32,
    sync_timeout: Duration,
    pvp_reward_cfg: ZeroSumPvpRewardConfig,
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

        let (clients, login_reply) = login_clients_concurrently(&mut rpc, template, slot_configs)?;
        let slots = initialize_logged_in_slots(clients, slot_configs, &login_reply)?;
        let mut env = Self {
            rpc,
            slots,
            tables,
            world: template.world(),
            retreat_anchor: None,
            episode_tick: 0,
            sync_timeout: DEFAULT_SYNC_TIMEOUT,
            pvp_reward_cfg: ZeroSumPvpRewardConfig::default(),
        };
        env.flush_initial_scene_settle()?;
        Ok(env)
    }

    /// Override the task retreat anchor used by `a_move == 17` (defaults to Wilderness ditch `z = 3519`).
    pub fn set_retreat_anchor(&mut self, anchor: Option<WorldTile>) {
        self.retreat_anchor = anchor;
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

    /// Scrub persistent `Client` combat/entity transients, invoke `reset(seed, spec)`, drain the
    /// settle cycle up to `outBytes[slot]`, and return initial [`Obs2196`] + action masks.
    pub fn reset(
        &mut self,
        seed: u64,
        spec: Option<&Value>,
    ) -> Result<ResetBatch, LockstepGymError> {
        self.episode_tick = 0;
        let mut target_pis = Vec::with_capacity(self.slots.len());
        let mut target_nis = Vec::with_capacity(self.slots.len());
        for slot in &mut self.slots {
            observer::scrub_client_for_reset(&mut slot.client);
            slot.cooldowns = SlotCooldowns::default();
            target_pis.push(slot.client.gens.player_info + 1);
            target_nis.push(slot.client.gens.npc_info + 1);
        }

        let reply = self.rpc.reset(seed, spec)?;
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if let Some(&srv_slot) = reply.slots.get(idx) {
                if slot.server_slot <= 0 {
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
        }
        let observations = self.collect_observations();
        Ok(ResetBatch {
            rpc: reply,
            observations,
        })
    }

    /// Execute one lockstep RL tick: refresh `last_response`, emit `NO_TIMEOUT` + decoded actions,
    /// flush exact ISAAC wire bytes into `step(1, expectedBytes)`, drain TCP up to `outBytes`,
    /// encode `Obs2196`, and compute step rewards.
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
            targets.push((
                slot.client.gens.player_info + 1,
                slot.client.gens.npc_info + 1,
            ));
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
        let world_ref = self.world.as_deref();

        for (slot, &action) in self.slots.iter_mut().zip(actions.iter()) {
            observer::refresh_watchdog_timestamps(&mut slot.client);
            slot.client.loop_cycle = loop_cycle;
            slot.cooldowns.episode_tick = self.episode_tick as u16;
            targets.push((
                slot.client.gens.player_info + 1,
                slot.client.gens.npc_info + 1,
            ));
            let wild = wilderness_level_for(world_ref, &slot.snapshot);
            let report = decode_and_dispatch_action(
                action,
                ActionDispatchCtx {
                    client: &mut slot.client,
                    snapshot: &slot.snapshot,
                    tables: &self.tables,
                    cooldowns: &mut slot.cooldowns,
                    wilderness_level: wild,
                    world: world_ref,
                    retreat_anchor: self.retreat_anchor,
                },
            )?;
            let flushed = observer::flush_outbound_wire(&mut slot.client, &slot.wire_observer)?;
            expected_map.insert(slot.server_slot.to_string(), flushed);
            wire_counts.push(flushed);
            reports.push(report);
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
        targets: &[(u64, u64)],
    ) -> Result<(), LockstepGymError> {
        for (slot, &(target_pi, target_ni)) in self.slots.iter_mut().zip(targets.iter()) {
            let target_bytes = out_bytes_for_slot(out_bytes, slot.server_slot)?;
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
                self.sync_timeout,
            )?;
            slot.cooldowns
                .observe_post_tick(&slot.snapshot, &self.tables);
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

    fn evaluate_step_rewards(&mut self) -> (Vec<f32>, bool) {
        if self.slots.len() == 2 {
            let m0 = slot_pvp_metrics(&self.slots[0]);
            let m1 = slot_pvp_metrics(&self.slots[1]);
            let dead0 = slot_is_dead(&self.slots[0].snapshot);
            let dead1 = slot_is_dead(&self.slots[1].snapshot);
            let outcome = match (dead0, dead1) {
                (true, true) => PvpRewardOutcome::DoubleKo,
                (false, true) => PvpRewardOutcome::Slot0Won,
                (true, false) => PvpRewardOutcome::Slot1Won,
                (false, false) => PvpRewardOutcome::Ongoing,
            };
            let pair = compute_zero_sum_pvp_rewards(&self.pvp_reward_cfg, [m0, m1], outcome);
            self.slots[0].prev_hp_eff = m0.hp;
            self.slots[1].prev_hp_eff = m1.hp;
            return (vec![pair[0], pair[1]], dead0 || dead1);
        }

        let mut rewards = Vec::with_capacity(self.slots.len());
        let mut any_dead = false;
        for slot in &mut self.slots {
            let hp = stat_effective(&slot.snapshot, 3);
            let delta = (hp - slot.prev_hp_eff) as f32 / 99.0;
            slot.prev_hp_eff = hp;
            let dead = slot_is_dead(&slot.snapshot);
            any_dead |= dead;
            rewards.push(if dead { -1.0 } else { 0.1 * delta });
        }
        (rewards, any_dead)
    }
}

struct DispatchedTickBatch {
    expected_map: BTreeMap<String, u64>,
    wire_counts: Vec<u64>,
    reports: Vec<ActionDispatchReport>,
    targets: Vec<(u64, u64)>,
}

fn slot_pvp_metrics(slot: &LockstepSlot) -> PvpStepMetrics {
    PvpStepMetrics {
        prev_hp: slot.prev_hp_eff,
        hp: stat_effective(&slot.snapshot, 3),
        max_hp: stat_base(&slot.snapshot, 3).max(1),
        prayer: stat_effective(&slot.snapshot, 5),
        max_prayer: stat_base(&slot.snapshot, 5).max(1),
    }
}

fn slot_is_dead(snapshot: &GameSnapshot) -> bool {
    !snapshot.ingame() || stat_effective(snapshot, 3) <= 0 || varp_value(snapshot, 219) == 1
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
    let obs = encode_obs2196(ObsEncodeInput {
        snapshot: &slot.snapshot,
        client: &slot.client,
        tables,
        cooldowns: &slot.cooldowns,
        wilderness_level: wild,
    });
    let action_mask = compute_action_mask(&slot.snapshot, tables, &slot.cooldowns, wild);
    let tile = slot
        .snapshot
        .tile()
        .map(|(x, z, l)| WorldTile::new(x, z, l));
    SlotObservation {
        server_slot: slot.server_slot,
        obs,
        action_mask,
        hp_eff: stat_effective(&slot.snapshot, 3),
        tile,
        wilderness_level: wild,
    }
}

fn login_clients_concurrently(
    rpc: &mut LockstepRpcClient,
    template: &SharedClientTemplate,
    slot_configs: &[LockstepSlotConfig],
) -> Result<(Vec<Client>, WaitLoginReply), LockstepGymError> {
    let mut prepared = prepare_headless_clients(template, slot_configs)?;
    let total = slot_configs.len();
    let mut login_error: Option<String> = None;
    let wait_res = std::thread::scope(|scope| {
        run_scoped_login(
            scope,
            rpc,
            &mut prepared,
            slot_configs,
            total,
            &mut login_error,
        )
    });

    if let Some(err) = login_error {
        return Err(LockstepGymError::Setup(err));
    }
    Ok((prepared, wait_res?))
}

fn prepare_headless_clients(
    template: &SharedClientTemplate,
    slot_configs: &[LockstepSlotConfig],
) -> Result<Vec<Client>, LockstepGymError> {
    let mut prepared = Vec::with_capacity(slot_configs.len());
    for cfg in slot_configs {
        let mut client = template
            .prepare_client(cfg.uid, false)
            .map_err(LockstepGymError::Setup)?;
        client.set_draw(false);
        client.set_external_reconnect_owner(true);
        client.maininit();
        if client.error_loading {
            return Err(LockstepGymError::Setup(format!(
                "client maininit failed for `{}`: {}",
                cfg.username, client.last_progress_message
            )));
        }
        prepared.push(client);
    }
    Ok(prepared)
}

fn run_scoped_login<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    rpc: &'env mut LockstepRpcClient,
    prepared: &mut [Client],
    slot_configs: &[LockstepSlotConfig],
    total: usize,
    login_error: &mut Option<String>,
) -> Result<WaitLoginReply, LockstepGymError> {
    let waiter = scope.spawn(move || wait_login_sequence(rpc, total));
    for (client, cfg) in prepared.iter_mut().zip(slot_configs.iter()) {
        if let Err(err) = client.login(&cfg.username, &cfg.password, false) {
            *login_error = Some(format!("login `{}` failed: {err:?}", cfg.username));
            break;
        }
    }
    match waiter.join() {
        Ok(res) => res,
        Err(_) => Err(LockstepGymError::Setup(
            "wait_login worker panicked".to_owned(),
        )),
    }
}

fn wait_login_sequence(
    rpc: &mut LockstepRpcClient,
    total: usize,
) -> Result<WaitLoginReply, LockstepGymError> {
    let mut last = None;
    for count in 1..=total {
        last = Some(rpc.wait_login(count)?);
    }
    match last {
        Some(reply) => Ok(reply),
        None => Err(LockstepGymError::Setup("empty wait_login batch".to_owned())),
    }
}

fn initialize_logged_in_slots(
    clients: Vec<Client>,
    slot_configs: &[LockstepSlotConfig],
    login_reply: &WaitLoginReply,
) -> Result<Vec<LockstepSlot>, LockstepGymError> {
    let mut slots = Vec::with_capacity(clients.len());
    for (idx, (mut client, cfg)) in clients.into_iter().zip(slot_configs.iter()).enumerate() {
        let slot_input = SlotInput::new();
        let wire_observer = observer::bind_lockstep_observer(&mut client, &slot_input);
        let mut pump = Pump::from_gens(client.session_start_gens());
        let mut snapshot = GameSnapshot::new();
        let fallback_slot = login_reply
            .slots
            .get(idx)
            .copied()
            .unwrap_or((idx as i32) + 1);
        let target_bytes = login_reply
            .out_bytes
            .get(&fallback_slot.to_string())
            .copied()
            .unwrap_or(0);
        observer::poll_client_until_synced(
            &cfg.username,
            &mut client,
            &mut pump,
            &mut snapshot,
            SyncTarget {
                target_out_bytes: target_bytes,
                target_player_info: 1,
                target_npc_info: 1,
                require_scene_ready: true,
            },
            DEFAULT_SYNC_TIMEOUT,
        )?;
        let server_slot = if snapshot.self_slot() > 0 {
            snapshot.self_slot()
        } else {
            fallback_slot
        };
        let prev_hp_eff = stat_effective(&snapshot, 3);
        slots.push(LockstepSlot {
            username: cfg.username.clone(),
            server_slot,
            client,
            slot_input,
            wire_observer,
            pump,
            snapshot,
            cooldowns: SlotCooldowns::default(),
            prev_hp_eff,
        });
    }
    Ok(slots)
}
