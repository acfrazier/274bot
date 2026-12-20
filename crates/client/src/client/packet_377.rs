//! Revision-377 inbound bytes -> decoded operation -> validated handoff.
//!
//! Primary: Client-Java 377 `client/Client.java:7216-8857`, and byte transforms
//! in `io/Packet.java:166-228,274-278,294-416`. Framing uses the stage-1 Java table.
//! No function here changes a client, loads a component, publishes a generation,
//! requests an asset, or calls a 274/289 handler. The standalone transport must
//! pass one complete payload to `decode_packet_377`, then call `validate` against
//! its immutable session/cache view before applying `into_operation`.
//!
//! Intentional malformed-input hardening: unknown opcodes, unknown enclosed zone
//! children, invalid indices/references and incomplete or trailing bytes return
//! typed errors before handoff. Java can mutate state before throwing, can ignore
//! an unknown enclosed child, and does not check every packet's final position.
//! Literal malformed-input parity is not claimed. Ignored fixed HINT_ARROW tail
//! bytes are consumed explicitly, not required to be zero. Text remains borrowed
//! bytes: Java `gjstr` uses the VM's default charset, not guaranteed UTF-8.
//!
//! Entity movement and rebuild operations preserve wire intent without applying
//! actor, scene, asset-request, or lifecycle side effects.

#[path = "entity_377.rs"]
pub mod entity_377;
#[path = "interface_packet_377.rs"]
pub mod interface_packet_377;
#[path = "npc_info_377.rs"]
pub mod npc_info_377;
#[path = "packet_decode_377.rs"]
mod packet_decode_377;
#[path = "packet_reader_377.rs"]
mod packet_reader_377;
#[path = "packet_validate_377.rs"]
mod packet_validate_377;
#[path = "player_info_377.rs"]
pub mod player_info_377;
#[path = "rebuild_377.rs"]
pub mod rebuild_377;
#[path = "zone_377.rs"]
pub mod zone_377;

use crate::io::SERVER_PROT_SIZES_377;

use interface_packet_377::InterfaceOperation377;
use npc_info_377::NpcInfo377;
use player_info_377::PlayerInfo377;
use rebuild_377::Rebuild377;
use zone_377::ZoneFrame377;

/// Every handler in Java `readPacket`. A zero-length size-table entry alone
/// is not a handler declaration.
pub const ALL_OPCODES_377: &[u8] = &[
    2, 3, 5, 6, 10, 13, 18, 21, 26, 29, 40, 41, 49, 50, 53, 58, 59, 61, 63, 67, 71, 75, 76, 78, 82,
    88, 90, 106, 107, 109, 113, 115, 121, 125, 126, 128, 134, 135, 142, 148, 152, 156, 157, 158,
    159, 162, 166, 167, 174, 181, 182, 183, 186, 190, 199, 200, 201, 203, 206, 208, 216, 218, 219,
    220, 222, 226, 232, 233, 238, 246, 249, 251, 252, 253, 255,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceKind377 {
    Component,
    Object,
    Npc,
    Sequence,
    IdentityKit,
    /// Actor-array index, distinct from an NPC definition ID.
    NpcSlot,
    Model,
    Spotanim,
    Location,
    Sound,
    Midi,
    Varp,
    Stat,
    Player,
}

/// A read-only view of the actual revision-377 session/cache. Implementations
/// must not lazy-load components or mutate client/cache state during validation.
/// `contains` tests resource/index presence, not whether an actor is spawned.
/// Inventory capacity exists only for an inventory-bearing component.
pub trait PacketContext377 {
    fn contains(&self, kind: ReferenceKind377, id: i32) -> bool;
    fn inventory_capacity(&self, component: i32) -> Option<usize>;
    /// Counts from the same immutable visible-list snapshot used during apply.
    /// `None` means this context cannot admit entity updates.
    fn visible_player_count(&self) -> Option<usize> {
        None
    }
    fn visible_npc_count(&self) -> Option<usize> {
        None
    }
}

pub fn require_reference(
    context: &impl PacketContext377,
    kind: ReferenceKind377,
    id: i32,
) -> Result<(), PacketErrorKind377> {
    if id >= 0 && context.contains(kind, id) {
        Ok(())
    } else {
        Err(PacketErrorKind377::InvalidReference { kind, id })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketErrorKind377 {
    UnknownOpcode,
    WrongSize { expected: usize, actual: usize },
    FrameTooLarge { maximum: usize, actual: usize },
    Truncated { needed: usize, remaining: usize },
    UnterminatedString,
    TrailingBytes(usize),
    InvalidValue(&'static str),
    InvalidReference { kind: ReferenceKind377, id: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketError377 {
    pub opcode: u8,
    pub offset: usize,
    pub kind: PacketErrorKind377,
}

impl std::fmt::Display for PacketError377 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "377 packet {} at byte {}: {:?}",
            self.opcode, self.offset, self.kind
        )
    }
}
impl std::error::Error for PacketError377 {}

#[derive(Debug, PartialEq, Eq)]
pub struct DecodedPacket377<'a> {
    opcode: u8,
    size: usize,
    operation: Operation377<'a>,
}
impl<'a> DecodedPacket377<'a> {
    pub fn validate(
        self,
        context: &impl PacketContext377,
    ) -> Result<ValidatedPacket377<'a>, PacketError377> {
        self.operation
            .validate(context)
            .map_err(|kind| PacketError377 {
                opcode: self.opcode,
                offset: self.size,
                kind,
            })?;
        Ok(ValidatedPacket377 {
            operation: self.operation,
        })
    }
}

/// The operation is exposed for application only after the complete frame and
/// all resource checks succeed. Apply must occur against the same session view.
#[derive(Debug, PartialEq, Eq)]
pub struct ValidatedPacket377<'a> {
    operation: Operation377<'a>,
}
impl<'a> ValidatedPacket377<'a> {
    pub fn operation(&self) -> &Operation377<'a> {
        &self.operation
    }
    pub fn into_operation(self) -> Operation377<'a> {
        self.operation
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct InventoryEntry377 {
    /// Java's wire storage is object ID + 1. Zero is an empty slot.
    pub object_plus_one: i32,
    pub count: i32,
}
#[derive(Debug, PartialEq, Eq)]
pub struct InventorySlot377 {
    pub slot: i32,
    pub entry: InventoryEntry377,
}
#[derive(Debug, PartialEq, Eq)]
pub struct LastLogin377 {
    pub days_since_password_change: i32,
    pub field371: i32,
    pub unused_word: i32,
    pub field504: i32,
    pub current_day: i32,
    pub unread_messages: i32,
    pub previous_login_day: i32,
    pub members_days: i32,
    pub last_address: i32,
    pub recovery_change_day: i32,
    pub unused_byte: i32,
}
#[derive(Debug, PartialEq, Eq)]
pub enum HintArrow377 {
    Npc {
        slot: i32,
        padding: [u8; 3],
    },
    Player {
        slot: i32,
        padding: [u8; 3],
    },
    Tile {
        kind: i32,
        x: i32,
        z: i32,
        height: i32,
    },
    /// Java retains unknown types, including the server's 255 clear value.
    Other {
        kind: i32,
        padding: [u8; 5],
    },
}
#[derive(Debug, PartialEq, Eq)]
pub struct CameraTarget377 {
    pub x: i32,
    pub z: i32,
    pub height: i32,
    pub rate: i32,
    pub acceleration: i32,
}

/// Borrowed, fully checked ignore-list storage. No per-name allocation occurs.
#[derive(Debug, PartialEq, Eq)]
pub struct IgnoreNames377<'a>(&'a [u8]);
impl IgnoreNames377<'_> {
    pub fn iter(&self) -> impl ExactSizeIterator<Item = i64> + '_ {
        self.0
            .as_chunks::<8>()
            .0
            .iter()
            .map(|chunk| i64::from_be_bytes(*chunk))
    }
}

/// Wire form of a revision-377 direct varp update.
#[cfg(feature = "scenario-observe")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarpPacketForm {
    Small,
    Large,
}
/// Decoded Java meaning, not a revision-289 opcode alias. Asset lookup, chat
/// filtering/decompression, redraws, timers, and conditional effects belong to
/// apply. In particular sound delay 65535 retains Java's special immediate path.
#[derive(Debug, PartialEq, Eq)]
pub enum Operation377<'a> {
    Interface(InterfaceOperation377<'a>),
    Zone(ZoneFrame377),
    PlayerInfo(PlayerInfo377<'a>),
    NpcInfo(NpcInfo377<'a>),
    Rebuild(Rebuild377),
    InventoryFull {
        component: i32,
        entries: Vec<InventoryEntry377>,
    },
    InventoryPartial {
        component: i32,
        entries: Vec<InventorySlot377>,
    },
    InventoryStopTransmit {
        component: i32,
    },
    Varp {
        id: i32,
        value: i32,
        #[cfg(feature = "scenario-observe")]
        form: VarpPacketForm,
    },
    VarpSync,
    UpdateStat {
        stat: i32,
        level: i32,
        experience: i32,
    },
    RunEnergy(i32),
    RunWeight(i32),
    ResetAnims,
    UpdatePid {
        members: i32,
        slot: i32,
    },
    Logout,
    LastLogin(LastLogin377),
    MessageGame(&'a [u8]),
    PrivateMessage {
        from: i64,
        message_id: i32,
        staff_level: i32,
        packed_body: &'a [u8],
    },
    IgnoreList(IgnoreNames377<'a>),
    Friend {
        name: i64,
        world: i32,
    },
    FriendListLoaded(i32),
    ChatFilter {
        public: i32,
        private: i32,
        trade: i32,
    },
    PlayerOption {
        index: i32,
        text: &'a [u8],
        priority: i32,
    },
    SynthSound {
        sound: i32,
        loops: i32,
        delay: i32,
    },
    MidiSong(i32),
    MidiJingle {
        song: i32,
        delay: i32,
    },
    MinimapToggle(i32),
    Multiway(i32),
    UnsetMapFlag,
    RebootTimer {
        ticks: i32,
    },
    Hint(HintArrow377),
    CameraLookAt(CameraTarget377),
    CameraMoveTo(CameraTarget377),
    CameraShake {
        axis: i32,
        jitter: i32,
        amplitude: i32,
        rate: i32,
    },
    CameraReset,
}

/// Decode precisely one already-framed payload. Frame headers and ISAAC remain
/// owned by the existing standalone client transport (Java:7216-7266).
pub fn decode_packet_377(
    opcode: u8,
    payload: &[u8],
) -> Result<DecodedPacket377<'_>, PacketError377> {
    let error = |kind| PacketError377 {
        opcode,
        offset: 0,
        kind,
    };
    if !ALL_OPCODES_377.contains(&opcode) {
        return Err(error(PacketErrorKind377::UnknownOpcode));
    }
    let length = SERVER_PROT_SIZES_377[opcode as usize];
    if length >= 0 && payload.len() != length as usize {
        return Err(error(PacketErrorKind377::WrongSize {
            expected: length as usize,
            actual: payload.len(),
        }));
    }
    let maximum = if length == -1 { 255 } else { 65535 };
    if payload.len() > maximum {
        return Err(error(PacketErrorKind377::FrameTooLarge {
            maximum,
            actual: payload.len(),
        }));
    }
    let mut p = PacketReader377 {
        opcode,
        data: payload,
        pos: 0,
    };
    let operation = packet_decode_377::decode_other(opcode, &mut p)?;
    p.finish()?;
    Ok(DecodedPacket377 {
        opcode,
        size: payload.len(),
        operation,
    })
}

/// Borrowed network reader. Unlike shared `Packet`, it does not copy a frame or
/// panic at its end. All transformed methods use the original Java names.
pub struct PacketReader377<'a> {
    opcode: u8,
    data: &'a [u8],
    pos: usize,
}
/// Borrowed MSB-first bit access. A failed read never advances beyond the frame.
pub struct BitReader377<'p, 'a> {
    packet: &'p mut PacketReader377<'a>,
    bit_pos: usize,
}
