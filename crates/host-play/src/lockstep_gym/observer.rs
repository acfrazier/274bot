//! Outbound ISAAC wire-byte observation, `NO_TIMEOUT` tick terminators, inbound TCP byte-barrier
//! polling, and cross-episode `Client` transient-state scrubbing.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::interact::Driver;
use api::prot::Send as ProtSend;
use api::snapshot::GameSnapshot;
use client::client::client::SessionExitReason;
use client::client::Client;
use client::dash3d::client_entity::ClientEntity;
use client::io::PacketObserver;
use host::{Pump, SlotInput};

use super::LockstepGymError;

/// Exact ISAAC wire-byte observer delegating host lineage accounting to [`SlotInput`].
///
/// Counts every completed encrypted packet's wire length (opcode + variable-length prefix + body)
/// committed into `Client.out` so `step(1, expectedBytes)` waits for the exact per-slot byte total.
pub struct LockstepWireObserver {
    slot_input: Arc<SlotInput>,
    pending_bytes: AtomicU64,
    total_bytes: AtomicU64,
    pending_packets: AtomicU64,
}

impl LockstepWireObserver {
    /// Construct a wire-byte observer backed by `slot_input`.
    pub fn new(slot_input: Arc<SlotInput>) -> Arc<Self> {
        Arc::new(Self {
            slot_input,
            pending_bytes: AtomicU64::new(0),
            total_bytes: AtomicU64::new(0),
            pending_packets: AtomicU64::new(0),
        })
    }

    /// Atomically drain the pending wire-byte count accumulated since the previous flush.
    pub fn take_pending_bytes(&self) -> u64 {
        self.pending_bytes.swap(0, Ordering::AcqRel)
    }

    /// Atomically drain the pending packet count accumulated since the previous flush.
    pub fn take_pending_packets(&self) -> u64 {
        self.pending_packets.swap(0, Ordering::AcqRel)
    }

    /// Peek pending wire bytes without clearing the counter.
    pub fn pending_bytes(&self) -> u64 {
        self.pending_bytes.load(Ordering::Acquire)
    }

    /// Monotonic total of all ISAAC wire bytes observed on this session.
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes.load(Ordering::Acquire)
    }
}

impl PacketObserver for LockstepWireObserver {
    fn packet_body_length(&self, opcode: u8) -> i16 {
        PacketObserver::packet_body_length(self.slot_input.as_ref(), opcode)
    }

    fn packet_committed(&self, opcode: u8, encoded_length: usize) {
        let bytes = encoded_length as u64;
        self.pending_bytes.fetch_add(bytes, Ordering::AcqRel);
        self.total_bytes.fetch_add(bytes, Ordering::AcqRel);
        self.pending_packets.fetch_add(1, Ordering::AcqRel);
        PacketObserver::packet_committed(self.slot_input.as_ref(), opcode, encoded_length);
    }

    fn observed_tick(&self, tick: u64, session: u64) {
        PacketObserver::observed_tick(self.slot_input.as_ref(), tick, session);
    }

    fn foreign_local_input(&self) {
        PacketObserver::foreign_local_input(self.slot_input.as_ref());
    }

    fn committed_packet_count(&self) -> Option<u64> {
        PacketObserver::committed_packet_count(self.slot_input.as_ref())
    }
}

/// Bind a [`LockstepWireObserver`] onto `client.out` and initialize `slot_input`'s session revision.
pub fn bind_lockstep_observer(
    client: &mut Client,
    slot_input: &Arc<SlotInput>,
) -> Arc<LockstepWireObserver> {
    slot_input.observe_input_session(client.revision(), client.gens.session);
    let wire_observer = LockstepWireObserver::new(Arc::clone(slot_input));
    let dyn_obs: Arc<dyn PacketObserver> = wire_observer.clone();
    client.out.set_observer(Some(dyn_obs));
    wire_observer
}

/// Refresh `Client::last_response` and `Client::last_outbound` so `SERVER_TIMEOUT` (15 s) and
/// wall-clock 1 s keepalive injection never trigger during PPO/learner pauses.
pub fn refresh_watchdog_timestamps(client: &mut Client) {
    let now = Instant::now();
    client.last_response = Some(now);
    client.last_outbound = now;
}

/// Queue `ClientProt::NO_TIMEOUT` (opcode `181`, 0 body, 0 `USER_EVENT` budget) into `client.out`.
///
/// Emitted at the start of every tick's outbound batch so `NetworkPlayer.decodeIn()` always
/// consumes it before the 5-`USER_EVENT` loop cap, guaranteeing `>= 1` wire byte on noop ticks and
/// refreshing `player.lastResponse = World.currentTick` against Lost City's 100-tick idle kick.
pub fn queue_no_timeout(client: &mut Client) -> Result<(), LockstepGymError> {
    refresh_watchdog_timestamps(client);
    client.out.finish_packet();
    Driver::send_packet(client, &ProtSend::no_timeout())
        .map_err(|err| LockstepGymError::Packet(err.to_string()))?;
    client.out.finish_packet();
    Ok(())
}

/// Finalize `client.out`, verify observed ISAAC wire bytes, write them to `client.stream`, and
/// return the exact byte count flushed for `step(1, expectedBytes)`.
pub fn flush_outbound_wire(
    client: &mut Client,
    observer: &LockstepWireObserver,
) -> Result<u64, LockstepGymError> {
    refresh_watchdog_timestamps(client);
    client.out.finish_packet();
    let observed = observer.take_pending_bytes();
    let _ = observer.take_pending_packets();
    let pos = client.out.pos;
    let byte_len = pos as u64;
    if observed != byte_len {
        return Err(LockstepGymError::Packet(format!(
            "outbound ISAAC wire byte mismatch: observer counted {observed} B vs buffer pos {byte_len} B"
        )));
    }
    if pos == 0 {
        return Ok(0);
    }
    let stream = client
        .stream
        .as_mut()
        .ok_or_else(|| LockstepGymError::Packet("client TCP stream is disconnected".to_owned()))?;
    stream.write(client.out.data(), pos)?;
    client.out.pos = 0;
    refresh_watchdog_timestamps(client);
    Ok(byte_len)
}

/// Poll inbound TCP game packets, OnDemand chunks, and pending scene builds once without
/// wall-clock `game_loop()` anticheat or keepalive side effects.
pub fn poll_network(client: &mut Client) {
    refresh_watchdog_timestamps(client);
    while client.tcp_in() {}
    let _ = client.on_demand_loop();
    if client.scene_state == 1 {
        let _ = client.check_scene();
    }
}

/// Inbound TCP byte + packet-generation barrier target for one lockstep tick or reset settle cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncTarget {
    /// Target cumulative inbound TCP byte count (`outBytes[slot]` from `LOCKSTEP_SOCK`).
    pub target_out_bytes: u64,
    /// Minimum `client.gens.player_info` generation required.
    pub target_player_info: u64,
    /// Minimum `client.gens.npc_info` generation required.
    pub target_npc_info: u64,
    /// Whether `client.scene_state == 2` must also be reached before publishing `GameSnapshot`.
    pub require_scene_ready: bool,
}

pub(crate) fn stream_bytes_in(client: &Client) -> u64 {
    client.stream.as_ref().map_or(0, |s| s.bytes_in())
}

fn client_reached_target(client: &Client, target: SyncTarget) -> bool {
    let scene_ok = !target.require_scene_ready || client.scene_state == 2;
    stream_bytes_in(client) >= target.target_out_bytes
        && client.gens.player_info >= target.target_player_info
        && client.gens.npc_info >= target.target_npc_info
        && scene_ok
}

fn sync_timeout_err(username: &str, client: &Client, target: SyncTarget) -> LockstepGymError {
    LockstepGymError::SyncTimeout {
        username: username.to_owned(),
        bytes_in: stream_bytes_in(client),
        target_bytes: target.target_out_bytes,
        pi: client.gens.player_info,
        target_pi: target.target_player_info,
        ni: client.gens.npc_info,
        target_ni: target.target_npc_info,
        scene_state: client.scene_state,
    }
}

/// Poll `client` until inbound TCP bytes reach `target.target_out_bytes` (preventing `NPC_INFO` vs
/// trailing `UPDATE_STAT`/`UPDATE_INV` packet races), advance deterministic entity pose ticks once,
/// and publish a coherent [`GameSnapshot`].
pub fn poll_client_until_synced(
    username: &str,
    client: &mut Client,
    pump: &mut Pump,
    snapshot: &mut GameSnapshot,
    target: SyncTarget,
    timeout: Duration,
) -> Result<(), LockstepGymError> {
    let deadline = Instant::now() + timeout;
    loop {
        poll_network(client);
        if client_reached_target(client, target) {
            break;
        }
        if !client.ingame || client.stream.is_none() {
            if matches!(
                client.take_session_exit_reason(),
                Some(SessionExitReason::ServerLogout { .. })
            ) {
                break;
            }
            return Err(sync_timeout_err(username, client, target));
        }
        if Instant::now() >= deadline {
            return Err(sync_timeout_err(username, client, target));
        }
        std::thread::yield_now();
    }
    advance_client_tick_and_publish(client, pump, snapshot);
    Ok(())
}

/// Drain `ServerProt::LOGOUT` / TCP close when Lost City unlinked a slot from `outBytes` during
/// `processLogouts()` (`World.ts:794-848,1677-1704`), publishing the post-logout [`GameSnapshot`].
pub fn poll_client_until_logged_out(
    client: &mut Client,
    pump: &mut Pump,
    snapshot: &mut GameSnapshot,
    timeout: Duration,
) -> Result<bool, LockstepGymError> {
    let deadline = Instant::now() + timeout;
    loop {
        poll_network(client);
        if !client.ingame || client.stream.is_none() {
            if let Some(
                reason @ (SessionExitReason::ProtocolError { .. }
                | SessionExitReason::DeadServerDeadline { .. }),
            ) = client.take_session_exit_reason()
            {
                return Err(LockstepGymError::Packet(format!(
                    "unexpected session fault during logout drain: {reason}"
                )));
            }
            advance_client_tick_and_publish(client, pump, snapshot);
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::yield_now();
    }
}

fn advance_client_tick_and_publish(
    client: &mut Client,
    pump: &mut Pump,
    snapshot: &mut GameSnapshot,
) {
    client.sounds_do_queue();
    client.move_players();
    client.move_npcs();
    client.timeout_chat();
    let drain = pump.drain_client(client);
    if drain.packet_delta > 0 {
        client
            .out
            .observe_tick(client.gens.player_info, client.gens.session);
    }
    host::publish_snapshot(snapshot, client, drain);
}

fn scrub_entity(entity: &mut ClientEntity) {
    scrub_entity_combat(entity);
    scrub_entity_motion(entity);
}

fn scrub_entity_combat(entity: &mut ClientEntity) {
    entity.combat_cycle = -1000;
    entity.damage_values = [0; 4];
    entity.damage_types = [0; 4];
    entity.damage_cycles = [0; 4];
    entity.health = 0;
    entity.total_health = 0;
    entity.face_entity = -1;
    entity.face_square_x = 0;
    entity.face_square_z = 0;
    entity.chat_message = None;
    entity.chat_timer = 0;
    entity.cycle = 0;
}

fn scrub_entity_motion(entity: &mut ClientEntity) {
    entity.secondary_anim = -1;
    entity.secondary_anim_frame = 0;
    entity.secondary_anim_cycle = 0;
    entity.primary_anim = -1;
    entity.primary_anim_frame = 0;
    entity.primary_anim_cycle = 0;
    entity.primary_anim_delay = 0;
    entity.primary_anim_loop = 0;
    entity.spotanim_id = -1;
    entity.spotanim_frame = 0;
    entity.spotanim_cycle = 0;
    entity.spotanim_last_cycle = 0;
    entity.exact_move_start = 0;
    entity.exact_move_end = 0;
    entity.route_length = 0;
    entity.anim_delay_move = 0;
    entity.preanim_route_length = 0;
}

/// Scrub episode-transient combat, hitmark, projectile, minimap, and anticheat counters on a
/// persistent `Client` immediately before `reset(seed, spec)` so prior-episode `combat_cycle` or
/// `damage_cycles` timestamps never leak into the new episode's `Obs2196` vector.
pub fn scrub_client_for_reset(client: &mut Client) {
    refresh_watchdog_timestamps(client);
    client.loop_cycle = 0;
    client.minimap_flag_x = 0;
    client.minimap_flag_z = 0;
    client.try_move_path.clear();
    client.is_menu_open = false;
    client.use_mode = 0;
    client.target_mode = 0;
    client.selected_area = 0;
    client.selected_cycle = 0;
    client.cross_mode = 0;
    client.cross_cycle = 0;
    client.dialog_input_open = false;
    client.oplogic1 = 0;
    client.oplogic2 = 0;
    client.oplogic3 = 0;
    client.oplogic4 = 0;
    client.oplogic5 = 0;
    client.oplogic6 = 0;
    client.oplogic7 = 0;
    client.oplogic8 = 0;
    client.oplogic9 = 0;
    client.cyclelogic2 = 0;
    client.cyclelogic6 = 0;
    client.projectiles.clear();
    client.spotanims.clear();
    scrub_all_client_entities(client);
}

fn scrub_all_client_entities(client: &mut Client) {
    if let Some(local) = client.local_player.as_mut() {
        scrub_entity(&mut local.entity);
    }
    for player in client.players.iter_mut().flatten() {
        scrub_entity(&mut player.entity);
    }
    for npc in client.npc.iter_mut().flatten() {
        scrub_entity(&mut npc.entity);
    }
}
