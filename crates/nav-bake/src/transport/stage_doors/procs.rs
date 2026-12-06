//! The engine procs and commands the stage-door interpreter models, and the
//! constants that certify a crossing proc's behaviour.

/// The replacement leaf used by a certified crossing proc.
#[derive(Clone, Copy)]
pub(in crate::transport) enum OpenLeaf {
    Argument(usize),
    NextStage,
    Fixed(&'static str),
}

/// One proc a crossing may end in: its `$entering` argument, replacement
/// leaf, optional `^left`/`^right` side, and explicit active-loc arguments.
/// Its body (and every proc it calls) must be one of the [`MODELLED_PROCS`].
pub(in crate::transport) struct OpenProc {
    pub(in crate::transport) name: &'static str,
    pub(in crate::transport) entering: usize,
    pub(in crate::transport) leaf: OpenLeaf,
    pub(in crate::transport) side: Option<usize>,
    pub(in crate::transport) loc_args: Option<[usize; 4]>,
}

/// The engine procs whose behaviour the interpreter models by name: the procs
/// a crossing ends in (`~open_and_close_*`, `~climb_ladder`, `~check_axis*`),
/// the procs they call, and `black_knights_aggro`
/// (`quest_blackknight/scripts/quest_blackknight.rs2:159-170`), which selects
/// Black Knights and sets their attack target but does not gate or move the
/// player (`NpcOps.ts:206-248`). The pack has no per-edge danger field, so
/// that proc adds no metadata. A name is modelled when the content defines
/// it exactly once and every proc its body calls is modelled too.
pub(in crate::transport) const MODELLED_PROCS: [&str; 22] = [
    "open_and_close_door",
    "open_and_close_door2",
    "open_and_close_door3",
    "open_and_close_door_fast",
    "open_and_close_door_dir",
    "open_and_close_metal_gate",
    "open_and_close_metal_gate2",
    "open_and_close_double_door",
    "open_and_close_double_door2",
    "open_and_close_double_door3",
    "check_axis",
    "check_axis_locactive",
    "climb_ladder",
    "door_open",
    "door_open_mirrored",
    "movecoord_loc_return",
    "door_close",
    "multiply2",
    "open_double_doors_left2",
    "open_double_doors_right2",
    "black_knights_aggro",
    "open_hideout_door",
];

const fn single(name: &'static str) -> OpenProc {
    OpenProc {
        name,
        entering: 1,
        leaf: OpenLeaf::Argument(0),
        side: None,
        loc_args: None,
    }
}

pub(in crate::transport) const OPEN_PROCS: [OpenProc; 11] = [
    single("open_and_close_door"),
    single("open_and_close_door2"),
    single("open_and_close_door3"),
    single("open_and_close_door_fast"),
    single("open_and_close_door_dir"),
    single("open_and_close_metal_gate"),
    single("open_and_close_metal_gate2"),
    OpenProc {
        name: "open_and_close_double_door",
        entering: 0,
        leaf: OpenLeaf::NextStage,
        side: Some(1),
        loc_args: None,
    },
    OpenProc {
        name: "open_and_close_double_door2",
        entering: 0,
        leaf: OpenLeaf::NextStage,
        side: Some(1),
        loc_args: None,
    },
    OpenProc {
        name: "open_and_close_double_door3",
        entering: 0,
        leaf: OpenLeaf::NextStage,
        side: Some(5),
        loc_args: Some([1, 2, 3, 4]),
    },
    OpenProc {
        name: "open_hideout_door",
        entering: 0,
        leaf: OpenLeaf::Fixed("loc_1535"),
        side: None,
        loc_args: None,
    },
];

/// Pure builtins an opener may bind or print (strings and arithmetic);
/// their value is not modelled.
pub(in crate::transport) const PURE_OPAQUE: [&str; 15] = [
    "lowercase",
    "uppercase",
    "tostring",
    "append",
    "text_gender",
    "displayname",
    "loc_name",
    "nc_name",
    "string_length",
    "add",
    "sub",
    "multiply",
    "divide",
    "modulo",
    "oc_param",
];

/// Statements an opener may run before the crossing without changing
/// where the player ends up or waiting on input.
pub(in crate::transport) const INERT_CALLS: [&str; 9] = [
    "mes",
    "obj_add",
    "sound_synth",
    "say",
    "p_delay",
    "p_arrivedelay",
    "facesquare",
    "anim",
    "spotanim_pl",
];

/// Engine commands certified never to move the player, start another
/// interaction, or run other code: the only commands a statement after the
/// crossing (or a proc it calls, or an `if` skipped before it) may make.
/// Anything else — `p_teleport`, `p_op*`, queues, `gosub`, `jump`, an
/// unrecognised command — leaves the statement uncertified.
pub(in crate::transport) const NON_MOVING_COMMANDS: &[&str] = &[
    // Output, delays and animation.
    "mes",
    "sound_synth",
    "say",
    "p_delay",
    "p_arrivedelay",
    "facesquare",
    "anim",
    // LocOps.ts LOC_ANIM only emits an animation for the active loc.
    "loc_anim",
    "stat_advance",
    "spotanim_pl",
    "obj_add",
    // Pure values.
    "lowercase",
    "uppercase",
    "tostring",
    "append",
    "text_gender",
    "displayname",
    "loc_name",
    "nc_name",
    "string_length",
    "add",
    "sub",
    "multiply",
    "divide",
    "modulo",
    "calc",
    "coordx",
    "coordy",
    "coordz",
    "movecoord",
    "loc_param",
    "lc_param",
    "oc_param",
    "stat",
    "stat_base",
    "inv_total",
    // InvOps.ts INV_GETOBJ and ObjConfigOps.ts OC_CATEGORY only read values.
    "inv_getobj",
    "oc_category",
    "testbit",
    "getbit_range",
    "setbit",
    "setbit_range",
    "clearbit",
    "clearbit_range",
    "inzone",
    "db_getfield",
    "db_getfieldcount",
    // Active-NPC lookups and speech. Spawning, deleting or re-moding an
    // NPC (npc_add/npc_del/npc_setmode) queues AI scripts and is excluded,
    // as is if_close (it runs the closed interface's close trigger).
    "npc_find",
    "npc_findexact",
    "npc_huntall",
    "npc_findallany",
    "npc_findnext",
    "npc_say",
    "npc_anim",
    "npc_getmode",
    // LOC_FIND only looks up and activates a loc; it does not move the player.
    "loc_find",
    // Dialog text paging, pause and interface text/tabs.
    "split_init",
    "split_pagecount",
    "split_get",
    "split_getanim",
    "split_linecount",
    "p_pausebutton",
    "if_settext",
    "if_settab",
    "if_setanim",
    "if_setnpchead",
    "if_setplayerhead",
    "if_setmodel",
    "if_setobject",
    "if_setcolour",
    "if_sethide",
    "if_openchat",
    "if_openoverlay",
    "tut_flash",
    // Hint arrows, timers, run mode and appearance animations.
    "hint_coord",
    "hint_npc",
    "hint_stop",
    "gettimer",
    "cleartimer",
    "p_finduid",
    "p_run",
    "readyanim",
    "turnanim",
    "walkanim",
    "walkanim_b",
    "walkanim_l",
    "walkanim_r",
    "runanim",
    "buildappearance",
];

/// Engine `PlayerStat` order (`engine/src/engine/entity/PlayerStat.ts`):
/// the `stat(<name>)` argument → skill id.
pub(in crate::transport) const STATS: [&str; 21] = [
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
    "stat18",
    "stat19",
    "runecraft",
];

/// Jumps followed before an opener is refused (label cycles).
pub(in crate::transport) const MAX_JUMPS: usize = 16;
