use super::*;

pub(super) use super::rs2_syntax::{parse_body, CmpOp, Expr, Stmt};

#[path = "stage_doors_forced.rs"]
mod forced;

#[path = "stage_doors_keys.rs"]
mod keys;

#[path = "stage_doors/blocks.rs"]
mod blocks;
#[path = "stage_doors/conditions.rs"]
mod conditions;
#[path = "stage_doors/edges.rs"]
mod edges;
#[path = "stage_doors/interpret.rs"]
mod interpret;
#[path = "stage_doors/needs.rs"]
mod needs;
#[path = "stage_doors/placement.rs"]
mod placement;
#[path = "stage_doors/procs.rs"]
mod procs;
#[path = "stage_doors/quests.rs"]
mod quests;
#[path = "stage_doors/sources.rs"]
mod sources;
#[path = "stage_doors/values.rs"]
mod values;

// ---------------------------------------------------------------------------
// Quest-stage and guild doors, and guarded ladders: named openers evaluated
// per crossing.
// ---------------------------------------------------------------------------
//
// A loc no other producer covered, whose effective `[oploc1]` opener (the
// loc's own named block, else its category's `[oploc1,_<category>]` block
// — the engine's resolution order) moves the player, gets an edge per
// crossing the opener provably makes:
//
// - a straight wall (shape 0) crosses in a direction when the opener, run
//   with the player on that direction's stand tile, reaches one of the
//   engine's open-and-close procs with the matching `$entering` side;
// - a centre-shaped loc (a ladder, shapes 10/11) climbs when the opener,
//   run without a stand (it is climbed from any side), reaches
//   `~climb_ladder` with a landing that does not depend on that side.
//
// Everything the path consults is either computed from the placement (the
// stand tile, `loc_coord`, `loc_angle`, `~check_axis`) or read as a
// requirement the bot can observe:
//
// - `%varp <op> ^const` / `stat(<skill>) <op> n` / `inv_total(inv|worn,
//   <obj>) <op> n` / `map_members <op> ^bool` are evaluated with the
//   player assumed past every threshold (quests complete, levels and
//   items high, a members world), and each comparison the taken path
//   reads records the minimum that keeps its outcome: `>=`/`<` c → c;
//   `>`/`<=`/`=`/`!` c → c + 1. Exact `inv_getobj(worn, <slot>) =|! <obj>`
//   tests assume that obj is equipped only when its content wear position
//   matches the slot. The emitted edge carries those minimums
//   (`varp_req`/`skill_req`/`item_req`/`worn_all_req`/`members_req`), so any
//   state that meets them takes the same path. Varp minimums then go
//   through [`ObservableGates::admit_edge`]: a transmitted varp stays a
//   raw gate, an untransmitted one becomes its unique completed quest
//   journal row, and a varp with neither proof drops the edge.
// - An `if` whose branches only print (or drop items) is skipped without
//   reading its condition; of two operands that both decide an `|`/`&`,
//   the one with the cheaper requirement is kept.
// - A side-effect proc may precede the crossing only when it is the modelled
//   `black_knights_aggro` proc. The Black Knights' aggro proc only
//   selects NPCs, speaks and sets their attack target. It does not gate or
//   move the player. Other NPC mode changes remain uncertified.
// - Anything else on the path — a dialog, an unresolved NPC lookup, a key
//   taken, a varp written, a queue, a random roll, a `switch`/`while`, or an
//   unknown proc — stops evaluation and no crossing is emitted.
// - After the terminal call the rest of the path may print or talk but
//   must not move the player again or jump anywhere.
//
// The open procs are the engine's `~open_and_close_door`, `_door2`,
// `_door_fast`, `_double_door`, `_double_door2`
// (`scripts/doors/scripts/open_and_close_doors.rs2`,
// `open_and_close_double_doors.rs2`): each `p_teleport`s a player whose
// `$entering` is true onto `loc_coord + ~door_open(loc_angle)` and one
// whose `$entering` is false onto `loc_coord`, so the crossing is real
// only when `$entering` equals "the player stands on the loc's own tile".

pub(super) use blocks::header_blocks;
pub(super) use blocks::proc_calls;
pub(super) use blocks::Block;
pub(super) use blocks::Lookup;
pub(super) use blocks::ProcDef;
pub(super) use edges::gated_edge;
pub(super) use edges::stage_door_edges;
pub(super) use edges::StageDoorArgs;
pub(super) use needs::both;
pub(super) use needs::cheaper;
pub(super) use needs::max_per_key;
pub(super) use needs::past_threshold;
pub(super) use needs::stat_id;
pub(super) use needs::Cond;
pub(super) use needs::Needs;
pub(super) use placement::check_axis;
pub(super) use placement::inert;
pub(super) use placement::loc_config_facts;
pub(super) use placement::names_terminal;
pub(super) use placement::placement_role;
pub(super) use placement::relative_landing_side_effect;
pub(super) use placement::vertical_rule_names;
pub(super) use placement::Role;
pub(super) use procs::OpenLeaf;
pub(super) use procs::OpenProc;
pub(super) use procs::INERT_CALLS;
pub(super) use procs::MAX_JUMPS;
pub(super) use procs::MODELLED_PROCS;
pub(super) use procs::NON_MOVING_COMMANDS;
pub(super) use procs::OPEN_PROCS;
pub(super) use procs::PURE_OPAQUE;
pub(super) use procs::STATS;
pub(super) use quests::authoritative_stage_domain;
pub(super) use quests::comparison_value;
pub(super) use quests::comparison_window;
pub(super) use quests::retain_quest_upper_bounds;
pub(super) use quests::QuestStageFacts;
pub(super) use sources::worn_slot_facts;
pub(super) use sources::Sources;
pub(super) use values::Arrival;
pub(super) use values::Env;
pub(super) use values::Eval;
pub(super) use values::Flow;
pub(super) use values::LocRef;
pub(super) use values::Val;
