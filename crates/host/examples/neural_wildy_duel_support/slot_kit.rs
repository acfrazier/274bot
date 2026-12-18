//! Live real-time 600ms rev-289 dual-client slot driver, Tutorial Island mainland readiness,
//! batched `<= 4` `USER_EVENT`s/tick cheat provisioner, asymmetric `escape` staging, and
//! symmetric Level-81 Pure Hybrid `deathmatch` staging.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use api::interact::{self, Driver};
use api::prot::Send as ProtSend;
use api::snapshot::{GameSnapshot, WorldTile};
use client_adapter::Client;
use host::friendly::{canonical_friendly_key, FriendlySet};
use host::lockstep_gym::{
    bind_lockstep_observer, compute_action_mask_with_friendly, decode_and_dispatch_action,
    encode_obs2196, flush_outbound_wire, poll_network, queue_no_timeout, sanitize_pker_mask,
    sanitize_pvp_duel_mask, scrub_client_for_reset, ActionDispatchCtx, GymAction,
    LockstepWireObserver, Obs2196, ObsEncodeInput, SlotCooldowns, ACTION_MASK_LEN,
};
use host::login_readiness::{
    observed_welcome_interfaces, try_close_client_welcome, welcome_is_open,
};
use host::SharedClientTemplate;
use host::{Pump, SlotInput};
use nav_planner::world::NavWorld;
use script::combat::CombatTables;

use super::loaded_policy::DuelScenario;

#[path = "slot_kit_kit.rs"]
mod kit;
use kit::{kit_alice, kit_bob, kit_pure_hybrid_at_safe_bank, login_with_retry, wear_one_item};

const TICK_WAIT_TIMEOUT: Duration = Duration::from_secs(12);
pub(super) const LOGIN_RETRY_TIMEOUT: Duration = Duration::from_secs(20);
const TRAILING_PACKET_SETTLE_POLLS: usize = 3;
const RIGHT_HAND_SLOT: i32 = 3;

/// Face-to-face Edgeville Wilderness spawn tile for Alice in `--scenario deathmatch`.
pub const DEATHMATCH_ALICE_SPAWN: WorldTile = WorldTile {
    x: 3128,
    z: 3558,
    level: 0,
};

/// Face-to-face Edgeville Wilderness spawn tile for Bob in `--scenario deathmatch`.
pub const DEATHMATCH_BOB_SPAWN: WorldTile = WorldTile {
    x: 3130,
    z: 3558,
    level: 0,
};

/// One persistent real `274bot` `Client` slot connected to a real-time rev-289 server.
pub struct LiveDuelSlot {
    /// In-game username.
    pub username: String,
    password: String,
    /// Underlying headless `Client`.
    pub client: Client,
    slot_input: Arc<SlotInput>,
    wire_observer: Arc<LockstepWireObserver>,
    pump: Pump,
    /// Latest drained `GameSnapshot`.
    pub snapshot: GameSnapshot,
    /// Host-tracked combat & logout cooldown schedule.
    pub cooldowns: SlotCooldowns,
    last_pi: u64,
    last_ni: u64,
}

impl LiveDuelSlot {
    /// Prepare, `maininit()`, log in to the rev-289 server, and ensure mainland UI readiness (`tutorial=1000`).
    pub fn connect_and_ready(
        template: &SharedClientTemplate,
        username: &str,
        password: &str,
        uid: i32,
    ) -> Result<Self, String> {
        let mut client = template.prepare_client(uid, false)?;
        client.set_draw(false);
        client.set_external_reconnect_owner(true);
        client.maininit();
        if client.error_loading() {
            return Err(format!(
                "client maininit failed for `{username}`: {}",
                client.last_progress_message()
            ));
        }
        login_with_retry(&mut client, username, password)?;
        let slot_input = SlotInput::new();
        let wire_observer = bind_lockstep_observer(&mut client, &slot_input);
        let gens = client.api_session_start_gens();
        let mut slot = Self {
            username: username.to_owned(),
            password: password.to_owned(),
            client,
            slot_input,
            wire_observer,
            pump: Pump::from_gens(gens),
            snapshot: GameSnapshot::new(),
            cooldowns: SlotCooldowns::default(),
            last_pi: gens.player_info,
            last_ni: gens.npc_info,
        };
        slot.await_initial_scene()?;
        slot.ensure_mainland_ready()?;
        Ok(slot)
    }

    /// Reconnect if a previous duel ended via Alice's clean `IF_BUTTON 2458` logout.
    pub fn ensure_logged_in(&mut self) -> Result<(), String> {
        if self.client.ingame() && self.client.as_raw().stream.is_some() {
            return Ok(());
        }
        self.client.set_outbound_observer(None);
        if self.client.ingame() || self.client.as_raw().stream.is_some() {
            self.client.logout();
        }
        login_with_retry(&mut self.client, &self.username, &self.password)?;
        self.wire_observer = bind_lockstep_observer(&mut self.client, &self.slot_input);
        let gens = self.client.api_session_start_gens();
        self.pump = Pump::from_gens(gens);
        self.snapshot = GameSnapshot::new();
        self.last_pi = gens.player_info;
        self.last_ni = gens.npc_info;
        self.await_initial_scene()?;
        self.dismiss_welcome_if_open()?;
        Ok(())
    }

    fn await_initial_scene(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + LOGIN_RETRY_TIMEOUT;
        while Instant::now() < deadline {
            poll_network(&mut self.client);
            if self.client.ingame()
                && self.client.scene_state() == 2
                && self.client.api_gens().player_info > self.last_pi
                && self.client.api_gens().npc_info > self.last_ni
            {
                self.settle_and_publish();
                return Ok(());
            }
            thread::sleep(Duration::from_millis(5));
        }
        Err(format!(
            "`{}` timed out waiting for scene_state == 2",
            self.username
        ))
    }

    fn settle_and_publish(&mut self) {
        for _ in 0..TRAILING_PACKET_SETTLE_POLLS {
            thread::sleep(Duration::from_millis(1));
            poll_network(&mut self.client);
        }
        self.last_pi = self.client.api_gens().player_info;
        self.last_ni = self.client.api_gens().npc_info;
        let raw = self.client.as_raw_mut();
        raw.sounds_do_queue();
        for _ in 0..32 {
            raw.move_players();
            raw.move_npcs();
        }
        raw.timeout_chat();
        let drain = self.pump.drain_client(&self.client);
        if drain.packet_delta > 0 {
            self.client.as_raw().out.observe_tick(
                self.client.api_gens().player_info,
                self.client.api_gens().session,
            );
        }
        host::publish_snapshot(&mut self.snapshot, &self.client, drain);
    }

    fn flush_out(&mut self) -> Result<(), String> {
        queue_no_timeout(&mut self.client).map_err(|e| e.to_string())?;
        let _ = flush_outbound_wire(&mut self.client, &self.wire_observer)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn dismiss_welcome_if_open(&mut self) -> Result<(), String> {
        for _ in 0..4 {
            let (welcome, visible) = observed_welcome_interfaces(&self.client);
            if !welcome_is_open(welcome, visible) {
                return Ok(());
            }
            let _ = try_close_client_welcome(&self.snapshot, &mut self.client);
            self.flush_out()?;
            self.await_raw_tick()?;
        }
        Ok(())
    }

    fn await_raw_tick(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + TICK_WAIT_TIMEOUT;
        while Instant::now() < deadline {
            poll_network(&mut self.client);
            if self.client.scene_state() == 2
                && self.client.api_gens().player_info > self.last_pi
                && self.client.api_gens().npc_info > self.last_ni
            {
                self.settle_and_publish();
                return Ok(());
            }
            thread::sleep(Duration::from_millis(2));
        }
        Err(format!("`{}` raw tick wait timed out", self.username))
    }

    fn ensure_mainland_ready(&mut self) -> Result<(), String> {
        self.dismiss_welcome_if_open()?;
        let inv_tab_ready = self
            .snapshot
            .side_tabs()
            .iter()
            .any(|t| t.index == 3 && t.available);
        let magic_tab_ready = self
            .snapshot
            .side_tabs()
            .iter()
            .any(|t| t.index == 6 && t.available);
        if !inv_tab_ready || !magic_tab_ready {
            interact::mainland_hop(&mut self.client);
            self.flush_out()?;
            self.await_raw_tick()?;
            self.relog_for_mainland_tabs()?;
        }
        let _ = interact::cheat(&mut self.client, "setvar tutorial 1000");
        self.flush_out()?;
        self.await_raw_tick()
    }

    fn relog_for_mainland_tabs(&mut self) -> Result<(), String> {
        let ifaces = Arc::clone(self.client.ifaces());
        if !client_adapter::logout(&mut self.client, &ifaces) {
            let _ = ProtSend::if_button(2458)
                .and_then(|pkt| Driver::send_packet(&mut self.client, &pkt));
        }
        self.flush_out()?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline
            && self.client.ingame()
            && self.client.as_raw().stream.is_some()
        {
            poll_network(&mut self.client);
            thread::sleep(Duration::from_millis(10));
        }
        self.ensure_logged_in()
    }

    fn run_cheat_batches(&mut self, commands: &[&str]) -> Result<(), String> {
        for batch in commands.chunks(4) {
            for cmd in batch {
                if !interact::cheat(&mut self.client, cmd).is_sent() {
                    return Err(format!("cheat `{cmd}` refused on slot `{}`", self.username));
                }
            }
            self.flush_out()?;
            self.await_raw_tick()?;
        }
        Ok(())
    }

    fn clear_active_prayers(&mut self, tables: &CombatTables) -> Result<(), String> {
        let active_buttons: Vec<i32> = tables
            .selected()
            .prayers()
            .iter()
            .filter(|p| varp_of(&self.snapshot, p.varp) != 0)
            .map(|p| p.button_com)
            .collect();
        for batch in active_buttons.chunks(4) {
            for &com_id in batch {
                let _ = ProtSend::if_button(com_id)
                    .and_then(|pkt| Driver::send_packet(&mut self.client, &pkt));
            }
            self.flush_out()?;
            self.await_raw_tick()?;
        }
        Ok(())
    }

    fn wear_inventory_ids(&mut self, ids: &[i32]) -> Result<(), String> {
        for batch in ids.chunks(4) {
            for &target_id in batch {
                wear_one_item(&self.snapshot, &mut self.client, target_id)?;
            }
            self.flush_out()?;
            self.await_raw_tick()?;
        }
        Ok(())
    }

    fn ensure_run_orb_on(&mut self) -> Result<(), String> {
        if varp_of(&self.snapshot, 173) != 1 {
            let _ = interact::set_run(&mut self.client, true);
            self.flush_out()?;
            self.await_raw_tick()?;
        }
        Ok(())
    }
}

/// Wait for both active duel slots to advance one synchronized 600ms server tick.
pub fn wait_both_next_tick(
    alice: &mut LiveDuelSlot,
    bob: &mut LiveDuelSlot,
    tables: &CombatTables,
) -> Result<(), String> {
    let deadline = Instant::now() + TICK_WAIT_TIMEOUT;
    let mut a_done = !alice.client.ingame() || alice.client.as_raw().stream.is_none();
    let mut b_done = !bob.client.ingame() || bob.client.as_raw().stream.is_none();
    while !(a_done && b_done) {
        if Instant::now() >= deadline {
            return Err("timed out waiting for synchronized 600ms rev-289 server tick".to_owned());
        }
        if !a_done {
            a_done = poll_slot_ready(alice, tables);
        }
        if !b_done {
            b_done = poll_slot_ready(bob, tables);
        }
        if !(a_done && b_done) {
            thread::sleep(Duration::from_millis(2));
        }
    }
    Ok(())
}

fn poll_slot_ready(slot: &mut LiveDuelSlot, tables: &CombatTables) -> bool {
    poll_network(&mut slot.client);
    if !slot.client.ingame() || slot.client.as_raw().stream.is_none() {
        slot.settle_and_publish();
        return true;
    }
    if slot.client.scene_state() == 2
        && slot.client.api_gens().player_info > slot.last_pi
        && slot.client.api_gens().npc_info > slot.last_ni
    {
        slot.settle_and_publish();
        slot.cooldowns.observe_post_tick(&slot.snapshot, tables);
        return true;
    }
    false
}

/// Encode `(Obs2196, mask[51])` for Alice and Bob with scenario-appropriate legality masking.
pub fn observe_pair_for_scenario(
    alice: &LiveDuelSlot,
    bob: &LiveDuelSlot,
    scenario: DuelScenario,
    tables: &CombatTables,
    world: Option<&NavWorld>,
) -> (
    Obs2196,
    [bool; ACTION_MASK_LEN],
    Obs2196,
    [bool; ACTION_MASK_LEN],
) {
    let w_a = wilderness_level(world, &alice.snapshot);
    let w_b = wilderness_level(world, &bob.snapshot);
    let friendly_a = spectator_friendly_set(&alice.snapshot, &bob.username);
    let friendly_b = spectator_friendly_set(&bob.snapshot, &alice.username);
    let obs_a = encode_obs2196(ObsEncodeInput {
        snapshot: &alice.snapshot,
        client: &alice.client,
        tables,
        cooldowns: &alice.cooldowns,
        wilderness_level: w_a,
        friendly: Some(&friendly_a),
    });
    let mut mask_a = compute_action_mask_with_friendly(
        &alice.snapshot,
        tables,
        &alice.cooldowns,
        w_a,
        Some(&friendly_a),
    );
    let obs_b = encode_obs2196(ObsEncodeInput {
        snapshot: &bob.snapshot,
        client: &bob.client,
        tables,
        cooldowns: &bob.cooldowns,
        wilderness_level: w_b,
        friendly: Some(&friendly_b),
    });
    let mut mask_b = compute_action_mask_with_friendly(
        &bob.snapshot,
        tables,
        &bob.cooldowns,
        w_b,
        Some(&friendly_b),
    );
    match scenario {
        DuelScenario::Escape => mask_b = sanitize_pker_mask(&mask_b),
        DuelScenario::Deathmatch => {
            sanitize_pvp_duel_mask(&obs_a, &mut mask_a);
            sanitize_pvp_duel_mask(&obs_b, &mut mask_b);
        }
    }
    (obs_a, mask_a, obs_b, mask_b)
}

/// Per-tick immutable collaborators passed into [`dispatch_pair_actions`].
#[derive(Clone, Copy)]
pub struct TickDispatchEnv<'a> {
    /// Episode-relative tick counter.
    pub ep_tick: u16,
    /// Rev-289 combat tables.
    pub tables: &'a CombatTables,
    /// Optional loaded navigation world.
    pub world: Option<&'a NavWorld>,
}

fn spectator_friendly_set(snapshot: &GameSnapshot, opponent_name: &str) -> FriendlySet {
    let opp_key = canonical_friendly_key(opponent_name);
    let spectators = snapshot.players().iter().filter_map(|p| {
        let name = p.actor.name.as_deref()?;
        if canonical_friendly_key(name) == opp_key {
            None
        } else {
            Some(name)
        }
    });
    FriendlySet::from_names(spectators)
}

/// Dispatch one joint `[action_alice, action_bob]` pair and flush encrypted wire bytes.
pub fn dispatch_pair_actions(
    alice: &mut LiveDuelSlot,
    bob: &mut LiveDuelSlot,
    actions: [GymAction; 2],
    env: TickDispatchEnv<'_>,
) -> Result<(), String> {
    let bob_name = bob.username.clone();
    let alice_name = alice.username.clone();
    dispatch_one(alice, &bob_name, actions[0], env)?;
    dispatch_one(bob, &alice_name, actions[1], env)
}

fn dispatch_one(
    slot: &mut LiveDuelSlot,
    opponent_name: &str,
    action: GymAction,
    env: TickDispatchEnv<'_>,
) -> Result<(), String> {
    if !slot.client.ingame() || slot.client.as_raw().stream.is_none() {
        return Ok(());
    }
    slot.client
        .set_loop_cycle(i32::from(env.ep_tick).saturating_mul(30));
    slot.cooldowns.episode_tick = env.ep_tick;
    let wild = wilderness_level(env.world, &slot.snapshot);
    let friendly = spectator_friendly_set(&slot.snapshot, opponent_name);
    let _ = decode_and_dispatch_action(
        action,
        ActionDispatchCtx {
            client: &mut slot.client,
            snapshot: &slot.snapshot,
            tables: env.tables,
            cooldowns: &mut slot.cooldowns,
            wilderness_level: wild,
            world: env.world,
            retreat_anchor: None,
            friendly: Some(&friendly),
        },
    )
    .map_err(|e| e.to_string())?;
    let _ =
        flush_outbound_wire(&mut slot.client, &slot.wire_observer).map_err(|e| e.to_string())?;
    Ok(())
}

/// Provision Alice (Lvl 81 Prey) & Bob (Lvl 81 Hybrid PKer), teleport to `alice_spawn` / `1` south,
/// and fire Bob's opening MSB ambush shot so combat cooldowns & `Obs2196` start engaged.
pub fn provision_and_stage_duel(
    alice: &mut LiveDuelSlot,
    bob: &mut LiveDuelSlot,
    alice_spawn: WorldTile,
    tables: &CombatTables,
    world: Option<&NavWorld>,
) -> Result<(), String> {
    alice.ensure_logged_in()?;
    bob.ensure_logged_in()?;
    await_post_death_settle(alice, bob, tables)?;

    alice.clear_active_prayers(tables)?;
    bob.clear_active_prayers(tables)?;

    kit_alice(alice, alice_spawn)?;
    let bob_spawn = WorldTile::new(alice_spawn.x, alice_spawn.z - 1, alice_spawn.level);
    kit_bob(bob, bob_spawn)?;
    scrub_client_for_reset(&mut alice.client);
    scrub_client_for_reset(&mut bob.client);
    align_pair_to_live_tick_edge(alice, bob, tables)?;

    alice.cooldowns = SlotCooldowns::default();
    bob.cooldowns = SlotCooldowns::default();
    alice.cooldowns.logout_ready_at = 16;

    let env0 = TickDispatchEnv {
        ep_tick: 0,
        tables,
        world,
    };
    let open_shot = GymAction {
        combat_op: 1,
        ..GymAction::NOOP
    };
    dispatch_pair_actions(alice, bob, [GymAction::NOOP, open_shot], env0)?;
    wait_both_next_tick(alice, bob, tables)?;
    dispatch_pair_actions(alice, bob, [GymAction::NOOP, GymAction::NOOP], env0)?;
    wait_both_next_tick(alice, bob, tables)?;
    alice.cooldowns.episode_tick = 0;
    alice.cooldowns.logout_ready_at = 16;
    bob.cooldowns.episode_tick = 0;
    Ok(())
}

/// Provision BOTH Alice and Bob as symmetric Level-81 Pure Hybrids at Edgeville bank, then
/// teleport them simultaneously face-to-face to `(3128, 3558)` vs `(3130, 3558)`.
pub fn provision_and_stage_deathmatch(
    alice: &mut LiveDuelSlot,
    bob: &mut LiveDuelSlot,
    tables: &CombatTables,
) -> Result<(), String> {
    alice.ensure_logged_in()?;
    bob.ensure_logged_in()?;
    await_post_death_settle(alice, bob, tables)?;

    alice.clear_active_prayers(tables)?;
    bob.clear_active_prayers(tables)?;

    kit_pure_hybrid_at_safe_bank(alice, 3093)?;
    kit_pure_hybrid_at_safe_bank(bob, 3094)?;

    scrub_client_for_reset(&mut alice.client);
    scrub_client_for_reset(&mut bob.client);
    teleport_pair_simultaneously(
        alice,
        DEATHMATCH_ALICE_SPAWN,
        bob,
        DEATHMATCH_BOB_SPAWN,
        tables,
    )?;
    alice.cooldowns = fresh_slot_cooldowns(&alice.snapshot);
    bob.cooldowns = fresh_slot_cooldowns(&bob.snapshot);
    Ok(())
}

fn fresh_slot_cooldowns(snapshot: &GameSnapshot) -> SlotCooldowns {
    let last_anim_serial = snapshot
        .local_player()
        .and_then(|lp| lp.animation_update)
        .map(|a| a.serial);
    SlotCooldowns {
        last_anim_serial,
        ..SlotCooldowns::default()
    }
}

fn teleport_pair_simultaneously(
    alice: &mut LiveDuelSlot,
    a_tile: WorldTile,
    bob: &mut LiveDuelSlot,
    b_tile: WorldTile,
    tables: &CombatTables,
) -> Result<(), String> {
    let a_tele = interact::tele_args(a_tile.level, a_tile.x, a_tile.z);
    let b_tele = interact::tele_args(b_tile.level, b_tile.x, b_tile.z);
    if !interact::cheat(&mut alice.client, &a_tele).is_sent() {
        return Err(format!(
            "teleport cheat `{a_tele}` refused on `{}`",
            alice.username
        ));
    }
    if !interact::cheat(&mut bob.client, &b_tele).is_sent() {
        return Err(format!(
            "teleport cheat `{b_tele}` refused on `{}`",
            bob.username
        ));
    }
    alice.flush_out()?;
    bob.flush_out()?;
    wait_both_next_tick(alice, bob, tables)?;
    align_pair_to_live_tick_edge(alice, bob, tables)
}

fn await_post_death_settle(
    alice: &mut LiveDuelSlot,
    bob: &mut LiveDuelSlot,
    tables: &CombatTables,
) -> Result<(), String> {
    align_pair_to_live_tick_edge(alice, bob, tables)?;
    for _ in 0..14 {
        let a_ok = stat_eff(&alice.snapshot, 3) > 0 && varp_of(&alice.snapshot, 219) == 0;
        let b_ok = stat_eff(&bob.snapshot, 3) > 0 && varp_of(&bob.snapshot, 219) == 0;
        if a_ok && b_ok {
            return Ok(());
        }
        alice.flush_out()?;
        bob.flush_out()?;
        wait_both_next_tick(alice, bob, tables)?;
    }
    Ok(())
}

fn align_pair_to_live_tick_edge(
    alice: &mut LiveDuelSlot,
    bob: &mut LiveDuelSlot,
    tables: &CombatTables,
) -> Result<(), String> {
    poll_network(&mut alice.client);
    alice.settle_and_publish();
    poll_network(&mut bob.client);
    bob.settle_and_publish();
    alice.flush_out()?;
    bob.flush_out()?;
    wait_both_next_tick(alice, bob, tables)
}

/// Worn right-hand weapon object ID (`slot == 3`), if any.
pub fn worn_right_hand(snapshot: &GameSnapshot) -> Option<i32> {
    snapshot
        .equipment()
        .iter()
        .find(|it| it.slot == RIGHT_HAND_SLOT && it.def.id >= 0)
        .map(|it| it.def.id)
}

/// Effective skill level on `snapshot` (`0` Attack .. `6` Magic).
pub fn stat_eff(snapshot: &GameSnapshot, index: i32) -> i32 {
    snapshot
        .stats()
        .iter()
        .find(|s| s.index == index)
        .map_or(0, |s| s.effective)
}

/// Base skill level on `snapshot` (`0` Attack .. `6` Magic).
pub fn stat_base_lvl(snapshot: &GameSnapshot, index: i32) -> i32 {
    snapshot
        .stats()
        .iter()
        .find(|s| s.index == index)
        .map_or(1, |s| s.base)
}

/// Read varp value `index` from `snapshot` (`0` if absent).
pub fn varp_of(snapshot: &GameSnapshot, index: i32) -> i32 {
    snapshot
        .varps()
        .iter()
        .find(|v| v.index == index)
        .map_or(0, |v| v.value)
}

fn wilderness_level(world: Option<&NavWorld>, snapshot: &GameSnapshot) -> i32 {
    host::lockstep_gym::snapshot_wilderness_level(world, snapshot)
}
