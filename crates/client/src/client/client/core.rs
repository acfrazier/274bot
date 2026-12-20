// Shared client state and protocol value types.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
// Downstream crates (Fairy Ring) match on this: a new kind of failure must not break them.
#[non_exhaustive]
pub enum AssetFetchError {
    Connection,
    Checksum,
    /// The response ended before the body was whole: shorter than its
    /// `Content-Length`, or cut by a broken connection with no length and
    /// no check of its own to show it whole. A failure of the connection.
    Incomplete,
}

impl AssetFetchError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Connection | Self::Incomplete => "connection problem",
            Self::Checksum => "checksum problem",
        }
    }
}

/// `PlayerUpdate` mask enum from client-ts `dash3d/ClientPlayer.ts`.
pub(crate) mod player_update {
    pub const APPEARANCE: i32 = 0x1;
    pub const ANIM: i32 = 0x2;
    pub const FACEENTITY: i32 = 0x4;
    pub const SAY: i32 = 0x8;
    pub const HITMARK: i32 = 0x10;
    pub const FACESQUARE: i32 = 0x20;
    pub const CHAT: i32 = 0x40;
    pub const BIG_UPDATE: i32 = 0x80;
    pub const SPOTANIM: i32 = 0x100;
    pub const EXACTMOVE: i32 = 0x200;
    pub const HITMARK2: i32 = 0x400;
}

/// `NpcUpdate` mask enum from client-ts `dash3d/ClientNpc.ts`.
pub(crate) mod npc_update {
    pub const HITMARK2: i32 = 0x1;
    pub const ANIM: i32 = 0x2;
    pub const FACEENTITY: i32 = 0x4;
    pub const SAY: i32 = 0x8;
    pub const HITMARK: i32 = 0x10;
    pub const CHANGETYPE: i32 = 0x20;
    pub const SPOTANIM: i32 = 0x40;
    pub const FACESQUARE: i32 = 0x80;
}

/// Packet-family and lifecycle generations the host reads between polls.
/// `handle_packet` bumps one state family per applied packet; `REBUILD_NORMAL`
/// and `logout()` (T1/T2/LOGOUT) bump all state-family generations.
/// `player_info` and `npc_info` record only their corresponding applied actor
/// packets and are excluded from all-family invalidations.
#[derive(Default, Clone, Copy)]
pub struct ClientGens {
    pub npc: u64,
    pub player: u64,
    pub inv: u64,
    pub varp: u64,
    pub stat: u64,
    pub chat: u64,
    pub scene: u64,
    pub iface: u64,
    pub camera: u64,
    pub map_flag: u64,
    pub world: u64,
    pub player_info: u64,
    pub npc_info: u64,
    pub session: u64,
    /// Explicit all-family invalidations, excluded from packet observations.
    pub invalidations: u64,
}

/// First typed cause of a connected session ending. The value survives
/// teardown and is consumed once by the embedding host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionExitReason {
    ServerLogout {
        local_idle_request_pending: bool,
    },
    ReadEof,
    ReadError {
        kind: io::ErrorKind,
        message: String,
    },
    WriteError {
        kind: io::ErrorKind,
        message: String,
    },
    WebSocketClose {
        code: Option<u16>,
        reason: String,
    },
    TlsError {
        message: String,
    },
    DeadServerDeadline {
        elapsed: Duration,
    },
    /// T1 (unknown opcode) or T2 (decode exception). Java and TS log out
    /// here; the frame context lets the next occurrence be diagnosed.
    ProtocolError {
        class: &'static str,
        last_opcode: i32,
        /// Payload size of the failing frame (declared, for a frame too
        /// large to read).
        size: i32,
        /// `gens.session` of the session that failed.
        session: u64,
        /// Frames this session dispatched before the failing one.
        sequence: u64,
        /// The frames just before it, oldest first.
        previous: RecentFrames,
    },
    ConnectionLost,
}

impl std::fmt::Display for SessionExitReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ServerLogout {
                local_idle_request_pending,
            } => write!(
                f,
                "server_logout local_idle_request_pending={local_idle_request_pending}"
            ),
            Self::ReadEof => f.write_str("read_eof"),
            Self::ReadError { kind, message } => {
                write!(f, "read_error kind={kind:?} message={message}")
            }
            Self::WriteError { kind, message } => {
                write!(f, "write_error kind={kind:?} message={message}")
            }
            Self::WebSocketClose { code, reason } => {
                write!(f, "wss_close code={code:?} reason={reason}")
            }
            Self::TlsError { message } => write!(f, "tls_error message={message}"),
            Self::DeadServerDeadline { elapsed } => {
                write!(f, "dead_server_deadline elapsed_ms={}", elapsed.as_millis())
            }
            Self::ProtocolError {
                class,
                last_opcode,
                size,
                session,
                sequence,
                previous,
            } => write!(
                f,
                "protocol_error class={class} last_opcode={last_opcode} size={size} \
                 session={session} sequence={sequence} previous={previous}"
            ),
            Self::ConnectionLost => f.write_str("connection_lost"),
        }
    }
}

/// The scrollbar [`Client::do_scrollbar`] hit-tests (TS `doScrollbar`'s
/// `left`, `top`, `height` and `scrollableHeight`): its top-left corner,
/// its track height and the height of the content it scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scrollbar {
    pub left: i32,
    pub top: i32,
    pub height: i32,
    pub scrollable_height: i32,
}

/// One dispatched inbound frame: decoded opcode and payload size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InboundFrame {
    pub opcode: u8,
    pub size: u16,
}

/// The last [`RecentFrames::CAPACITY`] frames a session dispatched, in
/// fixed storage: recording one never allocates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecentFrames {
    frames: [InboundFrame; RecentFrames::CAPACITY],
    len: u8,
    next: u8,
}

impl RecentFrames {
    pub const CAPACITY: usize = 8;

    pub(super) fn push(&mut self, opcode: i32, size: i32) {
        self.frames[self.next as usize] = InboundFrame {
            opcode: (opcode & 0xff) as u8,
            size: size.clamp(0, u16::MAX as i32) as u16,
        };
        self.next = ((self.next as usize + 1) % Self::CAPACITY) as u8;
        self.len = (self.len + 1).min(Self::CAPACITY as u8);
    }

    /// Oldest first.
    pub fn iter(&self) -> impl Iterator<Item = InboundFrame> + '_ {
        let start = (self.next as usize + Self::CAPACITY - self.len as usize) % Self::CAPACITY;
        (0..self.len as usize).map(move |i| self.frames[(start + i) % Self::CAPACITY])
    }
}

/// `[opcode/size ...]`, oldest first.
impl std::fmt::Display for RecentFrames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[")?;
        for (i, frame) in self.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{}/{}", frame.opcode, frame.size)?;
        }
        f.write_str("]")
    }
}

/// Successful inventory packet observations for one interface component.
/// This is a generic client fact: consumers decide what a component means.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InventoryPacketState {
    pub generation: u64,
    pub full_generation: u64,
    pub transmitting: bool,
    /// Packet-order stamp of the most recent successful full update.
    pub full_observation: u64,
}

/// Packet-order facts for the main-modal session. A replacement open closes
/// the previous session and opens the next at the same observation stamp.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MainModalPacketState {
    pub generation: u64,
    pub opened_observation: u64,
    pub closed_observation: u64,
    /// Number of received `IF_CLOSE` packets in this session, including
    /// closes received while no main modal is open.
    pub close_packets: u64,
}

/// The most recent animation instruction received for the local player.
/// Rendering can advance or finish the sequence without changing this fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalAnimationUpdate {
    pub serial: u32,
    pub sequence: i32,
}

impl LocalAnimationUpdate {
    pub(crate) fn next(previous: Option<Self>, sequence: i32) -> Self {
        Self {
            serial: previous.map_or(1, |update| update.serial.wrapping_add(1)),
            sequence,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ZoneReplayMarks {
    pub(crate) pending: [u64; REPLAY_ZONE_WORDS],
    pub(crate) complete: [u64; REPLAY_ZONE_WORDS],
}

impl ZoneReplayMarks {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn zone_bit(zone_x: i32, zone_z: i32) -> Option<(usize, u64)> {
        if !(0..REPLAY_ZONE_SIDE as i32).contains(&zone_x)
            || !(0..REPLAY_ZONE_SIDE as i32).contains(&zone_z)
        {
            return None;
        }
        let bit = zone_x as usize * REPLAY_ZONE_SIDE + zone_z as usize;
        Some((bit / u64::BITS as usize, 1 << (bit % u64::BITS as usize)))
    }

    pub(super) fn reset(&mut self, tile_x: i32, tile_z: i32) {
        let Some((word, mask)) = Self::zone_bit(tile_x.div_euclid(8), tile_z.div_euclid(8)) else {
            return;
        };
        self.pending[word] |= mask;
        self.complete[word] &= !mask;
    }

    pub(super) fn player_info(&mut self, player_tile: Option<(i32, i32)>) {
        let Some((player_x, player_z)) = player_tile else {
            self.clear();
            return;
        };
        if !(0..(REPLAY_ZONE_SIDE as i32 * 8)).contains(&player_x)
            || !(0..(REPLAY_ZONE_SIDE as i32 * 8)).contains(&player_z)
        {
            self.clear();
            return;
        }

        for word in 0..REPLAY_ZONE_WORDS {
            self.complete[word] |= self.pending[word];
            self.pending[word] = 0;
        }

        let player_zone_x = player_x.div_euclid(8);
        let player_zone_z = player_z.div_euclid(8);
        for zone_x in 0..REPLAY_ZONE_SIDE {
            for zone_z in 0..REPLAY_ZONE_SIDE {
                let active = (zone_x as i64 - i64::from(player_zone_x)).abs() <= 3
                    && (zone_z as i64 - i64::from(player_zone_z)).abs() <= 3;
                if active {
                    continue;
                }
                let bit = zone_x * REPLAY_ZONE_SIDE + zone_z;
                let word = bit / u64::BITS as usize;
                let mask = 1 << (bit % u64::BITS as usize);
                self.pending[word] &= !mask;
                self.complete[word] &= !mask;
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct R289Publication {
    pub(crate) npc: bool,
    pub(crate) player: bool,
    pub(crate) inv: bool,
    pub(crate) varp: bool,
    pub(crate) stat: bool,
    pub(crate) chat: bool,
    pub(crate) scene: bool,
    pub(crate) iface: bool,
    pub(crate) camera: bool,
    pub(crate) map_flag: bool,
    pub(crate) world: bool,
    pub(crate) player_info: bool,
    pub(crate) npc_info: bool,
    pub(crate) invalidation: bool,
}

impl R289Publication {
    pub(crate) const ALL: Self = Self {
        npc: true,
        player: true,
        inv: true,
        varp: true,
        stat: true,
        chat: true,
        scene: true,
        iface: true,
        camera: true,
        map_flag: true,
        world: true,
        player_info: false,
        npc_info: false,
        invalidation: true,
    };

    pub(crate) fn publish(self, gens: &mut ClientGens) {
        gens.npc += u64::from(self.npc);
        gens.player += u64::from(self.player);
        gens.inv += u64::from(self.inv);
        gens.varp += u64::from(self.varp);
        gens.stat += u64::from(self.stat);
        gens.chat += u64::from(self.chat);
        gens.scene += u64::from(self.scene);
        gens.iface += u64::from(self.iface);
        gens.camera += u64::from(self.camera);
        gens.map_flag += u64::from(self.map_flag);
        gens.world += u64::from(self.world);
        gens.player_info += u64::from(self.player_info);
        gens.npc_info += u64::from(self.npc_info);
        gens.invalidations += u64::from(self.invalidation);
    }
}

/// A reset already invalidated every family through logout; it is not a
/// successful operation with an additional publication to perform.
pub(crate) enum R289Outcome {
    Applied(R289Publication),
    Reset,
}

pub(crate) struct LastLoginInfo {
    pub(crate) ip: i32,
    pub(crate) days: i32,
    pub(crate) recovery_days: i32,
    pub(crate) messages: i32,
    pub(crate) members_warning: i32,
}

pub(crate) enum R289SocialOperation {
    IgnoreList(Vec<i64>),
    Private {
        from: i64,
        message_id: i32,
        staff_mod_level: i32,
        body: Vec<u8>,
    },
    Friend {
        username: i64,
        world: i32,
    },
    FriendLoaded(i32),
    ChatFilter {
        public: i32,
        private: i32,
        trade: i32,
    },
    MessageGame(String),
    SetPlayerOp {
        index: i32,
        priority: i32,
        option: String,
    },
}

/// Validated interface meaning for the R289 stream. Keeping these values
/// decoded before apply prevents malformed frames from partially changing a
/// client overlay or reaching the R274 dispatcher.
pub(crate) enum R289InterfaceOperation {
    TutOpen(i32),
    IfClose,
    IfSetObject {
        component: i32,
        object: i32,
        divisor: i32,
    },
    IfSetPlayerHead(i32),
    CountDialog,
    IfOpenMainSide {
        main: i32,
        side: i32,
    },
    IfSetText {
        component: i32,
        text: String,
    },
    IfSetTab {
        component: i32,
        tab: i32,
    },
    IfSetPosition {
        component: i32,
        x: i32,
        y: i32,
    },
    IfOpenChat(i32),
    IfOpenMain(i32),
    IfOpenOverlay(i32),
    IfSetHide {
        component: i32,
        hide: bool,
    },
    IfSetColour {
        component: i32,
        colour: i32,
    },
    TutFlash(i32),
    IfSetScrollPos {
        component: i32,
        position: i32,
    },
    IfSetTabActive(i32),
    IfSetAnim {
        component: i32,
        sequence: i32,
    },
    IfSetModel {
        component: i32,
        model: i32,
    },
    IfSetNpcHead {
        component: i32,
        npc: i32,
    },
    IfOpenSide(i32),
}

/// Validated meaning, never a raw 274/289 opcode alias.
pub(super) enum R289Operation {
    Rebuild {
        zone_x: i32,
        zone_z: i32,
    },
    Zones(zone_289::ZoneFrame),
    Actors(actor_289::ActorFrame),
    ResetAnims,
    UpdatePid {
        slot: i32,
        members: i32,
    },
    Logout,
    LastLoginInfo(LastLoginInfo),
    Interface(R289InterfaceOperation),
    InventoryFull {
        component: i32,
        entries: Vec<(i32, i32)>,
    },
    InventoryPartial {
        component: i32,
        entries: Vec<(i32, i32, i32)>,
    },
    InventoryStopTransmit {
        component: i32,
    },
    VarpSmall {
        id: i32,
        value: i32,
    },
    VarpLarge {
        id: i32,
        value: i32,
    },
    VarpSync,
    UpdateStat {
        stat: i32,
        xp: i32,
        level: i32,
    },
    RunEnergy(i32),
    RunWeight(i32),
    Social(R289SocialOperation),
    Misc(misc_289::MiscOperation),
}

/// A typed reason that a client socket handoff was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientAdoptionError {
    /// The clients have incompatible session identities.
    ProfileMismatch,
    /// The client being adopted has no live game stream.
    NoLiveStream,
    /// The source client's output slot is not a client outbound packet.
    SourcePacketNotOutbound,
    /// The receiving client's output slot is not a client outbound packet.
    TargetPacketNotOutbound,
}

/// Host-owned admission for the client's only `CLIENT_CHEAT` encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheatAdmission {
    /// No host profile has authorized this client.
    #[default]
    Denied,
    /// The selected profile is remote; retain its transport for diagnostics.
    Remote(crate::Transport),
    /// The selected profile is local. Connection state is checked at send time.
    Granted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheatRefusal {
    NotAuthorized,
    NotIngame,
    RemoteProfile { transport: crate::Transport },
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheatSend {
    Sent,
    Refused(CheatRefusal),
}

impl CheatSend {
    pub fn is_sent(self) -> bool {
        matches!(self, Self::Sent)
    }
}

/// Mutually exclusive revision state. Legacy input remains inline; only an
/// explicitly selected 377 client allocates the larger 377 telemetry state.
/// The tagged slot preserves the established per-client memory footprint.
pub(crate) enum OutboundState {
    Legacy(super::super::outbound_289::Outbound289),
    R377(Box<super::super::outbound_377::Outbound377>),
}
