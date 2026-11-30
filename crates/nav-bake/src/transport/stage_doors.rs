use std::cell::RefCell;

use super::rs2_syntax::{lex, parse_body, CmpOp, Expr, Stmt, Tok};
use super::*;

#[path = "stage_doors_forced.rs"]
mod forced;

#[path = "stage_doors_keys.rs"]
mod keys;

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

/// The replacement leaf used by a certified crossing proc.
#[derive(Clone, Copy)]
enum OpenLeaf {
    Argument(usize),
    NextStage,
    Fixed(&'static str),
}

/// One proc a crossing may end in: its `$entering` argument, replacement
/// leaf, optional `^left`/`^right` side, and explicit active-loc arguments.
/// Its body (and every proc it calls) must be one of the [`MODELLED_PROCS`].
struct OpenProc {
    name: &'static str,
    entering: usize,
    leaf: OpenLeaf,
    side: Option<usize>,
    loc_args: Option<[usize; 4]>,
}

/// The engine procs whose behaviour the interpreter models by name: the procs
/// a crossing ends in (`~open_and_close_*`, `~climb_ladder`, `~check_axis*`),
/// the procs they call, and `black_knights_aggro`
/// (`quest_blackknight/scripts/quest_blackknight.rs2:159-170`), which selects
/// Black Knights and sets their attack target but does not gate or move the
/// player (`NpcOps.ts:206-248`). The pack has no per-edge danger field, so
/// that proc adds no metadata. A name is modelled when the content defines
/// it exactly once and every proc its body calls is modelled too.
const MODELLED_PROCS: [&str; 22] = [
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

/// The 289 engine door and ladder procs, used as synthetic content by tests.
#[cfg(test)]
pub(super) const ENGINE_DOOR_PROCS: &str = include_str!("engine_door_procs.rs2");

const fn single(name: &'static str) -> OpenProc {
    OpenProc {
        name,
        entering: 1,
        leaf: OpenLeaf::Argument(0),
        side: None,
        loc_args: None,
    }
}

const OPEN_PROCS: [OpenProc; 11] = [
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
const PURE_OPAQUE: [&str; 15] = [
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
const INERT_CALLS: [&str; 9] = [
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
const NON_MOVING_COMMANDS: &[&str] = &[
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
const STATS: [&str; 21] = [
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
const MAX_JUMPS: usize = 16;

/// One proc definition: the procs its body calls, and its declared locals and
/// parsed body.
struct ProcDef {
    calls: Vec<String>,
    block: Option<Block>,
}

/// One `[kind,name]` block: its declared parameters (labels) and body.
#[derive(Debug, Clone)]
struct Block {
    params: Vec<String>,
    body: Vec<Stmt>,
    /// Conservative read marker used only to retain membership provenance.
    reads_members: bool,
}

/// A green journal row proves `progress >= complete`. Equality additionally
/// needs an upper bound across every script, including queues and dialogue.
/// This deliberately over-approximates writes: comparisons also count, and
/// any dynamic or multi-target assignment removes the equality proof.
fn retain_quest_upper_bounds(
    text: &str,
    quests: &HashMap<String, (api::selected::FactKey, i32)>,
    constants: &HashMap<String, i32>,
    exact: &mut HashSet<String>,
) {
    let Some(tokens) = lex(text) else {
        exact.clear();
        return;
    };
    for (index, token) in tokens.iter().enumerate() {
        let Tok::Word(name) = token else {
            continue;
        };
        let Some(varp) = name.strip_prefix('%').filter(|varp| exact.contains(*varp)) else {
            continue;
        };
        let mut after = index + 1;
        while tokens.get(after) == Some(&Tok::Punct(","))
            && matches!(tokens.get(after + 1), Some(Tok::Word(name)) if name.starts_with('%') || name.starts_with('$'))
        {
            after += 2;
        }
        if tokens.get(after) != Some(&Tok::Punct("=")) {
            continue;
        }
        let scalar = match tokens.get(after + 1) {
            Some(Tok::Num(value)) => Some(*value),
            Some(Tok::Word(name)) => name
                .strip_prefix('^')
                .and_then(|name| constants.get(name))
                .copied(),
            _ => None,
        };
        let scalar_ends = matches!(
            tokens.get(after + 2),
            Some(Tok::Punct(";" | ")" | "&" | "|" | ","))
        );
        if after != index + 1
            || index.checked_sub(1).and_then(|index| tokens.get(index)) == Some(&Tok::Punct(","))
            || !scalar_ends
            || !scalar.is_some_and(|value| value <= quests[varp].1)
        {
            exact.remove(varp);
        }
    }
}

/// Content-proven bounds for a quest signal. Journal authority is separate:
/// a shared journal row cannot prove which underlying signal is complete.
#[derive(Debug, Clone, Copy)]
struct QuestStageFacts {
    colour_authoritative: bool,
    stage_domain: Option<api::selected::InclusiveRange>,
    transmission: api::game_data::Transmission,
}
fn authoritative_stage_domain(facts: QuestStageFacts, complete: i32) -> Option<(i32, i32)> {
    if facts.transmission != api::game_data::Transmission::NotTransmitted || complete <= 0 {
        return None;
    }
    let domain = facts.stage_domain?;
    let (Some(min), Some(max)) = (domain.min, domain.max) else {
        return None;
    };
    (min == 0 && max >= complete).then_some((min, max))
}

/// The exact interval on which a comparison has the selected branch value.
/// A disjoint complement (for an interior `=`/`!`) has no single safe window.
fn comparison_window(
    op: CmpOp,
    branch_value: bool,
    threshold: i32,
    domain_min: i32,
    domain_max: i32,
) -> Option<api::selected::InclusiveRange> {
    let except_threshold = || {
        if threshold < domain_min || threshold > domain_max {
            Some((domain_min, domain_max))
        } else if threshold == domain_min {
            Some((domain_min.checked_add(1)?, domain_max))
        } else if threshold == domain_max {
            Some((domain_min, domain_max.checked_sub(1)?))
        } else {
            None
        }
    };
    let interval = match (op, branch_value) {
        (CmpOp::Eq, true) | (CmpOp::Ne, false) => Some((threshold, threshold)),
        (CmpOp::Eq, false) | (CmpOp::Ne, true) => except_threshold(),
        (CmpOp::Lt, true) => Some((domain_min, threshold.checked_sub(1)?)),
        (CmpOp::Lt, false) => Some((threshold, domain_max)),
        (CmpOp::Le, true) => Some((domain_min, threshold)),
        (CmpOp::Le, false) => Some((threshold.checked_add(1)?, domain_max)),
        (CmpOp::Gt, true) => Some((threshold.checked_add(1)?, domain_max)),
        (CmpOp::Gt, false) => Some((domain_min, threshold)),
        (CmpOp::Ge, true) => Some((threshold, domain_max)),
        (CmpOp::Ge, false) => Some((domain_min, threshold.checked_sub(1)?)),
    }?;
    let (min, max) = (interval.0.max(domain_min), interval.1.min(domain_max));
    (min <= max).then_some(api::selected::InclusiveRange {
        min: Some(min),
        max: Some(max),
    })
}

fn comparison_value(op: CmpOp, min: i32, max: i32, threshold: i32) -> Option<bool> {
    match op {
        CmpOp::Eq if min == max => Some(min == threshold),
        CmpOp::Eq if threshold < min || threshold > max => Some(false),
        CmpOp::Ne if min == max => Some(min != threshold),
        CmpOp::Ne if threshold < min || threshold > max => Some(true),
        CmpOp::Lt if max < threshold => Some(true),
        CmpOp::Lt if min >= threshold => Some(false),
        CmpOp::Le if max <= threshold => Some(true),
        CmpOp::Le if min > threshold => Some(false),
        CmpOp::Gt if min > threshold => Some(true),
        CmpOp::Gt if max <= threshold => Some(false),
        CmpOp::Ge if min >= threshold => Some(true),
        CmpOp::Ge if max < threshold => Some(false),
        _ => None,
    }
}

/// The script facts an opener evaluation reads.
struct Sources {
    oplocs: [HashMap<String, Vec<Option<Block>>>; 5],
    oplocu: HashMap<String, Vec<Option<Block>>>,
    quest_complete: HashMap<String, (api::selected::FactKey, i32)>,
    quest_stage: HashMap<String, QuestStageFacts>,
    /// Selected quest identity for each unambiguous named progress signal,
    /// including quests whose completion value is not positive.
    quest_signals: HashMap<String, api::selected::FactKey>,
    /// Varp names whose every possible source write is bounded by completion.
    quest_exact: HashSet<String>,
    labels: HashMap<String, Vec<Option<Block>>>,
    timers: HashMap<String, Vec<Option<Block>>>,
    /// Proc name → each definition's normalized header parameters + body,
    /// and its parsed body.
    procs: HashMap<String, Vec<ProcDef>>,
    /// Procs proven (or refuted) never to move the player.
    non_moving: RefCell<HashMap<String, bool>>,
    constants: HashMap<String, i32>,
    varps: HashMap<String, i32>,
    objs: HashMap<String, i32>,
    ids: HashMap<String, i32>,
    /// Obj id → unambiguous primary equipment slot from its content config.
    worn_slots: HashMap<i32, i32>,
}

impl Sources {
    fn read(
        content_root: &Path,
        ids: &HashMap<String, i32>,
        quests: Option<&QuestSource<'_>>,
    ) -> Self {
        let mut oplocs: [HashMap<String, Vec<Option<Block>>>; 5] =
            std::array::from_fn(|_| HashMap::new());
        let mut oplocu: HashMap<String, Vec<Option<Block>>> = HashMap::new();
        let mut labels: HashMap<String, Vec<Option<Block>>> = HashMap::new();
        let mut timers: HashMap<String, Vec<Option<Block>>> = HashMap::new();
        let mut procs: HashMap<String, Vec<ProcDef>> = HashMap::new();
        let constants = script_constants(content_root);
        let mut quest_signals = HashMap::new();
        for row in quests
            .into_iter()
            .flat_map(|quests| &quests.facts.rows)
            .filter(|row| !row.varp.is_empty() && row.varp_id >= 0)
        {
            quest_signals
                .entry(row.varp.clone())
                .and_modify(|identity| *identity = None)
                .or_insert_with(|| Some(api::selected::FactKey::new(&row.id)));
        }
        let quest_signals = quest_signals
            .into_iter()
            .filter_map(|(signal, identity)| identity.map(|quest| (signal, quest)))
            .collect();
        let quest_complete: HashMap<_, _> = quests
            .into_iter()
            .flat_map(|quests| &quests.facts.rows)
            .filter(|row| !row.varp.is_empty() && row.varp_id >= 0 && row.complete > 0)
            .map(|row| {
                (
                    row.varp.clone(),
                    (api::selected::FactKey::new(&row.id), row.complete),
                )
            })
            .collect();
        let quest_stage: HashMap<_, _> = quests
            .into_iter()
            .flat_map(|quests| &quests.facts.rows)
            .filter(|row| !row.varp.is_empty() && row.varp_id >= 0 && row.complete > 0)
            .map(|row| {
                (
                    row.varp.clone(),
                    QuestStageFacts {
                        colour_authoritative: row.colour_authoritative,
                        stage_domain: row.stage_domain,
                        transmission: row.transmission,
                    },
                )
            })
            .collect();
        let mut quest_exact = quest_complete.keys().cloned().collect();
        let all_scripts_read = visit_rs2(&content_root.join("scripts"), &mut |text| {
            retain_quest_upper_bounds(text, &quest_complete, &constants, &mut quest_exact);
            for (kind, name, params, body) in header_blocks(text) {
                let reads_members = body.contains("map_members");
                if kind == "oplocu" {
                    oplocu
                        .entry(name)
                        .or_default()
                        .push(parse_body(&body).map(|body| Block {
                            params,
                            body,
                            reads_members,
                        }));
                    continue;
                }
                if let Some(option) = oploc_option(&kind).filter(|op| (1..=5).contains(op)) {
                    oplocs[(option - 1) as usize].entry(name).or_default().push(
                        parse_body(&body).map(|body| Block {
                            params,
                            body,
                            reads_members,
                        }),
                    );
                    continue;
                }
                match kind.as_str() {
                    "label" => {
                        labels
                            .entry(name)
                            .or_default()
                            .push(parse_body(&body).map(|body| Block {
                                params,
                                body,
                                reads_members,
                            }))
                    }
                    "timer" => {
                        timers
                            .entry(name)
                            .or_default()
                            .push(parse_body(&body).map(|body| Block {
                                params,
                                body,
                                reads_members,
                            }))
                    }
                    "proc" => procs.entry(name).or_default().push(ProcDef {
                        calls: proc_calls(&body),
                        block: parse_body(&body).map(|body| Block {
                            params,
                            body,
                            reads_members,
                        }),
                    }),
                    _ => {}
                }
            }
        });
        if !all_scripts_read {
            quest_exact.clear();
        }
        let objs = obj_ids_by_name(content_root);
        let worn_slots = worn_slot_facts(content_root, &objs, &constants);
        Self {
            oplocs,
            quest_complete,
            quest_stage,
            quest_signals,
            quest_exact,
            oplocu,
            labels,
            timers,
            procs,
            non_moving: RefCell::new(HashMap::new()),
            constants,
            varps: varp_ids_by_name(content_root),
            objs,
            ids: ids.clone(),
            worn_slots,
        }
    }

    /// The [`MODELLED_PROCS`] this content defines exactly once, and whose
    /// whole call closure is modelled and defined exactly once too.
    fn supported_procs(&self) -> HashSet<String> {
        let defined_once = |name: &str| match self.procs.get(name).map(Vec::as_slice) {
            Some([definition]) => Some(definition),
            _ => None,
        };
        MODELLED_PROCS
            .into_iter()
            .filter(|name| {
                let mut seen = HashSet::new();
                let mut pending = vec![*name];
                while let Some(n) = pending.pop() {
                    if !seen.insert(n) {
                        continue;
                    }
                    if !MODELLED_PROCS.contains(&n) {
                        return false;
                    }
                    let Some(definition) = defined_once(n) else {
                        return false;
                    };
                    pending.extend(definition.calls.iter().map(String::as_str));
                }
                true
            })
            .map(str::to_owned)
            .collect()
    }

    fn has_member_reads(&self, block: &Block) -> bool {
        if block.reads_members {
            return true;
        }
        forced::reachable_calls(block, self).iter().any(|call| {
            let block = if let Some(name) = call.strip_prefix('~') {
                match self.procs.get(name).map(Vec::as_slice) {
                    Some(
                        [ProcDef {
                            block: Some(block), ..
                        }],
                    ) => Some(block),
                    _ => None,
                }
            } else if let Some(name) = call.strip_prefix('@') {
                match Self::one(&self.labels, name) {
                    Lookup::Found(block) => Some(block),
                    _ => None,
                }
            } else {
                None
            };
            block.is_some_and(|block| block.reads_members)
        })
    }

    /// Whether a proc provably never moves the player: defined once, parsed,
    /// and every statement of it certified ([`Sources::certified`]). A proc
    /// on a call cycle is unproven.
    fn proc_non_moving(&self, name: &str) -> bool {
        if let Some(&known) = self.non_moving.borrow().get(name) {
            return known;
        }
        self.non_moving.borrow_mut().insert(name.to_string(), false);
        let proven = match self.procs.get(name).map(Vec::as_slice) {
            Some(
                [ProcDef {
                    block: Some(block), ..
                }],
            ) => block.body.iter().all(|s| self.certified(s)),
            _ => false,
        };
        self.non_moving
            .borrow_mut()
            .insert(name.to_string(), proven);
        proven
    }

    /// Whether a statement provably never moves the player or hands control
    /// elsewhere: it is fully structured (no [`Stmt::Other`]) and every call
    /// it makes — in conditions, arguments, arithmetic, returned values and
    /// string interpolations — is a [`NON_MOVING_COMMANDS`] command or a
    /// `~proc` proven non-moving. An `@label` jump or any other command is
    /// uncertified.
    fn certified(&self, stmt: &Stmt) -> bool {
        if stmt.has_unstructured() {
            return false;
        }
        let mut calls = Vec::new();
        stmt.calls(&mut calls);
        calls.iter().all(|c| match c.strip_prefix('~') {
            Some(p) => self.proc_non_moving(p),
            None => NON_MOVING_COMMANDS.contains(&c.as_str()),
        })
    }

    fn one<'s>(map: &'s HashMap<String, Vec<Option<Block>>>, name: &str) -> Lookup<'s> {
        match map.get(name).map(Vec::as_slice) {
            None => Lookup::Missing,
            Some([Some(block)]) => Lookup::Found(block),
            Some(_) => Lookup::Unusable,
        }
    }
}

/// A named object's primary `wearpos` determines where the engine equips
/// it. Slot-sensitive gates are representable by equipped ids only when
/// this declaration agrees with the script's slot. Missing, unresolved or
/// conflicting declarations prove nothing; secondary coverage slots do
/// not contain the object and are deliberately not admitted.
pub(super) fn worn_slot_facts(
    content_root: &Path,
    objs: &HashMap<String, i32>,
    constants: &HashMap<String, i32>,
) -> HashMap<i32, i32> {
    let mut out = HashMap::new();
    let mut conflicted = HashSet::new();
    visit_configs(&content_root.join("scripts"), "obj", &mut |text| {
        let mut row: Option<(i32, Option<i32>, bool)> = None;
        let mut flush = |row: &mut Option<(i32, Option<i32>, bool)>| {
            let Some((id, slot, valid)) = row.take() else {
                return;
            };
            match (out.get(&id).copied(), slot.filter(|_| valid)) {
                (_, None) => {
                    out.remove(&id);
                    conflicted.insert(id);
                }
                (Some(previous), Some(value)) if previous != value => {
                    out.remove(&id);
                    conflicted.insert(id);
                }
                (_, Some(value)) if !conflicted.contains(&id) => {
                    out.insert(id, value);
                }
                _ => {}
            }
        };
        for raw in text.lines() {
            let line = raw.split("//").next().unwrap_or("").trim();
            if let Some(name) = config_header(line) {
                flush(&mut row);
                row = objs.get(name).map(|&id| (id, None, true));
            } else if let (Some((_, previous, valid)), Some(slot)) =
                (row.as_mut(), line.strip_prefix("wearpos="))
            {
                // Config equip enum names and script constants use different
                // spellings for the two hand slots; their values stay content-derived.
                let slot = match slot.trim() {
                    "righthand" => "rhand",
                    "lefthand" => "lhand",
                    slot => slot,
                };
                let slot = constants.get(&format!("wearpos_{slot}")).copied();
                *valid &= slot.is_some() && previous.is_none_or(|value| slot == Some(value));
                *previous = slot;
            }
        }
        flush(&mut row);
    });
    out
}

enum Lookup<'s> {
    Missing,
    Found(&'s Block),
    Unusable,
}

/// The procs a proc body calls (`~name` tokens).
fn proc_calls(body: &str) -> Vec<String> {
    lex(body)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|t| match t {
            Tok::Word(w) => w.strip_prefix('~').map(str::to_string),
            _ => None,
        })
        .collect()
}

/// `[kind,name]` headers with their body text, including one-line bodies
/// (`[oploc1,herodoor_l] @open_heroes_guild(^left);`) and parameter lists
/// (`[label,open_legends_door](int $side)`), which `script_blocks` cannot
/// see. Returns `(kind, name, parameter names, body)`.
pub(super) fn header_blocks(text: &str) -> Vec<(String, String, Vec<String>, String)> {
    super::script_text::collect_script_blocks(text, |line| {
        let Some(header) = super::script_text::parse_script_header(
            line,
            super::script_text::ScriptHeaderStyle::Secondary,
        ) else {
            return super::script_text::ScriptBlockLine::Body(line);
        };
        let (params, rest) = header_params(header.tail);
        super::script_text::ScriptBlockLine::Header {
            value: (header.kind.to_string(), header.name.to_string(), params),
            inline_body: Some(rest),
            inline_body_newline: true,
            keep: true,
        }
    })
    .into_iter()
    .map(|((kind, name, params), body)| (kind, name, params, body))
    .collect()
}

/// A header's `(type $a, type $b)` parameter list (and a proc's return
/// list) → the parameter names and the text after them.
fn header_params(after: &str) -> (Vec<String>, &str) {
    let mut rest = after.trim_start();
    let mut params = Vec::new();
    let mut first = true;
    while let Some(inner) = rest.strip_prefix('(') {
        let Some((list, tail)) = inner.split_once(')') else {
            break;
        };
        if first {
            params = list
                .split(',')
                .filter_map(|p| p.split_whitespace().nth(1))
                .map(str::to_string)
                .collect();
        }
        first = false;
        rest = tail.trim_start();
    }
    (params, rest)
}

/// Requirements an evaluated path reads (see the module comment).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Needs {
    pub(super) varps: Vec<(i32, i32)>,
    pub(super) skills: Vec<(i32, i32)>,
    pub(super) items: Vec<(i32, i32)>,
    pub(super) worn: Vec<(i32, i32)>,
    pub(super) quests: Vec<api::selected::QuestGate>,
    pub(super) forbidden_held: Vec<i32>,
    pub(super) forbidden_worn: Vec<i32>,
    pub(super) members: bool,
}

impl Needs {
    pub(super) fn merge(&mut self, other: Needs) {
        self.varps.extend(other.varps);
        self.skills.extend(other.skills);
        self.items.extend(other.items);
        self.worn.extend(other.worn);
        self.quests.extend(other.quests);
        self.forbidden_held.extend(other.forbidden_held);
        self.forbidden_worn.extend(other.forbidden_worn);
        self.members |= other.members;
    }
}

/// Each key's largest minimum, sorted.
fn max_per_key(pairs: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut by: HashMap<i32, i32> = HashMap::new();
    for &(k, v) in pairs {
        let e = by.entry(k).or_insert(v);
        *e = (*e).max(v);
    }
    let mut out: Vec<_> = by.into_iter().collect();
    out.sort_unstable();
    out
}

/// A three-valued condition result with the requirements behind it.
struct Cond {
    value: Option<bool>,
    needs: Needs,
}

impl Cond {
    fn known(value: bool) -> Self {
        Cond {
            value: Some(value),
            needs: Needs::default(),
        }
    }

    fn unknown() -> Self {
        Cond {
            value: None,
            needs: Needs::default(),
        }
    }
}

/// A value an opener binds or passes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Val {
    Bool(bool),
    Int(i32),
    Coord(WorldTile),
    /// A loc id, the loc's own `next_loc_stage`, or the loc itself.
    Loc(LocRef),
    /// A proved usable held tool, whose priority-selected identity is opaque.
    Tool,
    /// A plain script name (synth, obj, category, …) or a string.
    Name(String),
    /// An observed equipment slot; category tests can prove which IDs must be absent.
    WornSlot(i32),
    WornCategory(i32),
    /// A tile relative to the player, for an opener run without a stand
    /// (a ladder climbed from any side): `movecoord(coord, dx, dy, dz)`.
    Rel(i32, i32, i32),
    /// Pure but not modelled (`loc_shape`, `~door_open(…)`).
    Opaque,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocRef {
    Id(i32),
    NextStage,
    Itself,
}

/// What the terminal call did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arrival {
    /// An open-and-close proc walked the player through the wall; the
    /// leaf it places.
    Door(LocRef),
    /// `~climb_ladder` jumped to this anchor landing; a direct `coord`
    /// displacement is kept separately for checked player-relative routing.
    Climb {
        to: WorldTile,
        player_delta: Option<WorldTile>,
    },
}

/// Where a path ended.
enum Flow {
    Next,
    Return,
    /// The terminal call ran, and whether the script has already ended
    /// after it (a `return`, or a jumped label's end).
    Crossed(Arrival, bool),
    Refused,
}

/// One evaluation context: the placement and, for a wall crossing, the
/// stand tile (a ladder has none: it is climbed from any side).
struct Eval<'s> {
    src: &'s Sources,
    /// The modelled engine procs this content defines ([`Sources::supported_procs`]).
    supported: &'s HashSet<String>,
    at: WorldTile,
    stand: Option<WorldTile>,
    angle: i32,
    needs: Needs,
    /// Whether this handler can be represented as an unconditional,
    /// side-effect-free player-relative landing.
    relative_landing_safe: bool,
    jumps: usize,
}

type Env = HashMap<String, Val>;

impl Eval<'_> {
    fn run(&mut self, stmts: &[Stmt], env: &mut Env) -> Flow {
        for (k, stmt) in stmts.iter().enumerate() {
            match self.stmt(stmt, env) {
                Flow::Next => {}
                Flow::Crossed(leaf, true) => return Flow::Crossed(leaf, true),
                // The rest of this block still runs after the crossing: it
                // may print or talk, never move the player or jump. A
                // `return` ends the script there, once the calls its value
                // makes have run.
                Flow::Crossed(leaf, false) => {
                    for rest in &stmts[k + 1..] {
                        if !self.src.certified(rest) && !forced::obstacles::pinned_inert(rest) {
                            return Flow::Refused;
                        }
                        self.relative_landing_safe &= !relative_landing_side_effect(rest);
                        if matches!(rest, Stmt::Return(_) | Stmt::ReturnValue(_)) {
                            return Flow::Crossed(leaf, true);
                        }
                    }
                    return Flow::Crossed(leaf, false);
                }
                other => return other,
            }
        }
        Flow::Next
    }

    fn stmt(&mut self, stmt: &Stmt, env: &mut Env) -> Flow {
        if forced::obstacles::pinned_inert(stmt) {
            return Flow::Next;
        }
        match stmt {
            Stmt::Block(body) => self.run(body, env),
            // A returned value computed by a call is not modelled.
            Stmt::Return(calls) if calls.is_empty() => Flow::Return,
            Stmt::Return(_) => Flow::Refused,
            Stmt::ReturnValue(_) => {
                let mut calls = Vec::new();
                stmt.calls(&mut calls);
                if calls.is_empty() {
                    Flow::Return
                } else {
                    Flow::Refused
                }
            }
            // A branch that only prints or drops items cannot change the
            // crossing, so its condition is not a requirement — provided
            // nothing in it (the condition, an argument, an interpolation)
            // calls anything but certified commands and procs.
            Stmt::If(arms, other)
                if arms.iter().all(|(_, body)| inert(body))
                    && other.as_deref().is_none_or(inert)
                    && self.src.certified(stmt) =>
            {
                self.relative_landing_safe &= !relative_landing_side_effect(stmt);
                Flow::Next
            }
            Stmt::If(arms, other) => {
                for (cond, body) in arms {
                    let c = self.cond(cond, env);
                    let Some(value) = c.value else {
                        return Flow::Refused;
                    };
                    self.needs.merge(c.needs);
                    if value {
                        return self.run(body, env);
                    }
                }
                match other {
                    Some(body) => self.run(body, env),
                    None => Flow::Next,
                }
            }
            Stmt::Jump(name, args) => self.jump(name, args, env),
            Stmt::Def(var, value) => {
                let v = match value {
                    None => Some(Val::Opaque),
                    Some(e) => self.value(e, env),
                };
                match v {
                    Some(v) => {
                        env.insert(var.clone(), v);
                        Flow::Next
                    }
                    None => Flow::Refused,
                }
            }
            // A local rebinding keeps the path deterministic; a varp or
            // any other write changes game state and is refused.
            Stmt::Assign(lhs, value) => {
                if !lhs.iter().all(|w| w.starts_with('$')) {
                    return Flow::Refused;
                }
                let v = match lhs.as_slice() {
                    [_] => self.value(value, env),
                    _ => self.value(value, env).map(|_| Val::Opaque),
                };
                match v {
                    Some(v) => {
                        for w in lhs {
                            env.insert(w.clone(), v.clone());
                        }
                        Flow::Next
                    }
                    None => Flow::Refused,
                }
            }
            Stmt::Call(name, args) => {
                if let Some(proc) = name.strip_prefix('~') {
                    return self.open(proc, args, env);
                }
                if INERT_CALLS.contains(&name.as_str())
                    && args.iter().all(|a| self.value(a, env).is_some())
                {
                    self.relative_landing_safe &= name == "p_arrivedelay";
                    Flow::Next
                } else {
                    Flow::Refused
                }
            }
            Stmt::While(..) | Stmt::Switch(..) | Stmt::Other(_) => Flow::Refused,
        }
    }

    fn jump(&mut self, name: &str, args: &[Expr], env: &Env) -> Flow {
        self.jumps += 1;
        if self.jumps > MAX_JUMPS {
            return Flow::Refused;
        }
        let Lookup::Found(block) = Sources::one(&self.src.labels, name) else {
            return Flow::Refused;
        };
        if block.params.len() != args.len() {
            return Flow::Refused;
        }
        let mut inner = Env::new();
        for (param, arg) in block.params.iter().zip(args) {
            let Some(v) = self.value(arg, env) else {
                return Flow::Refused;
            };
            inner.insert(param.clone(), v);
        }
        // A jump never returns to its caller: the label's end ends the
        // script.
        match self.run(&block.body, &mut inner) {
            Flow::Next => Flow::Return,
            Flow::Crossed(leaf, _) => Flow::Crossed(leaf, true),
            other => other,
        }
    }

    /// A supported crossing or the modelled passability side effect.
    /// Every other proc remains a refusal.
    fn open(&mut self, proc: &str, args: &[Expr], env: &Env) -> Flow {
        if proc == "black_knights_aggro" {
            return if self.supported.contains(proc)
                && matches!(args, [first, all]
                    if matches!(self.value(first, env), Some(Val::Coord(_)))
                        && matches!(self.value(all, env), Some(Val::Coord(_))))
            {
                self.relative_landing_safe = false;
                Flow::Next
            } else {
                Flow::Refused
            };
        }
        if proc == "climb_ladder" {
            return self.climb(args, env);
        }
        let Some(spec) = OPEN_PROCS.iter().find(|p| p.name == proc) else {
            return Flow::Refused;
        };
        if !self.supported.contains(spec.name) {
            return Flow::Refused;
        }
        let mut vals = Vec::with_capacity(args.len());
        for a in args {
            let Some(v) = self.value(a, env) else {
                return Flow::Refused;
            };
            vals.push(v);
        }
        let Some(stand) = self.stand else {
            return Flow::Refused;
        };
        if vals.get(spec.entering) != Some(&Val::Bool(stand == self.at)) {
            return Flow::Refused;
        }
        // A proc handed the loc explicitly must be handed this loc.
        if let Some([ty, _shape, angle, coord]) = spec.loc_args {
            if vals.get(ty) != Some(&Val::Loc(LocRef::Itself))
                || vals.get(angle) != Some(&Val::Int(self.angle))
                || vals.get(coord) != Some(&Val::Coord(self.at))
            {
                return Flow::Refused;
            }
        }
        let leaf = match spec.leaf {
            OpenLeaf::NextStage => {
                let left = self.src.constants.get("left").copied();
                let right = self.src.constants.get("right").copied();
                let sided = spec.side.and_then(|side| vals.get(side)).is_some_and(
                    |value| matches!(value, Val::Int(s) if Some(*s) == left || Some(*s) == right),
                );
                if !sided {
                    return Flow::Refused;
                }
                Some(LocRef::NextStage)
            }
            OpenLeaf::Argument(index) => match vals.get(index) {
                Some(Val::Loc(leaf)) => Some(*leaf),
                Some(Val::Name(name)) => loc_pack_id(name, &self.src.ids).map(LocRef::Id),
                _ => None,
            },
            OpenLeaf::Fixed(name) => loc_pack_id(name, &self.src.ids).map(LocRef::Id),
        };
        match leaf {
            Some(leaf) => Flow::Crossed(Arrival::Door(leaf), false),
            None => Flow::Refused,
        }
    }

    /// `~climb_ladder(<dest>, <up>)` on a ladder (no stand): the proc
    /// `p_telejump`s to `<dest>`. A player-relative dest bakes from the
    /// loc tile the way [`landing_tile`] does for `ladders.rs2` — a pure
    /// level change or a cellar `z ± 6400` shift; any horizontal shift
    /// depends on the side the player climbed from and is refused.
    fn climb(&mut self, args: &[Expr], env: &Env) -> Flow {
        if self.stand.is_some() || !self.supported.contains("climb_ladder") {
            return Flow::Refused;
        }
        let [dest, up] = args else {
            return Flow::Refused;
        };
        if !matches!(self.value(up, env), Some(Val::Bool(_))) {
            return Flow::Refused;
        }
        let (to, player_delta) = match self.value(dest, env) {
            Some(Val::Coord(to)) => (to, None),
            Some(Val::Rel(0, dy, 0)) => (
                WorldTile {
                    level: self.at.level + dy,
                    ..self.at
                },
                Some(WorldTile {
                    x: 0,
                    z: 0,
                    level: dy,
                }),
            ),
            Some(Val::Rel(0, 0, dz)) if dz == CELLAR_SHIFT || dz == -CELLAR_SHIFT => (
                WorldTile {
                    z: self.at.z + dz,
                    ..self.at
                },
                Some(WorldTile {
                    x: 0,
                    z: dz,
                    level: 0,
                }),
            ),
            _ => return Flow::Refused,
        };
        Flow::Crossed(Arrival::Climb { to, player_delta }, false)
    }

    /// A pure expression's value, or `None` for anything with an effect
    /// or an unbound local.
    fn value(&self, e: &Expr, env: &Env) -> Option<Val> {
        match e {
            Expr::Num(n) => Some(Val::Int(*n)),
            // Text whose interpolations only format values.
            Expr::Str(calls) if calls.iter().all(|c| PURE_OPAQUE.contains(&c.as_str())) => {
                Some(Val::Name(String::new()))
            }
            Expr::Str(_) => None,
            Expr::Word(w) => self.word(w, env),
            Expr::Call(name, args) => self.call_value(name, args, env),
            Expr::Cmp(..)
            | Expr::And(..)
            | Expr::Or(..)
            | Expr::Arithmetic(..)
            | Expr::Other(_) => None,
        }
    }

    fn word(&self, w: &str, env: &Env) -> Option<Val> {
        Some(match w {
            "true" => Val::Bool(true),
            "false" => Val::Bool(false),
            "coord" => match self.stand {
                Some(stand) => Val::Coord(stand),
                None => Val::Rel(0, 0, 0),
            },
            "loc_coord" => Val::Coord(self.at),
            "loc_angle" => Val::Int(self.angle),
            "loc_type" => Val::Loc(LocRef::Itself),
            "loc_shape" | "null" => Val::Opaque,
            "last_useitem" => env.get(w)?.clone(),
            _ if w.starts_with('$') => env.get(w)?.clone(),
            _ if w.starts_with('^') => Val::Int(*self.src.constants.get(&w[1..])?),
            _ if w.starts_with(['%', '~', '@', '.']) => return None,
            _ => match coord_literal(w) {
                Some((level, x, z)) => Val::Coord(WorldTile { x, z, level }),
                None => Val::Name(w.to_string()),
            },
        })
    }

    fn call_value(&self, name: &str, args: &[Expr], env: &Env) -> Option<Val> {
        let vals: Option<Vec<Val>> = args.iter().map(|a| self.value(a, env)).collect();
        let vals = vals?;
        match (name, vals.as_slice()) {
            ("~check_axis", [Val::Coord(c), Val::Coord(l), Val::Int(angle)])
                if self.supported.contains("check_axis") =>
            {
                Some(Val::Bool(check_axis(*c, *l, *angle)))
            }
            ("~check_axis_locactive", [Val::Coord(c)])
                if self.supported.contains("check_axis_locactive") =>
            {
                Some(Val::Bool(check_axis(*c, self.at, self.angle)))
            }
            ("coordx", [Val::Coord(c)]) => Some(Val::Int(c.x)),
            ("coordz", [Val::Coord(c)]) => Some(Val::Int(c.z)),
            ("coordy", [Val::Coord(c)]) => Some(Val::Int(c.level)),
            ("movecoord", [Val::Coord(c), Val::Int(dx), Val::Int(dy), Val::Int(dz)]) => {
                Some(Val::Coord(WorldTile {
                    x: c.x + dx,
                    z: c.z + dz,
                    level: c.level + dy,
                }))
            }
            ("movecoord", [Val::Rel(x, y, z), Val::Int(dx), Val::Int(dy), Val::Int(dz)]) => {
                Some(Val::Rel(x + dx, y + dy, z + dz))
            }
            ("loc_param", [Val::Name(p)]) if p == "next_loc_stage" => {
                Some(Val::Loc(LocRef::NextStage))
            }
            ("lc_param", [Val::Loc(LocRef::Itself), Val::Name(p)]) if p == "next_loc_stage" => {
                Some(Val::Loc(LocRef::NextStage))
            }
            ("~door_open", [_, _]) if self.supported.contains("door_open") => Some(Val::Opaque),
            ("loc_param", [_]) => Some(Val::Opaque),
            _ if PURE_OPAQUE.contains(&name) => Some(Val::Opaque),
            _ => None,
        }
    }

    /// A condition under the "past every threshold" assumption.
    fn cond(&self, e: &Expr, env: &Env) -> Cond {
        match e {
            // Either true disjunct decides; the cheaper proof is kept.
            Expr::Or(a, b) => {
                let (a, b) = (self.cond(a, env), self.cond(b, env));
                match (a.value, b.value) {
                    (Some(true), Some(true)) => cheaper(a, b),
                    (Some(true), _) => a,
                    (_, Some(true)) => b,
                    (Some(false), Some(false)) => both(false, a, b),
                    _ => Cond::unknown(),
                }
            }
            // Either false conjunct decides; the cheaper proof is kept.
            Expr::And(a, b) => {
                let (a, b) = (self.cond(a, env), self.cond(b, env));
                match (a.value, b.value) {
                    (Some(false), Some(false)) => cheaper(a, b),
                    (Some(false), _) => a,
                    (_, Some(false)) => b,
                    (Some(true), Some(true)) => both(true, a, b),
                    _ => Cond::unknown(),
                }
            }
            Expr::Cmp(op, lhs, rhs) => self.compare(*op, lhs, rhs, env),
            _ => Cond::unknown(),
        }
    }

    fn compare(&self, op: CmpOp, lhs: &Expr, rhs: &Expr, env: &Env) -> Cond {
        let Some(rhs_val) = self.value(rhs, env) else {
            return Cond::unknown();
        };
        match lhs {
            Expr::Word(w) if w.starts_with('%') => {
                let (Some(&id), Val::Int(c)) = (self.src.varps.get(&w[1..]), rhs_val) else {
                    return Cond::unknown();
                };
                if let (Some((quest, complete)), Some(facts)) = (
                    self.src.quest_complete.get(&w[1..]),
                    self.src.quest_stage.get(&w[1..]),
                ) {
                    if let Some((min, max)) = authoritative_stage_domain(*facts, *complete) {
                        let value = if op == CmpOp::Eq && c != 0 {
                            true
                        } else {
                            past_threshold(op, c).0
                        };
                        let Some(values) = comparison_window(op, value, c, min, max) else {
                            return Cond::unknown();
                        };
                        // A green journal row is canonical only when the
                        // authoritative domain makes completion exact.
                        let gate = if facts.colour_authoritative
                            && max == *complete
                            && values.min == Some(*complete)
                            && values.max == Some(*complete)
                        {
                            api::selected::QuestGate::Complete(quest.clone())
                        } else {
                            api::selected::QuestGate::Window(api::selected::StageWindow {
                                quest: quest.clone(),
                                signal: api::selected::FactKey::new(&w[1..]),
                                values,
                            })
                        };
                        return Cond {
                            value: Some(value),
                            needs: Needs {
                                quests: vec![gate],
                                ..Needs::default()
                            },
                        };
                    }
                }
                let (value, min) = past_threshold(op, c);
                Cond {
                    value: Some(value),
                    needs: Needs {
                        varps: vec![(id, min)],
                        ..Needs::default()
                    },
                }
            }
            Expr::Word(w) if w == "map_members" => {
                // A members world: `map_members` reads `^true`.
                let (Some(&t), Val::Int(c)) = (self.src.constants.get("true"), rhs_val) else {
                    return Cond::unknown();
                };
                let value = match op {
                    CmpOp::Eq => c == t,
                    CmpOp::Ne => c != t,
                    _ => return Cond::unknown(),
                };
                Cond {
                    value: Some(value),
                    needs: Needs {
                        members: true,
                        ..Needs::default()
                    },
                }
            }
            Expr::Call(f, args) if f == "stat" => {
                let (Some(skill), Val::Int(c)) = (stat_id(args), rhs_val) else {
                    return Cond::unknown();
                };
                let (value, min) = past_threshold(op, c);
                Cond {
                    value: Some(value),
                    needs: Needs {
                        skills: vec![(skill, min)],
                        ..Needs::default()
                    },
                }
            }
            Expr::Call(f, args) if f == "inv_getobj" => {
                let [Expr::Word(inv), slot] = args.as_slice() else {
                    return Cond::unknown();
                };
                let (Some(Val::Int(slot)), Val::Name(obj)) = (self.value(slot, env), rhs_val)
                else {
                    return Cond::unknown();
                };
                let Some(&obj) = self.src.objs.get(&obj) else {
                    return Cond::unknown();
                };
                if inv != "worn" || self.src.worn_slots.get(&obj) != Some(&slot) {
                    return Cond::unknown();
                }
                let value = match op {
                    CmpOp::Eq => true,
                    CmpOp::Ne => false,
                    _ => return Cond::unknown(),
                };
                Cond {
                    value: Some(value),
                    needs: Needs {
                        worn: vec![(obj, 1)],
                        ..Needs::default()
                    },
                }
            }
            Expr::Call(f, args) if f == "inv_total" => {
                let ([Expr::Word(inv), Expr::Word(obj)], Val::Int(c)) = (args.as_slice(), rhs_val)
                else {
                    return Cond::unknown();
                };
                let Some(&obj) = self.src.objs.get(obj) else {
                    return Cond::unknown();
                };
                let (value, min) = past_threshold(op, c);
                let needs = match inv.as_str() {
                    "inv" => Needs {
                        items: vec![(obj, min)],
                        ..Needs::default()
                    },
                    // One worn obj of a kind is all a slot holds.
                    "worn" if min <= 1 => Needs {
                        worn: vec![(obj, min)],
                        ..Needs::default()
                    },
                    _ => return Cond::unknown(),
                };
                Cond {
                    value: Some(value),
                    needs,
                }
            }
            _ => {
                let Some(lhs_val) = self.value(lhs, env) else {
                    return Cond::unknown();
                };
                match (lhs_val, rhs_val) {
                    (Val::Int(a), Val::Int(b)) => Cond::known(match op {
                        CmpOp::Eq => a == b,
                        CmpOp::Ne => a != b,
                        CmpOp::Lt => a < b,
                        CmpOp::Le => a <= b,
                        CmpOp::Gt => a > b,
                        CmpOp::Ge => a >= b,
                    }),
                    (Val::Bool(a), Val::Bool(b)) => match op {
                        CmpOp::Eq => Cond::known(a == b),
                        CmpOp::Ne => Cond::known(a != b),
                        _ => Cond::unknown(),
                    },
                    (Val::Coord(a), Val::Coord(b)) => match op {
                        CmpOp::Eq => Cond::known(a == b),
                        CmpOp::Ne => Cond::known(a != b),
                        _ => Cond::unknown(),
                    },
                    (Val::Name(a), Val::Name(b)) => match op {
                        CmpOp::Eq => Cond::known(a == b),
                        CmpOp::Ne => Cond::known(a != b),
                        _ => Cond::unknown(),
                    },
                    _ => Cond::unknown(),
                }
            }
        }
    }
}

/// Of two conditions with the same outcome, the one whose requirements
/// are cheaper for the bot to hold: none, then quest progress, then levels
/// and world membership, then items it must carry or wear.
fn cheaper(a: Cond, b: Cond) -> Cond {
    let cost = |n: &Needs| {
        n.varps.len()
            + 2 * n.skills.len()
            + usize::from(n.members) * 2
            + 4 * (n.items.len() + n.worn.len())
    };
    if cost(&b.needs) < cost(&a.needs) {
        b
    } else {
        a
    }
}

fn both(value: bool, a: Cond, b: Cond) -> Cond {
    let mut needs = a.needs;
    needs.merge(b.needs);
    Cond {
        value: Some(value),
        needs,
    }
}

/// `x <op> c` for an `x` past every threshold, and the smallest `x` with
/// the same outcome.
fn past_threshold(op: CmpOp, c: i32) -> (bool, i32) {
    match op {
        CmpOp::Ge => (true, c),
        CmpOp::Lt => (false, c),
        CmpOp::Gt | CmpOp::Ne => (true, c.saturating_add(1)),
        CmpOp::Le | CmpOp::Eq => (false, c.saturating_add(1)),
    }
}

fn stat_id(args: &[Expr]) -> Option<i32> {
    let [Expr::Word(name)] = args else {
        return None;
    };
    STATS.iter().position(|s| s == name).map(|i| i as i32)
}

/// Side effects excluded from the spatial-only player-relative mode. The
/// shared `p_arrivedelay` call is modeled timing and remains safe; its tick
/// is still priced by `extra_ticks("ladder_cellar")`.
fn relative_landing_side_effect(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Call(name, _) => INERT_CALLS.contains(&name.as_str()) && name != "p_arrivedelay",
        Stmt::Block(body) => body.iter().any(relative_landing_side_effect),
        Stmt::If(arms, other) => {
            arms.iter()
                .any(|(_, body)| body.iter().any(relative_landing_side_effect))
                || other
                    .as_deref()
                    .is_some_and(|body| body.iter().any(relative_landing_side_effect))
        }
        _ => false,
    }
}

/// `door_procs.rs2` `[proc,check_axis]`: the coord shares the loc's z for
/// a north/south wall, its x for a west/east wall.
fn check_axis(coord: WorldTile, loc: WorldTile, angle: i32) -> bool {
    match angle {
        1 | 3 => coord.z == loc.z,
        0 | 2 => coord.x == loc.x,
        _ => false,
    }
}

/// Statements that neither move, wait on input, write state nor bind:
/// inert calls and `if`s made only of them.
fn inert(stmts: &[Stmt]) -> bool {
    stmts.iter().all(|stmt| match stmt {
        Stmt::Call(name, _) => INERT_CALLS.contains(&name.as_str()),
        Stmt::Block(body) => inert(body),
        Stmt::If(arms, other) => {
            arms.iter().all(|(_, body)| inert(body)) && other.as_deref().is_none_or(inert)
        }
        _ => false,
    })
}

/// A loc's `category=` and `param=next_loc_stage` from every `.loc`
/// config (the `_unpack` trees included — the pack tool compiles them). A
/// loc declared twice with different values keeps neither.
fn loc_config_facts(
    content_root: &Path,
    ids: &HashMap<String, i32>,
) -> HashMap<i32, (Option<String>, Option<i32>)> {
    let mut out: HashMap<i32, (Option<String>, Option<i32>)> = HashMap::new();
    let mut conflicted: HashSet<i32> = HashSet::new();
    visit_loc_configs(&content_root.join("scripts"), &mut |text| {
        let mut cur: Option<(i32, Option<String>, Option<i32>)> = None;
        let mut flush = |cur: &mut Option<(i32, Option<String>, Option<i32>)>| {
            if let Some((id, category, stage)) = cur.take() {
                match out.get(&id) {
                    Some(prev) if prev.0 != category || prev.1 != stage => {
                        out.remove(&id);
                        conflicted.insert(id);
                    }
                    Some(_) => {}
                    None if conflicted.contains(&id) => {}
                    None => {
                        out.insert(id, (category, stage));
                    }
                }
            }
        };
        for raw in text.lines() {
            let line = raw.trim();
            if let Some(name) = config_header(line) {
                flush(&mut cur);
                cur = loc_pack_id(name, ids).map(|id| (id, None, None));
            } else if let Some((_, category, stage)) = cur.as_mut() {
                if let Some(value) = line.strip_prefix("category=") {
                    *category = Some(value.trim().to_string());
                } else if let Some(value) = line.strip_prefix("param=next_loc_stage,") {
                    *stage = stage_open_loc_id(value.trim(), ids);
                }
            }
        }
        flush(&mut cur);
    });
    out
}

/// Every block reachable from `block` through `@label` jumps (bounded),
/// and whether any names a terminal call — the loc is an opener at all.
fn names_terminal(src: &Sources, block: &Block) -> bool {
    let mut pending = vec![block];
    let mut seen: HashSet<*const Block> = HashSet::new();
    while let Some(b) = pending.pop() {
        if !seen.insert(b as *const Block) || seen.len() > MAX_JUMPS {
            continue;
        }
        let mut calls = Vec::new();
        b.body.iter().for_each(|s| s.calls(&mut calls));
        for c in &calls {
            if let Some(label) = c.strip_prefix('@') {
                if let Lookup::Found(next) = Sources::one(&src.labels, label) {
                    pending.push(next);
                }
            } else if c == "~climb_ladder"
                || OPEN_PROCS
                    .iter()
                    .any(|p| c.strip_prefix('~') == Some(p.name))
            {
                return true;
            }
        }
    }
    false
}

/// Stage-door crossings and guarded ladder climbs for every loc no earlier
/// producer covered (see the module comment): straight-wall placements
/// get a Door edge per proven crossing, centre-shaped ones a Ladder edge
/// per proven climb. The loc's own named `[oploc1]` block wins over its
/// category's; a loc whose opener never names a crossing proc or a climb
/// is not an opener and is not counted. A handler declared twice, a loc
/// whose names carry more than one block, or an opener that crosses
/// nowhere is counted and left out.
#[expect(
    clippy::too_many_arguments,
    reason = "Derivation needs content indexes, collision, quest facts, and audit outputs."
)]
pub(super) fn stage_door_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    loc_defs: &LocDefs,
    graph: &mut TransportGraph,
    collision: &WorldCollision,
    skipped: &mut HashMap<&'static str, usize>,
    observable: &ObservableGates,
    audit: &mut VarpGateAudit,
    quests: Option<&QuestSource<'_>>,
    mut shadow: Option<&mut super::nav_shadow::NavShadow>,
) {
    let src = Sources::read(content_root, ids, quests);
    let motion_facts = forced::forced_move_edges(
        content_root,
        &src,
        ids,
        positions,
        loc_defs,
        graph,
        collision,
        skipped,
        observable,
        audit,
    );
    let supported = src.supported_procs();
    if !OPEN_PROCS.iter().any(|p| supported.contains(p.name)) {
        bump(skipped, SKIP_STAGE_DOOR_PROCS, 1);
        motion_facts.entrances(forced::EntranceArgs {
            src: &src,
            positions,
            defs: loc_defs,
            graph,
            collision,
            skipped,
            observable,
            audit,
        });
        if let Some(shadow) = shadow.as_deref_mut() {
            shadow.run_auxiliary_entries(content_root, collision, observable);
        }
        return;
    }
    let facts = loc_config_facts(content_root, ids);
    // Loc-backed kinds only: an NPC hop's `loc_id` is an npc.pack id.
    let covered: HashSet<i32> = graph
        .edges
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                TransportKind::Door
                    | TransportKind::Ladder
                    | TransportKind::Stairs
                    | TransportKind::AgilityShortcut
                    | TransportKind::SpiritTree
            )
        })
        .map(|e| e.loc_id)
        .collect();
    // `ladders.rs2`/`stairs.rs2` blocks belong to the ladder/stairs
    // producer, which prices them per loc name (an unpriced one stays out).
    let vertical = vertical_rule_names(content_root);
    let mut names: HashMap<i32, Vec<&str>> = HashMap::new();
    for (name, &id) in ids {
        names.entry(id).or_default().push(name.as_str());
    }
    let mut loc_ids: Vec<i32> = positions.keys().copied().collect();
    loc_ids.sort_unstable();
    for id in loc_ids {
        let machine_only = names.get(&id).is_some_and(|loc_names| {
            loc_names.iter().any(|name| {
                super::nav_shadow::MACHINE_ONLY_SCRIPTED_DOOR_NAMES
                    .iter()
                    .any(|candidate| name.eq_ignore_ascii_case(candidate))
            })
        });
        let stage_owned = !covered.contains(&id)
            && !machine_only
            && !names
                .get(&id)
                .is_some_and(|ns| ns.iter().any(|name| vertical.contains(*name)));
        let placements = &positions[&id];
        if !placements.iter().any(|p| placement_role(p).is_some()) {
            continue;
        }
        let (category, stage) = facts.get(&id).cloned().unwrap_or((None, None));
        let own: Vec<Lookup> = names
            .get(&id)
            .into_iter()
            .flatten()
            .map(|n| Sources::one(&src.oplocs[0], n))
            .filter(|l| !matches!(l, Lookup::Missing))
            .collect();
        let handler = match own.as_slice() {
            [Lookup::Found(block)] => *block,
            [] => match category.map(|c| Sources::one(&src.oplocs[0], &format!("_{c}"))) {
                Some(Lookup::Found(block)) => block,
                Some(Lookup::Unusable) => {
                    bump(skipped, SKIP_STAGE_DOOR_CONFLICT, 1);
                    continue;
                }
                _ => continue,
            },
            _ => {
                bump(skipped, SKIP_STAGE_DOOR_CONFLICT, 1);
                continue;
            }
        };
        if !names_terminal(&src, handler) {
            continue;
        }
        let member_path = src.has_member_reads(handler);
        let emitted = graph.edges.len();
        let mut proven = false;
        let legacy_handler = shadow.as_ref().map(|_| {
            format!(
                "stage-door text evaluator ({} statements)",
                handler.body.len()
            )
        });
        for p in placements {
            let at = WorldTile {
                x: p.x,
                z: p.z,
                level: p.level,
            };
            let eval = |stand: Option<WorldTile>| {
                let mut eval = Eval {
                    src: &src,
                    supported: &supported,
                    at,
                    stand,
                    angle: p.angle,
                    needs: Needs::default(),
                    relative_landing_safe: true,
                    jumps: 0,
                };
                match eval.run(&handler.body, &mut Env::new()) {
                    Flow::Crossed(arrival, _) => {
                        Some((arrival, eval.needs, eval.relative_landing_safe))
                    }
                    _ => None,
                }
            };
            match placement_role(p) {
                Some(Role::Wall(angle_dir)) => {
                    for dir in [angle_dir, opposite(angle_dir)] {
                        let stand = if dir == angle_dir {
                            at
                        } else {
                            let (dx, dz) = dir_delta(angle_dir);
                            WorldTile {
                                x: at.x + dx,
                                z: at.z + dz,
                                level: at.level,
                            }
                        };
                        let stand_edge_start = graph.edges.len();
                        if stage_owned {
                            if let Some((Arrival::Door(leaf), needs, _)) = eval(Some(stand)) {
                                let leaf = match leaf {
                                    LocRef::Id(leaf) => Some(leaf),
                                    LocRef::NextStage => stage,
                                    LocRef::Itself => None,
                                }
                                .filter(|&leaf| leaf != id);
                                if let Some(to) =
                                    straight_door_landing(at, angle_dir, dir, collision)
                                {
                                    let mut edge =
                                        gated_edge(TransportKind::Door, id, at, to, needs);
                                    edge.dir = Some(dir);
                                    edge.open_loc_id = leaf;
                                    proven = true;
                                    if observable.admit_edge(graph, edge, audit) && member_path {
                                        audit.record_member_path(
                                            graph.edges.last().expect("admitted edge"),
                                        );
                                    }
                                }
                            }
                        }
                        let baseline = if stage_owned {
                            &graph.edges[stand_edge_start..]
                        } else {
                            &[]
                        };
                        if let Some(shadow) = shadow.as_deref_mut() {
                            shadow.run_candidate(
                                super::nav_shadow::CandidateEntry {
                                    loc_type: id,
                                    placement: p,
                                    role_name: "wall",
                                    direction: Some(dir),
                                    stand: Some(stand),
                                    stage_owned,
                                    legacy_handler: legacy_handler
                                        .as_deref()
                                        .expect("shadow handler label is initialized"),
                                    baseline,
                                },
                                collision,
                                observable,
                            );
                        }
                    }
                }
                Some(Role::Ladder) => {
                    let stand_edge_start = graph.edges.len();
                    if stage_owned {
                        if let Some((
                            Arrival::Climb { to, player_delta },
                            needs,
                            relative_landing_safe,
                        )) = eval(None)
                        {
                            if let Some(ticks) = extra_ticks("ladder_cellar").and_then(edge_ticks) {
                                if in_world_box(&to) {
                                    let relative =
                                        if needs == Needs::default() && relative_landing_safe {
                                            player_delta
                                        } else {
                                            None
                                        };
                                    let mut edge =
                                        gated_edge(TransportKind::Ladder, id, at, to, needs);
                                    edge.player_delta = relative;
                                    edge.ticks = ticks;
                                    proven = true;
                                    if observable.admit_edge(graph, edge, audit) && member_path {
                                        audit.record_member_path(
                                            graph.edges.last().expect("admitted edge"),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    let baseline = if stage_owned {
                        &graph.edges[stand_edge_start..]
                    } else {
                        &[]
                    };
                    if let Some(shadow) = shadow.as_deref_mut() {
                        shadow.run_candidate(
                            super::nav_shadow::CandidateEntry {
                                loc_type: id,
                                placement: p,
                                role_name: "ladder",
                                direction: None,
                                stand: None,
                                stage_owned,
                                legacy_handler: legacy_handler
                                    .as_deref()
                                    .expect("shadow handler label is initialized"),
                                baseline,
                            },
                            collision,
                            observable,
                        );
                    }
                }
                None => {}
            }
        }
        if !stage_owned {
            continue;
        }
        if !proven {
            bump(skipped, SKIP_STAGE_DOOR_UNPROVEN, 1);
        } else if graph.edges.len() == emitted {
            bump(skipped, SKIP_STAGE_DOOR_UNOBSERVABLE, 1);
        }
    }
    keys::key_use_edges(
        &src, positions, graph, collision, skipped, observable, audit,
    );
    motion_facts.entrances(forced::EntranceArgs {
        src: &src,
        positions,
        defs: loc_defs,
        graph,
        collision,
        skipped,
        observable,
        audit,
    });
    if let Some(shadow) = shadow {
        shadow.run_auxiliary_entries(content_root, collision, observable);
    }
}

/// Loc names with an `[oploc…]` block in `ladders+stairs/scripts/
/// {ladders,stairs}.rs2` (the files [`ladder_stair_edges`] reads).
fn vertical_rule_names(content_root: &Path) -> HashSet<String> {
    let dir = content_root
        .join("scripts")
        .join("ladders+stairs")
        .join("scripts");
    let mut out = HashSet::new();
    for file in ["ladders.rs2", "stairs.rs2"] {
        let Ok(text) = fs::read_to_string(dir.join(file)) else {
            continue;
        };
        for (kind, name, _, _) in header_blocks(&text) {
            if oploc_option(&kind).is_some() {
                out.insert(name);
            }
        }
    }
    out
}

/// How a placement is used: a straight wall crossed along its angle, or a
/// centre-shaped loc (a ladder) climbed from any side.
enum Role {
    Wall(DoorDir),
    Ladder,
}

fn placement_role(p: &Placement) -> Option<Role> {
    match p.shape {
        LocShape::WALL_STRAIGHT => door_dir(p.angle).map(Role::Wall),
        LocShape::CENTREPIECE_STRAIGHT | LocShape::CENTREPIECE_DIAGONAL => Some(Role::Ladder),
        _ => None,
    }
}

/// An edge carrying the evaluated requirements (option 1, one tick; the
/// caller fills `dir`/`open_loc_id`/`ticks`). Every worn condition on this
/// path is conjunctive, separate from the graph's any-blade worn gates.
pub(super) fn gated_edge(
    kind: TransportKind,
    id: i32,
    at: WorldTile,
    to: WorldTile,
    needs: Needs,
) -> TransportEdge {
    let worn = max_per_key(&needs.worn);
    let quest_gates = (!needs.quests.is_empty()).then(|| {
        nav_planner::quest_gates::QuestGates::new(needs.quests)
            .expect("content-derived complete gates")
    });
    TransportEdge {
        kind,
        player_delta: None,
        at,
        to,
        takeoff: None,
        loc_id: id,
        option: 1,
        ticks: 1,
        dir: None,
        open_loc_id: None,
        skill_req: max_per_key(&needs.skills),
        item_req: max_per_key(&needs.items),
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: max_per_key(&needs.varps),
        worn_req: vec![],
        worn_all_req: worn
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .map(|(obj, _)| obj)
            .collect(),
        forbidden_held: needs.forbidden_held,
        forbidden_worn: needs.forbidden_worn,
        members_req: needs.members,
        wildy_cap: None,
        quest_gates,
    }
}
