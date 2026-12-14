//! Live real-time 600ms rev-289 dual-client slot driver, Tutorial Island mainland readiness,
//! batched `<= 4` `USER_EVENT`s/tick cheat provisioner, asymmetric `escape` staging, and
//! symmetric Level-81 Pure Hybrid `deathmatch` staging.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use api::interact::{self, Driver, Interactions, SendResult};
use api::prot::Send as ProtSend;
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::Client;
use host::{Pump, SlotInput};
use host_play::friendly::{canonical_friendly_key, FriendlySet};
use host_play::lockstep_gym::{
    bind_lockstep_observer, compute_action_mask_with_friendly, decode_and_dispatch_action,
    encode_obs2196, flush_outbound_wire, poll_network, queue_no_timeout, sanitize_pker_mask,
    sanitize_pvp_duel_mask, scrub_client_for_reset, ActionDispatchCtx, GymAction,
    LockstepWireObserver, Obs2196, ObsEncodeInput, SlotCooldowns, ACTION_MASK_LEN,
};
use host_play::login_readiness::{
    observed_welcome_interfaces, try_close_client_welcome, welcome_is_open,
};
use host_play::SharedClientTemplate;
use nav_planner::world::NavWorld;
use script::combat::CombatTables;

use super::loaded_policy::DuelScenario;

const TICK_WAIT_TIMEOUT: Duration = Duration::from_secs(12);
const LOGIN_RETRY_TIMEOUT: Duration = Duration::from_secs(20);
const TRAILING_PACKET_SETTLE_POLLS: usize = 3;
const RIGHT_HAND_SLOT: i32 = 3;

const ITEM_WIZARD_HAT: i32 = 579;
const ITEM_AMULET_OF_STRENGTH: i32 = 1725;
const ITEM_MAGIC_SHORTBOW: i32 = 861;
const ITEM_ZAMORAK_ROBE_TOP: i32 = 1035;
const ITEM_ZAMORAK_ROBE_BOTTOM: i32 = 1033;
const ITEM_CLIMBING_BOOTS: i32 = 3105;
const ITEM_RUNE_ARROW: i32 = 892;
const ITEM_RUNE_MED_HELM: i32 = 1147;
const ITEM_RUNE_CHAINBODY: i32 = 1113;
const ITEM_RUNE_PLATELEGS: i32 = 1079;

// Exact WildySwarm-v1 / WildyPvP-v3 Pure Tribrid worn gear (+6 Magic Atk, +16 with Staff of Fire).
const TRIBRID_WORN_IDS: [i32; 7] = [
    ITEM_WIZARD_HAT,
    ITEM_AMULET_OF_STRENGTH,
    ITEM_MAGIC_SHORTBOW,
    ITEM_ZAMORAK_ROBE_TOP,
    ITEM_ZAMORAK_ROBE_BOTTOM,
    ITEM_CLIMBING_BOOTS,
    ITEM_RUNE_ARROW,
];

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
        if client.error_loading {
            return Err(format!(
                "client maininit failed for `{username}`: {}",
                client.last_progress_message
            ));
        }
        login_with_retry(&mut client, username, password)?;
        let slot_input = SlotInput::new();
        let wire_observer = bind_lockstep_observer(&mut client, &slot_input);
        let gens = client.session_start_gens();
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
        if self.client.ingame && self.client.stream.is_some() {
            return Ok(());
        }
        self.client.out.set_observer(None);
        if self.client.ingame || self.client.stream.is_some() {
            self.client.logout();
        }
        login_with_retry(&mut self.client, &self.username, &self.password)?;
        self.wire_observer = bind_lockstep_observer(&mut self.client, &self.slot_input);
        let gens = self.client.session_start_gens();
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
            if self.client.ingame
                && self.client.scene_state == 2
                && self.client.gens.player_info > self.last_pi
                && self.client.gens.npc_info > self.last_ni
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
        self.last_pi = self.client.gens.player_info;
        self.last_ni = self.client.gens.npc_info;
        self.client.sounds_do_queue();
        for _ in 0..32 {
            self.client.move_players();
            self.client.move_npcs();
        }
        self.client.timeout_chat();
        let drain = self.pump.drain_client(&self.client);
        if drain.packet_delta > 0 {
            self.client
                .out
                .observe_tick(self.client.gens.player_info, self.client.gens.session);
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
            if self.client.scene_state == 2
                && self.client.gens.player_info > self.last_pi
                && self.client.gens.npc_info > self.last_ni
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
        let ifaces = Arc::clone(&self.client.ifaces);
        if !interact::logout(&mut self.client, &ifaces) {
            let _ = ProtSend::if_button(2458)
                .and_then(|pkt| Driver::send_packet(&mut self.client, &pkt));
        }
        self.flush_out()?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline && self.client.ingame && self.client.stream.is_some() {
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
    let mut a_done = !alice.client.ingame || alice.client.stream.is_none();
    let mut b_done = !bob.client.ingame || bob.client.stream.is_none();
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
    if !slot.client.ingame || slot.client.stream.is_none() {
        slot.settle_and_publish();
        return true;
    }
    if slot.client.scene_state == 2
        && slot.client.gens.player_info > slot.last_pi
        && slot.client.gens.npc_info > slot.last_ni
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
    // Treat any nearby spectator (e.g. Showcase camera sc_cam) as friendly so the duel opponent
    // always holds Player Rank 0 for spells (OPPLAYERT) and attacks.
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
    if !slot.client.ingame || slot.client.stream.is_none() {
        return Ok(());
    }
    slot.client.loop_cycle = i32::from(env.ep_tick).saturating_mul(30);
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

fn kit_pure_hybrid_at_safe_bank(slot: &mut LiveDuelSlot, safe_x: i32) -> Result<(), String> {
    let safe_tele = interact::tele_args(0, safe_x, 3493);
    // Exact WildySwarm-v1 / WildyPvP-v3 Pure Tribrid stats, worn gear, and slot order
    // (train_wildy_swarm_v1.py:550-613): unlocks Fire Wave (75), Earth Wave (70), Entangle (79).
    slot.run_cheat_batches(&[
        &safe_tele,
        "~clearinv inv",
        "~clearinv worn",
        "setvar zanaris 6",
        "setvar death_equiproom 80",
        "setstat attack 75",
        "setstat defence 1",
        "setstat strength 92",
        "setstat hitpoints 88",
        "setstat ranged 99",
        "setstat prayer 52",
        "setstat magic 99",
        "setvar com_mode 1",
        "setvar autocast_spell 0",
        "setvar attackstyle_magic 0",
        "setvar poison 0",
        "setvar frozen 0",
        "give bluewizhat 1",
        "give amulet_of_strength 1",
        "give magic_shortbow 1",
        "give zamrobetop 1",
        "give zamrobebottom 1",
        "give death_climbingboots 1",
        "give rune_arrow 200",
    ])?;
    slot.wear_inventory_ids(&TRIBRID_WORN_IDS)?;
    slot.run_cheat_batches(&[
        "give dragon_dagger 1",
        "give rune_scimitar 1",
        "give staff_of_fire 1",
        "give shark 4",
        "give tbwt_cooked_karambwan 2",
        "give 4doseprayerrestore 1",
        "give airrune 400",
        "give bloodrune 80",
        "give waterrune 200",
        "give earthrune 200",
        "give naturerune 60",
        "~energy",
        "setvar sa_energy 1000",
        "setvar sa_attack 0",
        "~skull 500",
    ])?;
    slot.ensure_run_orb_on()
}

fn kit_alice(alice: &mut LiveDuelSlot, spawn: WorldTile) -> Result<(), String> {
    let safe_tele = interact::tele_args(0, 3093, 3493);
    let wild_tele = interact::tele_args(spawn.level, spawn.x, spawn.z);
    alice.run_cheat_batches(&[
        &safe_tele,
        "~clearinv inv",
        "~clearinv worn",
        "~clearskull",
        "setstat attack 75",
        "setstat defence 40",
        "setstat strength 78",
        "setstat hitpoints 68",
        "setstat ranged 70",
        "setstat prayer 43",
        "setstat magic 70",
        "setvar sa_energy 1000",
        "setvar sa_attack 0",
        "setvar com_mode 1",
        "setvar poison 0",
        "setvar frozen 0",
        "give rune_med_helm 1",
        "give rune_chainbody 1",
        "give rune_platelegs 1",
    ])?;
    alice.wear_inventory_ids(&[ITEM_RUNE_MED_HELM, ITEM_RUNE_CHAINBODY, ITEM_RUNE_PLATELEGS])?;
    alice.run_cheat_batches(&[
        "give shark 1",
        "give lobster 1",
        "give tbwt_cooked_karambwan 1",
        "give 4doseprayerrestore 1",
        "~energy",
        &wild_tele,
    ])
}

fn kit_bob(bob: &mut LiveDuelSlot, spawn: WorldTile) -> Result<(), String> {
    let safe_tele = interact::tele_args(0, 3094, 3493);
    let wild_tele = interact::tele_args(spawn.level, spawn.x, spawn.z);
    bob.run_cheat_batches(&[
        &safe_tele,
        "~clearinv inv",
        "~clearinv worn",
        "setvar zanaris 6",
        "setvar death_equiproom 80",
        "setstat attack 75",
        "setstat defence 1",
        "setstat strength 92",
        "setstat hitpoints 88",
        "setstat ranged 99",
        "setstat prayer 52",
        "setstat magic 99",
        "setvar com_mode 1",
        "setvar autocast_spell 0",
        "setvar attackstyle_magic 0",
        "setvar poison 0",
        "setvar frozen 0",
        "give bluewizhat 1",
        "give amulet_of_strength 1",
        "give magic_shortbow 1",
        "give zamrobetop 1",
        "give zamrobebottom 1",
        "give death_climbingboots 1",
        "give rune_arrow 200",
    ])?;
    bob.wear_inventory_ids(&TRIBRID_WORN_IDS)?;
    bob.run_cheat_batches(&[
        "give dragon_longsword 1",
        "give staff_of_fire 1",
        "give shark 2",
        "give airrune 400",
        "give bloodrune 80",
        "give waterrune 200",
        "give earthrune 200",
        "give naturerune 60",
        "~energy",
        "setvar sa_energy 1000",
        "setvar sa_attack 0",
        "~skull 500",
        &wild_tele,
    ])
}

fn wear_one_item(snapshot: &GameSnapshot, client: &mut Client, obj_id: i32) -> Result<(), String> {
    let item = snapshot
        .inventory()
        .iter()
        .find(|it| it.def.id == obj_id)
        .ok_or_else(|| format!("missing inventory item id {obj_id} before equip"))?;
    let mut inter = Interactions::new(snapshot, client);
    if matches!(
        inter.wear_at(item.def.id, Some(item.slot)),
        SendResult::Sent { .. }
    ) {
        return Ok(());
    }
    ProtSend::opheld2(item.def.id, item.slot, item.component_id)
        .and_then(|pkt| Driver::send_packet(client, &pkt))
        .map_err(|e| format!("opheld2 wear failed for {obj_id}: {e}"))
}

fn login_with_retry(client: &mut Client, username: &str, password: &str) -> Result<(), String> {
    let deadline = Instant::now() + LOGIN_RETRY_TIMEOUT;
    loop {
        match client.login(username, password, false) {
            Ok(()) => return Ok(()),
            Err(err) if err.code == 5 && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => return Err(format!("login `{username}` failed: {err:?}")),
        }
    }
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
    host_play::lockstep_gym::snapshot_wilderness_level(world, snapshot)
}
