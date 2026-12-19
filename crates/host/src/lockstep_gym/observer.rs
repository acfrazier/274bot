//! Outbound ISAAC wire-byte observation, `NO_TIMEOUT` tick terminators, inbound TCP byte-barrier
//! polling, and cross-episode `Client` transient-state scrubbing.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::{Pump, SlotInput};
use api::interact::Driver;
use api::snapshot::GameSnapshot;
use client_adapter::client_types::SessionExitReason;
use client_adapter::io::PacketObserver;
use client_adapter::Client;

pub use super::action::{queue_no_timeout, refresh_watchdog_timestamps};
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
    slot_input.observe_input_session(client.revision(), client.api_gens().session);
    let wire_observer = LockstepWireObserver::new(Arc::clone(slot_input));
    let dyn_obs: Arc<dyn PacketObserver> = wire_observer.clone();
    client.set_outbound_observer(Some(dyn_obs));
    wire_observer
}

/// Finalize `client.out`, verify observed ISAAC wire bytes, write them to `client.stream`, and
/// return the exact byte count flushed for `step(1, expectedBytes)`.
pub fn flush_outbound_wire(
    client: &mut Client,
    observer: &LockstepWireObserver,
) -> Result<u64, LockstepGymError> {
    refresh_watchdog_timestamps(client);
    Driver::finish_pending_packet(client);
    let observed = observer.take_pending_bytes();
    let _ = observer.take_pending_packets();
    let pos = client.outbound_len();
    let byte_len = pos as u64;
    if observed != byte_len {
        return Err(LockstepGymError::Packet(format!(
            "outbound ISAAC wire byte mismatch: observer counted {observed} B vs buffer pos {byte_len} B"
        )));
    }
    if pos == 0 {
        return Ok(0);
    }
    client.write_outbound().ok_or_else(|| {
        LockstepGymError::Packet("client TCP stream is disconnected".to_owned())
    })??;
    client.discard_outbound();
    refresh_watchdog_timestamps(client);
    Ok(byte_len)
}

/// Poll inbound TCP game packets, OnDemand chunks, and pending scene builds once without
/// wall-clock `game_loop()` anticheat or keepalive side effects.
pub fn poll_network(client: &mut Client) {
    refresh_watchdog_timestamps(client);
    client.pump_network();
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
    client.stream_traffic().map_or(0, |(bytes_in, _)| bytes_in)
}

fn client_reached_target(client: &Client, target: SyncTarget) -> bool {
    let scene_ok = !target.require_scene_ready || client.scene_state() == 2;
    stream_bytes_in(client) >= target.target_out_bytes
        && client.api_gens().player_info >= target.target_player_info
        && client.api_gens().npc_info >= target.target_npc_info
        && scene_ok
}

fn sync_timeout_err(username: &str, client: &Client, target: SyncTarget) -> LockstepGymError {
    LockstepGymError::SyncTimeout {
        username: username.to_owned(),
        bytes_in: stream_bytes_in(client),
        target_bytes: target.target_out_bytes,
        pi: client.api_gens().player_info,
        target_pi: target.target_player_info,
        ni: client.api_gens().npc_info,
        target_ni: target.target_npc_info,
        scene_state: client.scene_state(),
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
        if !client.ingame() || !client.stream_connected() {
            if matches!(
                client.take_session_exit_reason(),
                Some(SessionExitReason::ServerLogout { .. })
            ) {
                break;
            }
            return Err(sync_timeout_err(username, client, target));
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(sync_timeout_err(username, client, target));
        }
        park_lockstep_socket(client, deadline.saturating_duration_since(now));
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
        if !client.ingame() || !client.stream_connected() {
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
        let now = Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        park_lockstep_socket(client, deadline.saturating_duration_since(now));
    }
}

fn park_lockstep_socket(client: &mut Client, remaining: Duration) {
    let wait = remaining.min(Duration::from_millis(5));
    let _ = crate::slot_cadence::park(client, None, true, wait);
}

fn advance_client_tick_and_publish(
    client: &mut Client,
    pump: &mut Pump,
    snapshot: &mut GameSnapshot,
) {
    client.advance_lockstep_tick();
    let drain = pump.drain_client(client);
    if drain.packet_delta > 0 {
        let gens = client.api_gens();
        client.observe_outbound_tick(gens.player_info, gens.session);
    }
    crate::publish_snapshot(snapshot, client, drain);
}

/// Scrub episode-transient combat, hitmark, projectile, minimap, and anticheat counters on a
/// persistent `Client` immediately before `reset(seed, spec)` so prior-episode `combat_cycle` or
/// `damage_cycles` timestamps never leak into the new episode's `Obs2196` vector.
pub fn scrub_client_for_reset(client: &mut Client) {
    refresh_watchdog_timestamps(client);
    client.scrub_episode_state();
}
