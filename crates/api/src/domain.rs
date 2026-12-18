//! Pure RS2 domain value types shared across `api`, `nav-planner`, `script`,
//! and `client-adapter` without coupling `api` to the live `client` crate.

/// Protocol revision bound at client/session construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum ClientRevision {
    #[default]
    R274,
    R289,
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
    Tcp,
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
    #[default]
    Denied,
    Remote(Transport),
    Granted,
}

/// Reason a `::` cheat command send was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheatRefusal {
    NotAuthorized,
    NotIngame,
    RemoteProfile { transport: Transport },
    Offline,
}

/// Result of attempting to send a `::` cheat command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheatSend {
    Sent,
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

/// Skill table matching the client's 25 skill slots; each variant's
/// discriminant is its stat slot index in the 2004 skill order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Skill {
    Attack = 0,
    Defence = 1,
    Strength = 2,
    Hitpoints = 3,
    Ranged = 4,
    Prayer = 5,
    Magic = 6,
    Cooking = 7,
    Woodcutting = 8,
    Fletching = 9,
    Fishing = 10,
    Firemaking = 11,
    Crafting = 12,
    Smithing = 13,
    Mining = 14,
    Herblore = 15,
    Agility = 16,
    Thieving = 17,
    Slayer = 18,
    Runecraft = 20,
}

impl Skill {
    const ALL: [Skill; 20] = [
        Skill::Attack,
        Skill::Defence,
        Skill::Strength,
        Skill::Hitpoints,
        Skill::Ranged,
        Skill::Prayer,
        Skill::Magic,
        Skill::Cooking,
        Skill::Woodcutting,
        Skill::Fletching,
        Skill::Fishing,
        Skill::Firemaking,
        Skill::Crafting,
        Skill::Smithing,
        Skill::Mining,
        Skill::Herblore,
        Skill::Agility,
        Skill::Thieving,
        Skill::Slayer,
        Skill::Runecraft,
    ];

    /// The skill's slot in the client's stat table.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The skill's slot as the `i32` stat id snapshot stat rows carry.
    #[inline]
    pub const fn stat_id(self) -> i32 {
        self as i32
    }

    /// The named skill at stat slot `index`; `None` for unused or
    /// out-of-table slots.
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.into_iter().find(|skill| skill.index() == index)
    }

    /// The client's lowercase name for this skill.
    pub const fn name(self) -> &'static str {
        Self::names[self.index()]
    }

    /// Every named skill slot's client name in table order, skipping the
    /// `-unused-` placeholders.
    pub fn playable_names() -> impl Iterator<Item = &'static str> {
        Self::names
            .iter()
            .copied()
            .filter(|name| !name.starts_with('-'))
    }
}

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

/// The coins item id.
pub const COINS_ITEM_ID: i32 = 995;

/// Display name of the standard bank booth loc.
pub const BANK_BOOTH_NAME: &str = "Bank booth";

/// The bank booth op that opens the bank directly.
pub const BANK_QUICK_ACTION: &str = "Use-quickly";

/// Item categories the Monk of Entrana refuses, from
/// `area_port_sarim/scripts/monk_of_entrana.rs2:26-50`. Every entry applies to
/// the pack; all but [`ENTRANA_PACK_ONLY_CATEGORY`] also apply to worn gear.
pub const ENTRANA_BANNED_CATEGORIES: &[&str] = &[
    "armour_hands",
    "weapon_staff",
    "armour_helmet",
    "armour_body",
    "armour_legs",
    "armour_shield",
    "armour_cape",
    "armour_godcape",
    "weapon_slash",
    "weapon_blunt",
    "weapon_stab",
    "weapon_crossbow",
    "weapon_axe",
    "weapon_pickaxe",
    "weapon_javelin",
    "weapon_2h_sword",
    "weapon_spear",
    "weapon_spiked",
    "weapon_thrown",
    "weapon_scythe",
    "weapon_bow",
    "weapon_claws",
    "weapon_polearm",
    ENTRANA_PACK_ONLY_CATEGORY,
];

/// The one Entrana-banned category checked in the pack only, never worn.
pub const ENTRANA_PACK_ONLY_CATEGORY: &str = "cannon_parts";

/// Whether the Monk of Entrana refuses an item of `category`, held in the
/// pack (`pack`) or worn.
pub fn entrana_banned(category: &str, pack: bool) -> bool {
    ENTRANA_BANNED_CATEGORIES.contains(&category)
        && (pack || category != ENTRANA_PACK_ONLY_CATEGORY)
}

const MAP_SQUARE: i32 = 64;
const LEVELS: i32 = 4;

/// Decode a packed `level_mapX_mapZ_localX_localZ` coord into its world tile
/// (`x = mapX * 64 + localX`, `z` likewise). `None` for a missing or extra
/// part, a non-integer, a level outside `0..=3`, a local outside `0..64`, or
/// a map that overflows the widening.
pub fn unpack_packed_coord(raw: &str) -> Option<crate::snapshot::WorldTile> {
    let mut parts = raw.split('_');
    let mut next = || parts.next()?.parse::<i32>().ok();
    let level = next()?;
    let map_x = next()?;
    let map_z = next()?;
    let local_x = next()?;
    let local_z = next()?;
    if parts.next().is_some()
        || !(0..LEVELS).contains(&level)
        || !(0..MAP_SQUARE).contains(&local_x)
        || !(0..MAP_SQUARE).contains(&local_z)
    {
        return None;
    }
    Some(crate::snapshot::WorldTile {
        x: map_x.checked_mul(MAP_SQUARE)?.checked_add(local_x)?,
        z: map_z.checked_mul(MAP_SQUARE)?.checked_add(local_z)?,
        level,
    })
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

const NAMED_KEYS: &[(&str, i32, i32)] = &[
    ("ArrowLeft", 37, 1),
    ("ArrowRight", 39, 2),
    ("ArrowUp", 38, 3),
    ("ArrowDown", 40, 4),
    ("Control", 17, 5),
    ("Shift", 16, 6),
    ("Alt", 18, 7),
    ("Backspace", 8, 8),
    ("Tab", 9, 9),
    ("Enter", 10, 10),
    ("\r", 10, 10),
    ("\n", 10, 10),
    ("Escape", 27, 27),
    (" ", 32, 32),
    ("Delete", 127, 8),
    ("`", 192, 96),
    ("~", 192, 126),
    ("!", 49, 33),
    ("@", 50, 64),
    ("#", 51, 35),
    ("£", 51, 163),
    ("$", 52, 36),
    ("%", 53, 37),
    ("^", 54, 94),
    ("&", 55, 38),
    ("*", 56, 42),
    ("(", 57, 40),
    (")", 48, 41),
    ("-", 45, 45),
    ("_", 45, 95),
    ("=", 61, 61),
    ("+", 61, 43),
    ("[", 91, 91),
    ("{", 91, 123),
    ("]", 93, 93),
    ("}", 93, 125),
    ("\\", 92, 92),
    ("|", 92, 124),
    (";", 59, 59),
    (":", 59, 58),
    ("'", 222, 39),
    ("\"", 222, 34),
    (",", 44, 44),
    ("<", 44, 60),
    (".", 46, 46),
    (">", 46, 62),
    ("/", 47, 47),
    ("?", 47, 63),
];

/// Map a DOM `KeyboardEvent.key` string onto its Java keycode and shell char.
pub fn lookup_key(name: &str) -> Option<JavaKeyCode> {
    if let Some(&(_, code, ch)) = NAMED_KEYS.iter().find(|&&(k, _, _)| k == name) {
        return Some(JavaKeyCode { code, ch });
    }
    let &[b] = name.as_bytes() else {
        return None;
    };
    let (code, ch) = match b {
        b'0'..=b'9' => (i32::from(b), i32::from(b)),
        b'a'..=b'z' => (i32::from(b) - 32, i32::from(b)),
        b'A'..=b'Z' => (i32::from(b), i32::from(b)),
        _ => return None,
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

#[cfg(test)]
#[path = "domain_tests.rs"]
mod tests;
