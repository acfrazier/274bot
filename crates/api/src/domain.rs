//! Pure RS2 domain value types shared across `api`, `nav-planner`, `script`,
//! and `client-adapter` without coupling `api` to the live `client` crate.

/// Protocol revision bound at client/session construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum ClientRevision {
    /// Revision 274 (default).
    #[default]
    R274,
    /// Revision 289.
    R289,
    /// Revision 377.
    R377,
}

impl ClientRevision {
    /// Numeric protocol revision identifier.
    pub const fn as_i32(self) -> i32 {
        match self {
            ClientRevision::R274 => 274,
            ClientRevision::R289 => 289,
            ClientRevision::R377 => 377,
        }
    }

    /// Whether this revision is 274.
    pub const fn is_274(self) -> bool {
        matches!(self, ClientRevision::R274)
    }

    /// Whether this revision is 289.
    pub const fn is_289(self) -> bool {
        matches!(self, ClientRevision::R289)
    }

    /// Whether this revision is 377.
    pub const fn is_377(self) -> bool {
        matches!(self, ClientRevision::R377)
    }
}

/// Paired game and asset transport for a bound client session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    /// Plain TCP game socket and HTTP asset requests.
    Tcp,
    /// TLS WebSocket game socket and HTTPS asset requests.
    Wss,
}

impl Transport {
    /// Whether this transport uses TLS.
    pub const fn uses_tls(self) -> bool {
        matches!(self, Self::Wss)
    }

    /// Canonical lowercase transport label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Wss => "wss",
        }
    }
}

/// Host-owned admission for `::` debug commands on a bound session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheatAdmission {
    /// No host profile has authorized this session.
    #[default]
    Denied,
    /// The selected profile targets a remote server.
    Remote(Transport),
    /// The selected profile targets a local server.
    Granted,
}

/// Reason a `::` cheat command send was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheatRefusal {
    /// Session has no cheat authorization.
    NotAuthorized,
    /// Session is not currently ingame.
    NotIngame,
    /// Remote profiles disallow local cheat commands.
    RemoteProfile {
        /// Transport bound to the refused remote profile.
        transport: Transport,
    },
    /// Driver is offline or unbound.
    Offline,
}

/// Result of attempting to send a `::` cheat command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheatSend {
    /// Command was queued to the outbound stream.
    Sent,
    /// Command was refused before encoding.
    Refused(CheatRefusal),
}

impl CheatSend {
    /// Whether the command was sent.
    pub const fn is_sent(self) -> bool {
        matches!(self, Self::Sent)
    }
}

/// Per-tile collision flag bitmask constants.
pub struct CollisionFlag;

impl CollisionFlag {
    pub const _OPEN: i32 = 0;

    pub const W_NW: i32 = 0x1;
    pub const W_N: i32 = 0x2;
    pub const W_NE: i32 = 0x4;
    pub const W_E: i32 = 0x8;
    pub const W_SE: i32 = 0x10;
    pub const W_S: i32 = 0x20;
    pub const W_SW: i32 = 0x40;
    pub const W_W: i32 = 0x80;
    pub const WALK_BLOCK_FLAGS: i32 = 0xFF;
    pub const WALK_SCENERY: i32 = 0x100;

    pub const V_NW: i32 = 0x200;
    pub const V_N: i32 = 0x400;
    pub const V_NE: i32 = 0x800;
    pub const V_E: i32 = 0x1000;
    pub const V_SE: i32 = 0x2000;
    pub const V_S: i32 = 0x4000;
    pub const V_SW: i32 = 0x8000;
    pub const V_W: i32 = 0x10000;
    pub const VIS_BLOCK_FLAGS: i32 = 0x1FE00;
    pub const VIS_SCENERY: i32 = 0x20000;

    pub const WR_GROUND_DECOR: i32 = 0x40000;
    pub const BLOCK_NPCS_AND_PLAYERS: i32 = 0x80000;
    pub const ROOF: i32 = 0x100000;
    pub const WR_GRND: i32 = 0x200000;

    pub const SQ_BLOCKED: i32 = 0x280100;
    pub const PL_WALK_N: i32 = 0x280102;
    pub const PL_WALK_E: i32 = 0x280108;
    pub const PL_WALK_NE: i32 = 0x28010E;
    pub const PL_WALK_S: i32 = 0x280120;
    pub const PL_WALK_SE: i32 = 0x280138;
    pub const PL_WALK_W: i32 = 0x280180;
    pub const PL_WALK_NW: i32 = 0x280183;
    pub const PL_WALK_SW: i32 = 0x2801E0;

    pub const MULTIWAY: i32 = 0x400000;
    pub const FREEMAP: i32 = 0x800000;
    pub const UNLOADED: i32 = 0x1000000;
    pub const NPCS_OR_PLAYERS: i32 = 0x2000000;

    pub const _BOUNDS: i32 = 0xFFFFFF;
}

/// Skill table matching the client's 25 skill slots.
pub struct Skill;

#[expect(
    non_upper_case_globals,
    reason = "match client Skill::count/names/used naming"
)]
impl Skill {
    pub const count: usize = 25;
    pub const names: [&str; 25] = [
        "attack",
        "defence",
        "strength",
        "hitpoints",
        "ranged",
        "prayer",
        "magic",
        "cooking",
        "woodcutting",
        "fletching",
        "fishing",
        "firemaking",
        "crafting",
        "smithing",
        "mining",
        "herblore",
        "agility",
        "thieving",
        "slayer",
        "-unused-",
        "runecraft",
        "-unused-",
        "-unused-",
        "-unused-",
        "-unused-",
    ];
    pub const used: [bool; 25] = [
        true, true, true, true, true, true, true, true, true, true, true, true, true, true, true,
        true, true, true, false, false, true, false, false, false, false,
    ];
}

/// Menu action identifiers dispatched through `Driver::set_menu` and `do_action`.
pub struct MiniMenuAction;

impl MiniMenuAction {
    pub const _PRIORITY: i32 = 2000;

    pub const TGT_LOC: i32 = 899;
    pub const OP_LOC1: i32 = 625;
    pub const OP_LOC2: i32 = 721;
    pub const OP_LOC3: i32 = 743;
    pub const OP_LOC4: i32 = 357;
    pub const OP_LOC5: i32 = 1071;
    pub const USEHELD_ONLOC: i32 = 810;

    pub const TGT_NPC: i32 = 240;
    pub const OP_NPC1: i32 = 242;
    pub const OP_NPC2: i32 = 209;
    pub const OP_NPC3: i32 = 309;
    pub const OP_NPC4: i32 = 852;
    pub const OP_NPC5: i32 = 793;
    pub const USEHELD_ONNPC: i32 = 829;

    pub const TGT_OBJ: i32 = 370;
    pub const OP_OBJ1: i32 = 139;
    pub const OP_OBJ2: i32 = 778;
    pub const OP_OBJ3: i32 = 617;
    pub const OP_OBJ4: i32 = 224;
    pub const OP_OBJ5: i32 = 662;
    pub const USEHELD_ONOBJ: i32 = 111;

    pub const TGT_PLAYER: i32 = 131;
    pub const OP_PLAYER1: i32 = 639;
    pub const ACCEPT_DUELREQ: i32 = 957;
    pub const OP_PLAYER2: i32 = 499;
    pub const OP_PLAYER3: i32 = 27;
    pub const OP_PLAYER4: i32 = 387;
    pub const ACCEPT_TRADEREQ: i32 = 507;
    pub const OP_PLAYER5: i32 = 185;
    pub const USEHELD_ONPLAYER: i32 = 275;

    pub const TGT_HELD: i32 = 563;
    pub const OP_HELD1: i32 = 694;
    pub const OP_HELD2: i32 = 962;
    pub const OP_HELD3: i32 = 795;
    pub const OP_HELD4: i32 = 681;
    pub const OP_HELD5: i32 = 100;
    pub const USEHELD_ONHELD: i32 = 398;

    pub const INV_BUTTON1: i32 = 582;
    pub const INV_BUTTON2: i32 = 113;
    pub const INV_BUTTON3: i32 = 555;
    pub const INV_BUTTON4: i32 = 331;
    pub const INV_BUTTON5: i32 = 354;

    pub const WALK: i32 = 718;

    pub const IF_BUTTON: i32 = 231;
    pub const TGT_BUTTON: i32 = 274;
    pub const CLOSE_BUTTON: i32 = 737;
    pub const TOGGLE_BUTTON: i32 = 435;
    pub const SELECT_BUTTON: i32 = 225;
    pub const PAUSE_BUTTON: i32 = 997;

    pub const USEHELD_START: i32 = 102;

    pub const OP_LOC6: i32 = 1381;
    pub const OP_NPC6: i32 = 1714;
    pub const OP_OBJ6: i32 = 1152;
    pub const OP_HELD6: i32 = 1328;

    pub const CANCEL: i32 = 1106;
    pub const ABUSE_REPORT: i32 = 524;

    pub const FRIENDLIST_ADD: i32 = 605;
    pub const IGNORELIST_ADD: i32 = 47;
    pub const FRIENDLIST_DEL: i32 = 513;
    pub const IGNORELIST_DEL: i32 = 884;

    pub const MESSAGE_PRIVATE: i32 = 902;
}

/// Applet canvas width in pixels.
pub const APPLET_W: i32 = 765;
/// Applet canvas height in pixels.
pub const APPLET_H: i32 = 503;

/// Remapped Java keycode and shell character for a DOM key name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JavaKeyCode {
    /// Java keycode.
    pub code: i32,
    /// Remapped character value queued into the shell key ring.
    pub ch: i32,
}

/// Map a DOM `KeyboardEvent.key` string onto its Java keycode and shell char.
pub fn lookup_key(name: &str) -> Option<JavaKeyCode> {
    let (code, ch) = match name {
        "ArrowLeft" => (37, 1),
        "ArrowRight" => (39, 2),
        "ArrowUp" => (38, 3),
        "ArrowDown" => (40, 4),
        "Control" => (17, 5),
        "Shift" => (16, 6),
        "Alt" => (18, 7),
        "Backspace" => (8, 8),
        "Tab" => (9, 9),
        "Enter" | "\r" | "\n" => (10, 10),
        "Escape" => (27, 27),
        " " => (32, 32),
        "Delete" => (127, 8),
        "`" => (192, 96),
        "~" => (192, 126),
        "!" => (49, 33),
        "@" => (50, 64),
        "#" => (51, 35),
        "£" => (51, 163),
        "$" => (52, 36),
        "%" => (53, 37),
        "^" => (54, 94),
        "&" => (55, 38),
        "*" => (56, 42),
        "(" => (57, 40),
        ")" => (48, 41),
        "-" => (45, 45),
        "_" => (45, 95),
        "=" => (61, 61),
        "+" => (61, 43),
        "[" => (91, 91),
        "{" => (91, 123),
        "]" => (93, 93),
        "}" => (93, 125),
        "\\" => (92, 92),
        "|" => (92, 124),
        ";" => (59, 59),
        ":" => (59, 58),
        "'" => (222, 39),
        "\"" => (222, 34),
        "," => (44, 44),
        "<" => (44, 60),
        "." => (46, 46),
        ">" => (46, 62),
        "/" => (47, 47),
        "?" => (47, 63),
        _ => {
            let bytes = name.as_bytes();
            if bytes.len() != 1 {
                return None;
            }
            let b = bytes[0];
            let (code, ch) = match b {
                b'0'..=b'9' => (i32::from(b), i32::from(b)),
                b'a'..=b'z' => (i32::from(b) - 32, i32::from(b)),
                b'A'..=b'Z' => (i32::from(b), i32::from(b)),
                _ => return None,
            };
            return Some(JavaKeyCode { code, ch });
        }
    };
    Some(JavaKeyCode { code, ch })
}

const USERHASH_CHAR: [char; 37] = [
    '_', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r',
    's', 't', 'u', 'v', 'w', 'x', 'y', 'z', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9',
];

/// Encode a username into its base-37 hash (up to 12 characters).
pub fn to_userhash(string: &str) -> u64 {
    let mut hash: u64 = 0;
    for c in string.trim().chars().take(12) {
        hash *= 37;
        let c = c as u32;
        if (0x41..=0x5a).contains(&c) {
            hash += u64::from(c + 1 - 0x41);
        } else if (0x61..=0x7a).contains(&c) {
            hash += u64::from(c + 1 - 0x61);
        } else if (0x30..=0x39).contains(&c) {
            hash += u64::from(c + 27 - 0x30);
        }
    }
    while hash.is_multiple_of(37) && hash != 0 {
        hash /= 37;
    }
    hash
}

/// Decode a base-37 user hash into its lowercase raw username string.
pub fn to_raw_username(value: i64) -> String {
    if value < 0 || value as u64 >= 6_582_952_005_840_035_281 {
        return "invalid_name".into();
    }
    if value % 37 == 0 {
        return "invalid_name".into();
    }
    let mut value = value as u64;
    let mut len = 0usize;
    let mut chars = ['_'; 12];
    while value != 0 {
        let prev = value;
        value /= 37;
        let index = (prev - value * 37) as usize;
        chars[11 - len] = USERHASH_CHAR[index];
        len += 1;
    }
    chars[12 - len..].iter().collect()
}

/// Generation counters observed across client packet families.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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
    pub invalidations: u64,
}
