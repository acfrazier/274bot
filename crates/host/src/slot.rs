//! Per-slot drain pump: diffs `Client.gens` across 20 ms frames to
//! synthesize `on_server_tick` and to mark which snapshot families changed.
//!
//! Pure counter tests cover the diff; host integration tests feed real
//! decoded packets and successful mock handshakes through `drain_client`.

use api::ClientGens;
use client_adapter::Client;

/// Outcome of one drain. Packet count is independent of dirty families.
/// Intermediate states in a multi-packet drain are not separately observed.
#[derive(Clone, Copy)]
pub struct DrainResult {
    pub packet_delta: u64,
    /// Monotonic instant at which applied packets were observed after draining.
    pub received_at: std::time::Instant,
    pub npc_rows_coherent: bool,
    pub session_changed: bool,
    pub gens: ClientGens,
    pub dirty: DirtyFamilies,
}

/// A `PLAYER_INFO` applied this drain — synthesize `on_server_tick` (274 has
/// no tick-end packet; the dedicated packet counter is the tick edge).
pub fn should_emit_tick(packet_delta: u64) -> bool {
    packet_delta != 0
}

/// Snapshot families; each field is true when that family's gen moved
/// between two snapshots.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirtyFamilies {
    pub npc: bool,
    pub player: bool,
    pub inv: bool,
    pub varp: bool,
    pub stat: bool,
    pub chat: bool,
    pub scene: bool,
    pub iface: bool,
    pub camera: bool,
    pub map_flag: bool,
    pub world: bool,
}

impl DirtyFamilies {
    /// True if any family gen moved.
    pub fn any(self) -> bool {
        self.npc
            || self.player
            || self.inv
            || self.varp
            || self.stat
            || self.chat
            || self.scene
            || self.iface
            || self.camera
            || self.map_flag
            || self.world
    }
}

/// Families whose generation moved from `last` to `current`.
pub fn dirty_families(last: ClientGens, current: ClientGens) -> DirtyFamilies {
    DirtyFamilies {
        npc: last.npc != current.npc,
        player: last.player != current.player,
        inv: last.inv != current.inv,
        varp: last.varp != current.varp,
        stat: last.stat != current.stat,
        chat: last.chat != current.chat,
        scene: last.scene != current.scene,
        iface: last.iface != current.iface,
        camera: last.camera != current.camera,
        map_flag: last.map_flag != current.map_flag,
        world: last.world != current.world,
    }
}

/// Per-slot generation tracker. One per slot thread; `drain` is fed the
/// client's `gens` after each `mainloop` pass and commits the new snapshot.
#[derive(Default)]
pub struct Pump {
    last: ClientGens,
}

impl Pump {
    pub fn new() -> Self {
        Self::default()
    }

    /// Begin observing an already-established client session without
    /// replaying lifetime generations from earlier sessions.
    pub fn from_gens(gens: ClientGens) -> Self {
        Self { last: gens }
    }

    /// Observe a real client, excluding packets from before a successful
    /// reconnect even when the same frame also decoded newer packets.
    pub fn drain_client(&mut self, client: &Client) -> DrainResult {
        self.drain(client.api_gens(), client.api_session_start_gens())
    }

    /// Diff `gens` against this slot's previous snapshot, rebasing to the
    /// supplied session watermark when the session changed. The watermark is
    /// also used to determine whether NPC rows match the newest PLAYER_INFO.
    pub fn drain(&mut self, gens: ClientGens, session_start_gens: ClientGens) -> DrainResult {
        self.drain_at(gens, session_start_gens, std::time::Instant::now())
    }

    /// Observe a drain at its monotonic receive-observation instant.
    pub fn drain_at(
        &mut self,
        gens: ClientGens,
        session_start_gens: ClientGens,
        received_at: std::time::Instant,
    ) -> DrainResult {
        let session_changed = self.last.session != gens.session;
        if session_changed {
            self.last = session_start_gens;
        }
        let previous = self.last;
        let dirty = dirty_families(previous, gens);
        let packet_delta = api::tick_health::packet_delta(
            previous.session,
            previous.player_info,
            gens.session,
            gens.player_info,
            session_start_gens.player_info,
        );
        let npc_rows_coherent = gens.npc_info.wrapping_sub(session_start_gens.npc_info)
            == gens
                .player_info
                .wrapping_sub(session_start_gens.player_info);
        self.last = gens;
        DrainResult {
            packet_delta,
            received_at,
            npc_rows_coherent,
            session_changed,
            gens,
            dirty,
        }
    }

    /// The snapshot committed by the most recent [`Pump::drain`].
    pub fn last(&self) -> ClientGens {
        self.last
    }

    /// Families whose gen moved versus uncommitted `gens`. Call **before**
    /// `drain`. After `drain` has committed `last`, this is empty — use
    /// [`DrainResult::dirty`] instead.
    pub fn dirty(&self, gens: ClientGens) -> DirtyFamilies {
        dirty_families(self.last, gens)
    }
}
