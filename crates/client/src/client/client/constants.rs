// Client constants shared by implementation modules.
use super::*;

pub(crate) const MAX_PLAYER_COUNT: usize = 2048;

pub(crate) const MAX_NPC_COUNT: usize = 16384;

pub(crate) const MENU_CAPACITY: usize = 500;

// Login version word comes from `self.revision.as_i32()` (274 default / 289 profile).

/// Client code of the red "Click here to logout" control; `clientButton`
/// arms `logoutTimer` (Java `Client.java` 8746).
pub(crate) const CC_LOGOUT: i32 = 205;

/// Client code of the bank inventory interface; the bank arrange-mode
/// toggle makes obj-drag insert instead of swap (TS `CC_BANKMODE`).
pub(crate) const CC_BANKMODE: i32 = 206;

// Friend/ignore client-code ranges, verbatim `ClientCode.ts`.
pub(crate) const CC_FRIENDS_START: i32 = 1;

pub(crate) const CC_FRIENDS_END: i32 = 100;

pub(crate) const CC_FRIENDS_UPDATE_START: i32 = 101;

pub(crate) const CC_FRIENDS_UPDATE_END: i32 = 200;

pub(crate) const CC_ADD_FRIEND: i32 = 201;

pub(crate) const CC_DEL_FRIEND: i32 = 202;

pub(crate) const CC_FRIENDS_SIZE: i32 = 203;

pub(crate) const CC_FRIENDS2_START: i32 = 701;

pub(crate) const CC_FRIENDS2_END: i32 = 800;

pub(crate) const CC_FRIENDS2_UPDATE_START: i32 = 801;

pub(crate) const CC_FRIENDS2_UPDATE_END: i32 = 900;

pub(crate) const CC_IGNORES_START: i32 = 401;

pub(crate) const CC_IGNORES_END: i32 = 500;

pub(crate) const CC_ADD_IGNORE: i32 = 501;

pub(crate) const CC_DEL_IGNORE: i32 = 502;

pub(crate) const CC_IGNORES_SIZE: i32 = 503;

// Player-design client codes, verbatim `ClientCode.ts` (300-327).
pub(crate) const CC_CHANGE_HEAD_L: i32 = 300;

pub(crate) const CC_CHANGE_FEET_R: i32 = 313;

pub(crate) const CC_RECOLOUR_HAIR_L: i32 = 314;

pub(crate) const CC_RECOLOUR_SKIN_R: i32 = 323;

pub(crate) const CC_SWITCH_TO_MALE: i32 = 324;

pub(crate) const CC_SWITCH_TO_FEMALE: i32 = 325;

pub(crate) const CC_ACCEPT_DESIGN: i32 = 326;

pub(crate) const CC_DESIGN_PREVIEW: i32 = 327;

/// `OP_LOC1..5`/`OP_NPC1..5`/`OP_OBJ1..5`/`OP_PLAYER1..5` by zero-based op
/// index. The ids are not consecutive, so the TS if/else chain becomes a
/// lookup (TS 9289-9298, 9485-9494, 9623-9632, and the obj/player arms).
pub(crate) const LOC_OP_ACTIONS: [i32; 5] = [
    MiniMenuAction::OP_LOC1,
    MiniMenuAction::OP_LOC2,
    MiniMenuAction::OP_LOC3,
    MiniMenuAction::OP_LOC4,
    MiniMenuAction::OP_LOC5,
];

pub(crate) const NPC_OP_ACTIONS: [i32; 5] = [
    MiniMenuAction::OP_NPC1,
    MiniMenuAction::OP_NPC2,
    MiniMenuAction::OP_NPC3,
    MiniMenuAction::OP_NPC4,
    MiniMenuAction::OP_NPC5,
];

pub(crate) const OBJ_OP_ACTIONS: [i32; 5] = [
    MiniMenuAction::OP_OBJ1,
    MiniMenuAction::OP_OBJ2,
    MiniMenuAction::OP_OBJ3,
    MiniMenuAction::OP_OBJ4,
    MiniMenuAction::OP_OBJ5,
];

pub(crate) const PLAYER_OP_ACTIONS: [i32; 5] = [
    MiniMenuAction::OP_PLAYER1,
    MiniMenuAction::OP_PLAYER2,
    MiniMenuAction::OP_PLAYER3,
    MiniMenuAction::OP_PLAYER4,
    MiniMenuAction::OP_PLAYER5,
];

/// Client code of the Report abuse button; `chatModeLoop` records
/// `main_modal_id` from the first interface with this code (TS
/// `ClientCode.CC_REPORT_INPUT`).
pub(crate) const CC_REPORT_INPUT: i32 = 600;

/// Report-action codes retained by each supported client profile.
pub(crate) const CC_REPORT_REASON_START: i32 = 601;

pub(crate) const CC_REPORT_REASON_END_289: i32 = 612;

pub(crate) const CC_REPORT_MUTE_289: i32 = 613;

/// Java 377 includes rule 13 (reason 12); mute is a separate control.
pub(crate) const CC_REPORT_REASON_END_377: i32 = 613;

pub(crate) const CC_REPORT_MUTE_377: i32 = 620;

/// Index of the local player in `players` (`Client.ts` `LOCAL_PLAYER_INDEX`);
/// `game_draw_main`'s `addPlayers` uses it for the local-player typecode.
pub(crate) const LOCAL_PLAYER_INDEX: i32 = 2047;

/// Side of the build area, `BuildArea.SIZE` (13 << 3) in client-ts.
pub(crate) const BUILD_AREA_SIZE: i32 = 104;

pub(crate) const BUILD_AREA_TILES: usize = (BUILD_AREA_SIZE * BUILD_AREA_SIZE) as usize;

pub(crate) const ROUTE_BUFFER: usize = 4000;

/// JAG archives whose CRC values go out in the login wrapper; slot 0 of the
/// 9-slot `getJagChecksums` layout has no pack file and stays 0.
pub(crate) const JAG_FILES: [&str; 8] = [
    "title",
    "config",
    "interface",
    "media",
    "versionlist",
    "textures",
    "wordenc",
    "sounds",
];

/// Period 274 applet size (engine `bot.html` canvas and title.dat).
/// The title JPEG / in-game chrome are 765×503; 789×532 was leftover
/// webclient padding around that art.
pub const APPLET_W: i32 = 765;

pub const APPLET_H: i32 = 503;

pub(crate) const REPLAY_ZONE_SIDE: usize = 13;

pub(crate) const REPLAY_ZONE_WORDS: usize = 3;

/// Dead-server watchdog bound: the Java client's 750 `gameLoop` passes at
/// 20 ms (~15 s), but measured in elapsed time so the bound holds at any
/// pass cadence (a parked host slot runs `gameLoop` once per ~600 ms).
pub(crate) const SERVER_TIMEOUT: Duration = Duration::from_secs(15);

/// Java's intent is one keepalive after roughly one second without an
/// outbound flush. Elapsed time preserves that bound for slow-pumped slots.
pub(crate) const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) const HOST_TITLE_EXTERNAL_OWNER: u8 = 1 << 0;

pub(crate) const HOST_TITLE_CHROME: u8 = 1 << 1;

pub(crate) const HOST_TITLE_LOGIN_REQUESTED: u8 = 1 << 2;

pub(crate) const HOST_TITLE_IDLE_TIMER: u8 = 1 << 3;

/// `Client.CHARSET` from client-ts (118): the characters the title fields
/// accept. UTF-8 source is fine — the literal is the TS string verbatim.
pub(crate) const TITLE_CHARSET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!\"£$%^&*()-_=+[{]};:'@#~,<.>/?\\| ";
