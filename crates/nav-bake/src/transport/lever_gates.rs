use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use api::obj_names::{LocDefView, LocDefs};
use api::snapshot::{LocLayer, WorldTile};
use client::dash3d::LocShape;
use nav_planner::movement::step_ok;
use nav_planner::transport::{
    Condition, EdgeExtra, OperateAction, Probe, Sequence, SlotContent, StateTables, StateTerm,
    StateValue, StateVar, StateVarId,
};

use crate::collision::collision_with_loc_delta;
use crate::reachability::operable_stand_candidates;

use super::rs2_syntax::{parse_body, CmpOp, Expr, Stmt};
use super::*;

/// One recognised lever block: the lever's loc id, the removed wall's loc id
/// and map tile, and the open leaf the script adds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LeverGate {
    lever: String,
    wall: String,
    at: WorldTile,
    leaf: String,
    leaf_delta: (i32, i32),
    leaf_angle: i32,
    life: i32,
    action_ticks: i32,
}

/// Result of the state-producing lever pass. Crossing indexes are resolved
/// after the final canonical edge sort, because sorting moves row numbers.
#[derive(Debug, Default)]
pub(super) struct LeverGateBake {
    vars: Vec<Arc<StateVar>>,
    actions: Vec<OperateAction>,
    paths: Vec<Box<[WorldTile]>>,
    sequences: Vec<Sequence>,
    pending: Vec<(u16, CrossingKey)>,
}

#[derive(Debug, Clone, Copy)]
struct CrossingKey {
    kind: TransportKind,
    at: WorldTile,
    to: WorldTile,
    loc_id: i32,
    option: i32,
    dir: Option<DoorDir>,
    open_loc_id: Option<i32>,
    takeoff: Option<WorldTile>,
}

impl CrossingKey {
    fn matches(self, edge: &TransportEdge) -> bool {
        edge.kind == self.kind
            && edge.at == self.at
            && edge.to == self.to
            && edge.loc_id == self.loc_id
            && edge.option == self.option
            && edge.dir == self.dir
            && edge.open_loc_id == self.open_loc_id
            && edge.takeoff == self.takeoff
            && !edge
                .extra
                .as_ref()
                .is_some_and(|extra| extra.sequence.is_some())
    }
}

impl LeverGateBake {
    pub(super) fn is_empty(&self) -> bool {
        self.vars.is_empty()
    }

    /// Resolve ACTS crossing indexes after the canonical edge sort.
    pub(super) fn finish(mut self, graph: &TransportGraph) -> Option<StateTables> {
        for (sequence, key) in &self.pending {
            let mut matches = graph
                .edges
                .iter()
                .enumerate()
                .filter(|(_, edge)| key.matches(edge))
                .map(|(index, _)| index);
            let index = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            self.sequences.get_mut(usize::from(*sequence))?.crossing = index as u32;
        }
        Some(StateTables {
            vars: self.vars.into_boxed_slice(),
            actions: self.actions.into_boxed_slice(),
            paths: self.paths.into_boxed_slice(),
            sequences: self.sequences.into_boxed_slice(),
        })
    }
}

fn plain_word(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Word(word)
            if !word.starts_with('~')
                && !word.starts_with('@')
                && !word.starts_with('$')
                && !word.starts_with('%')
                && !word.starts_with('^') =>
        {
            Some(word)
        }
        _ => None,
    }
}

fn num(expr: &Expr) -> Option<i32> {
    match expr {
        Expr::Num(value) => Some(*value),
        _ => None,
    }
}

/// Expressions on an inert call are data only: no procedure call, string
/// interpolation callback, or unparsed expression may run as part of the
/// block. `movecoord` is a pure coordinate helper.
fn inert_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Word(word) => !word.starts_with('~') && !word.starts_with('@'),
        Expr::Num(_) => true,
        Expr::Str(calls) => calls.is_empty(),
        Expr::Call(name, args) => {
            name == "movecoord" && args.len() == 4 && args.iter().all(inert_expr)
        }
        Expr::Cmp(_, left, right)
        | Expr::And(left, right)
        | Expr::Or(left, right)
        | Expr::Arithmetic(_, left, right) => inert_expr(left) && inert_expr(right),
        Expr::Other(_) => false,
    }
}

fn loc_del_ticks(stmt: &Stmt) -> Option<i32> {
    match stmt {
        Stmt::Call(name, args) if name == "loc_del" => match args.as_slice() {
            [ticks] => num(ticks),
            _ => None,
        },
        _ => None,
    }
}

/// `loc_add(loc_coord, <loc>, loc_angle, loc_shape, <ticks>)`.
fn swap_add(stmt: &Stmt, ticks: i32) -> bool {
    let Stmt::Call(name, args) = stmt else {
        return false;
    };
    let [at, _new, angle, shape, add_ticks] = args.as_slice() else {
        return false;
    };
    name == "loc_add"
        && plain_word(at) == Some("loc_coord")
        && plain_word(_new).is_some()
        && plain_word(angle) == Some("loc_angle")
        && plain_word(shape) == Some("loc_shape")
        && num(add_ticks) == Some(ticks)
}

/// The wall coordinate and loc named by `loc_find(<coord>, <loc>) = true`.
fn found_wall(cond: &Expr) -> Option<(WorldTile, &str)> {
    let Expr::Cmp(CmpOp::Eq, lhs, rhs) = cond else {
        return None;
    };
    if plain_word(rhs) != Some("true") {
        return None;
    }
    let Expr::Call(name, args) = lhs.as_ref() else {
        return None;
    };
    if name != "loc_find" {
        return None;
    }
    let [coord, wall] = args.as_slice() else {
        return None;
    };
    let (level, x, z) = coord_literal(plain_word(coord)?)?;
    Some((WorldTile { x, z, level }, plain_word(wall)?))
}

/// `movecoord(loc_coord, <dx>, 0, <dz>)`: the offset from the found wall.
fn wall_offset(coord: &Expr) -> Option<(i32, i32)> {
    let Expr::Call(name, args) = coord else {
        return None;
    };
    if name != "movecoord" {
        return None;
    }
    let [origin, dx, dy, dz] = args.as_slice() else {
        return None;
    };
    (plain_word(origin) == Some("loc_coord") && num(dy) == Some(0)).then_some((num(dx)?, num(dz)?))
}

const LEVER_INERT_CALLS: [&str; 5] = ["p_delay", "facesquare", "anim", "sound_synth", "mes"];

fn lever_gate(lever: &str, body: &str) -> Option<LeverGate> {
    let stmts = parse_body(body)?;
    let mut swapped = false;
    let mut found: Option<LeverGate> = None;
    let mut action_ticks = OP_BASE_TICKS;
    let mut iter = stmts.iter().peekable();
    while let Some(stmt) = iter.next() {
        match stmt {
            Stmt::Call(name, args) if LEVER_INERT_CALLS.contains(&name.as_str()) => {
                if !args.iter().all(inert_expr) {
                    return None;
                }
                if name == "p_delay" {
                    let [delay] = args.as_slice() else {
                        return None;
                    };
                    action_ticks = action_ticks.checked_add(delay_ticks(num(delay)?)?)?;
                }
            }
            Stmt::Call(..) if loc_del_ticks(stmt).is_some() && found.is_none() && !swapped => {
                let ticks = loc_del_ticks(stmt)?;
                let add = iter.next()?;
                if !swap_add(add, ticks) {
                    return None;
                }
                swapped = true;
            }
            Stmt::If(arms, None) if found.is_none() => {
                let [(cond, then)] = arms.as_slice() else {
                    return None;
                };
                let (at, wall) = found_wall(cond)?;
                let [del, add] = then.as_slice() else {
                    return None;
                };
                let life = loc_del_ticks(del)?;
                let Stmt::Call(add_name, args) = add else {
                    return None;
                };
                let [coord, leaf, angle, shape, add_ticks] = args.as_slice() else {
                    return None;
                };
                if add_name != "loc_add"
                    || plain_word(shape) != Some("loc_shape")
                    || num(add_ticks) != Some(life)
                {
                    return None;
                }
                let leaf_angle = num(angle)?;
                door_dir(leaf_angle)?;
                found = Some(LeverGate {
                    lever: lever.to_string(),
                    wall: wall.to_string(),
                    at,
                    leaf: plain_word(leaf)?.to_string(),
                    leaf_delta: wall_offset(coord)?,
                    leaf_angle,
                    life,
                    action_ticks,
                });
            }
            _ => return None,
        }
    }
    // The action ticks include every delay parsed before the wall effect.
    // A zero-length delay is one tick, matching `delay_ticks`.
    found
}

fn layer_for_shape(shape: i32) -> LocLayer {
    match shape {
        0..=3 => LocLayer::Wall,
        4..=8 => LocLayer::WallDecoration,
        9 => LocLayer::GroundDecoration,
        _ => LocLayer::Ground,
    }
}

fn zone(tile: WorldTile) -> (i32, i32) {
    (tile.x.div_euclid(8), tile.z.div_euclid(8))
}

fn within_two_zones(a: WorldTile, b: WorldTile) -> bool {
    let (ax, az) = zone(a);
    let (bx, bz) = zone(b);
    (ax - bx).abs() <= 2 && (az - bz).abs() <= 2
}

fn shortest_path(
    collision: &WorldCollision,
    from: WorldTile,
    to: WorldTile,
) -> Option<Vec<WorldTile>> {
    if from == to || from.level != to.level {
        return None;
    }
    let min_x = from.x.min(to.x) - 64;
    let max_x = from.x.max(to.x) + 64;
    let min_z = from.z.min(to.z) - 64;
    let max_z = from.z.max(to.z) + 64;
    let mut queue = VecDeque::from([from]);
    let mut parent = HashMap::<WorldTile, WorldTile>::new();
    parent.insert(from, from);
    while let Some(cur) = queue.pop_front() {
        let depth = {
            let mut depth = 0;
            let mut at = cur;
            while at != from {
                at = *parent.get(&at)?;
                depth += 1;
            }
            depth
        };
        if depth >= 64 {
            continue;
        }
        for (dx, dz) in STEPS {
            let next = WorldTile {
                x: cur.x + dx,
                z: cur.z + dz,
                level: cur.level,
            };
            if next.x < min_x
                || next.x > max_x
                || next.z < min_z
                || next.z > max_z
                || parent.contains_key(&next)
                || !step_ok(collision, cur, (dx, dz))
            {
                continue;
            }
            parent.insert(next, cur);
            if next == to {
                let mut path = vec![to];
                let mut at = cur;
                while at != from {
                    path.push(at);
                    at = *parent.get(&at)?;
                }
                path.push(from);
                path.reverse();
                return Some(path);
            }
            queue.push_back(next);
        }
    }
    None
}

const STEPS: [(i32, i32); 8] = [
    (0, 1),
    (0, -1),
    (1, 0),
    (-1, 0),
    (-1, -1),
    (1, -1),
    (-1, 1),
    (1, 1),
];

/// The baked stand of a lever's operate action, with the static walk from it
/// to the crossing takeoff. The stand is a tile from which the engine runs
/// the op where the player stands: `ReachStrategy.reached` holds there for
/// the lever's placed shape, angle, size and force-approach sides
/// ([`operable_stand_candidates`]). From any other tile the engine first
/// paths the player to a reaching tile
/// (`engine/src/engine/entity/Player.ts:1146-1155`, `:1255-1299`), a move
/// outside the walk the planner checks and prices. A straight wall
/// decoration (shapes 4 and 5, the Clock Tower lever) is reached only from
/// its own tile (`engine/src/engine/routefinder/ReachStrategy.ts:88-96`,
/// `:254-280`). Of the proven stands the one with the shortest walk wins,
/// then the one nearest the lever, then by tile.
fn choose_stand(
    collision: &WorldCollision,
    lever: &Placement,
    def: &LocDefView,
    crossing_takeoff: WorldTile,
) -> Option<(WorldTile, Vec<WorldTile>)> {
    let at = WorldTile {
        x: lever.x,
        z: lever.z,
        level: lever.level,
    };
    let shape = u8::try_from(lever.shape).ok()?;
    let angle = u8::try_from(lever.angle).ok().filter(|angle| *angle <= 3)?;
    operable_stand_candidates(collision, at, shape, angle, def)?
        .filter(|&(_, operable)| operable == Some(true))
        .filter_map(|(stand, _)| {
            shortest_path(collision, stand, crossing_takeoff).map(|path| (stand, path))
        })
        .min_by_key(|(stand, path)| {
            (
                path.len(),
                (stand.x - at.x).abs() + (stand.z - at.z).abs(),
                stand.x,
                stand.z,
            )
        })
}

fn crossing_start(at: WorldTile, dir: DoorDir) -> WorldTile {
    let (dx, dz) = dir_delta(dir);
    WorldTile {
        x: at.x - dx,
        z: at.z - dz,
        level: at.level,
    }
}

fn gate_step_ok(collision: &WorldCollision, at: WorldTile, dir: DoorDir) -> bool {
    let (dx, dz) = dir_delta(dir);
    step_ok(collision, at, (dx, dz))
}

/// Both directional steps of a wall crossing: from the inside stand out, and
/// from the outside stand in. The state variable uses the wall/leaf probes.
fn crossing_free(collision: &WorldCollision, at: WorldTile, angle_dir: DoorDir) -> bool {
    let inward = opposite(angle_dir);
    let outward = angle_dir;
    gate_step_ok(collision, at, outward)
        && gate_step_ok(collision, crossing_start(at, inward), inward)
}

fn crossing_blocked(collision: &WorldCollision, at: WorldTile, angle_dir: DoorDir) -> bool {
    let inward = opposite(angle_dir);
    !gate_step_ok(collision, at, angle_dir)
        && !gate_step_ok(collision, crossing_start(at, inward), inward)
}

fn gate_collision_delta(
    collision: &WorldCollision,
    loc_defs: &LocDefs,
    remove: Option<(i32, WorldTile, i32, i32)>,
    add: Option<(i32, WorldTile, i32, i32)>,
) -> Option<WorldCollision> {
    let removals = remove.into_iter().collect::<Vec<_>>();
    let additions = add.into_iter().collect::<Vec<_>>();
    collision_with_loc_delta(collision, loc_defs, &removals, &additions)
}

fn condition(spec: &Arc<StateVar>, var: StateVarId, want: u8) -> Condition {
    Condition::State(StateTerm {
        var,
        want,
        spec: Arc::clone(spec),
    })
}

/// Whether every run of the gate's own Open from its inside stand removes the
/// gate and adds the same open leaf (§5.9 item 2). Each link of that path is
/// proved to run, not only found somewhere in the script:
///
/// 1. The gate's one `[oploc1]` body reaches a `switch_coord(loc_coord)`.
/// 2. Exactly one arm of it names the gate's coordinate, and that arm
///    reaches an argument-free jump to a label (`jail_doors.rs2:15-19`).
/// 3. The label's one body reaches an `if` whose first arm holds whenever a
///    reached `~check_axis(coord, loc_coord, loc_angle)` definition is true
///    ([`implied_by_inside`]).
/// 4. That arm reaches `loc_del(<life>)` and then the `loc_add` of the open
///    leaf at its offset, angle and life
///    (`quest_cog_gates_and_levers.rs2:10-17`).
///
/// A statement is reached when every statement before it falls through
/// ([`falls_through`]). Without the whole proof the outward row keeps its
/// `state_is` term.
fn inside_open_proof(
    blocks: &HashMap<(String, String), Vec<String>>,
    gate_name: &str,
    gate_at: WorldTile,
    gate: &LeverGate,
) -> bool {
    inside_open_label(blocks, gate_name, gate_at)
        .and_then(|label| single_body(blocks, "label", &label))
        .and_then(parse_body)
        .is_some_and(|stmts| label_opens_from_inside(&stmts, gate))
}

/// The one body of a `[op,name]` block; a missing or repeated block is no
/// proof.
fn single_body<'a>(
    blocks: &'a HashMap<(String, String), Vec<String>>,
    op: &str,
    name: &str,
) -> Option<&'a str> {
    match blocks.get(&(op.to_string(), name.to_string()))?.as_slice() {
        [body] => Some(body),
        _ => None,
    }
}

/// The label of the gate's own `switch_coord` arm for its coordinate (proof
/// links 1 and 2).
fn inside_open_label(
    blocks: &HashMap<(String, String), Vec<String>>,
    gate_name: &str,
    gate_at: WorldTile,
) -> Option<String> {
    let stmts = parse_body(single_body(blocks, "oploc1", gate_name)?)?;
    let (Stmt::Switch(on, arms), _) = next_reached(&stmts)? else {
        return None;
    };
    if plain_word(on) != Some("loc_coord") {
        return None;
    }
    let mut gate_arms = arms.iter().filter(|(keys, _)| {
        keys.iter().any(|key| {
            plain_word(key)
                .and_then(coord_literal)
                .is_some_and(|(level, x, z)| WorldTile { x, z, level } == gate_at)
        })
    });
    let (_, arm) = gate_arms.next()?;
    if gate_arms.next().is_some() {
        return None;
    }
    match next_reached(arm)? {
        (Stmt::Jump(label, args), _) if args.is_empty() => Some(label.clone()),
        _ => None,
    }
}

/// Proof links 3 and 4 over the label body.
fn label_opens_from_inside(stmts: &[Stmt], gate: &LeverGate) -> bool {
    let Some(at) = stmts.iter().position(|stmt| !falls_through(stmt)) else {
        return false;
    };
    let mut inside: Vec<&str> = Vec::new();
    for stmt in &stmts[..at] {
        if let Stmt::Def(name, value) = stmt {
            inside.retain(|var| var != name);
            if value.as_ref().is_some_and(is_inside_test) {
                inside.push(name);
            }
        }
    }
    let Stmt::If(arms, _) = &stmts[at] else {
        return false;
    };
    let Some((cond, then)) = arms.first() else {
        return false;
    };
    inert_expr(cond) && implied_by_inside(cond, &inside) && arm_removes_same_wall(then, gate)
}

/// `~check_axis(coord, loc_coord, loc_angle)`: true when the player stands
/// on the gate's own tile axis, the inside (`door_procs.rs2:77-88`).
fn is_inside_test(value: &Expr) -> bool {
    matches!(value, Expr::Call(call, args)
        if call.trim_start_matches('~') == "check_axis"
            && matches!(args.as_slice(), [player, loc, angle]
                if plain_word(player) == Some("coord")
                    && plain_word(loc) == Some("loc_coord")
                    && plain_word(angle) == Some("loc_angle")))
}

/// Whether the inside position alone makes `cond` true: an inside test
/// (`$v` or `$v = true` for a `check_axis` variable), a disjunction with such
/// a side, or a conjunction whose every conjunct is one. A conjunct of any
/// other kind (a varp, a stat, an item) can be false inside, so one inside
/// conjunct is never enough.
fn implied_by_inside(cond: &Expr, inside: &[&str]) -> bool {
    let is_inside =
        |expr: &Expr| matches!(expr, Expr::Word(word) if inside.contains(&word.as_str()));
    let is_true = |expr: &Expr| matches!(expr, Expr::Word(word) if word == "true");
    match cond {
        Expr::Word(_) => is_inside(cond),
        Expr::Cmp(CmpOp::Eq, left, right) => {
            (is_inside(left) && is_true(right)) || (is_true(left) && is_inside(right))
        }
        Expr::Or(left, right) => {
            implied_by_inside(left, inside) || implied_by_inside(right, inside)
        }
        Expr::And(left, right) => {
            implied_by_inside(left, inside) && implied_by_inside(right, inside)
        }
        _ => false,
    }
}

/// Whether the inside arm reaches the gate's removal and then the open leaf.
fn arm_removes_same_wall(stmts: &[Stmt], gate: &LeverGate) -> bool {
    let Some((del, rest)) = next_reached(stmts) else {
        return false;
    };
    if loc_del_ticks(del) != Some(gate.life) {
        return false;
    }
    let Some((Stmt::Call(add, args), _)) = next_reached(rest) else {
        return false;
    };
    let [coord, leaf, angle, shape, duration] = args.as_slice() else {
        return false;
    };
    add == "loc_add"
        && plain_word(leaf) == Some(gate.leaf.as_str())
        && plain_word(shape) == Some("loc_shape")
        && num(duration) == Some(gate.life)
        && num(angle) == Some(gate.leaf_angle)
        && wall_offset(coord) == Some(gate.leaf_delta)
}

/// A statement that cannot end, divert or redirect the path it is on: a call
/// of an inert op with data-only arguments, or a definition whose value is
/// data or the inside test. A `return`, a jump, a branch, a loop, a switch,
/// an assignment, any other call (it may change the active loc) or an
/// unparsed statement does not fall through.
fn falls_through(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Call(name, args) => {
            LEVER_INERT_CALLS.contains(&name.as_str()) && args.iter().all(inert_expr)
        }
        Stmt::Def(_, value) => value
            .as_ref()
            .is_none_or(|value| inert_expr(value) || is_inside_test(value)),
        _ => false,
    }
}

/// The first statement of `stmts` that does not fall through, with the
/// statements after it: where every run of `stmts` goes next.
fn next_reached(stmts: &[Stmt]) -> Option<(&Stmt, &[Stmt])> {
    let at = stmts.iter().position(|stmt| !falls_through(stmt))?;
    Some((&stmts[at], &stmts[at + 1..]))
}

fn edge(
    at: WorldTile,
    to: WorldTile,
    wall_id: i32,
    leaf_id: i32,
    dir: DoorDir,
    extra: Option<Box<EdgeExtra>>,
) -> TransportEdge {
    TransportEdge {
        extra,
        takeoff: None,
        worn_all_req: Vec::new(),
        forbidden_held: Vec::new(),
        forbidden_worn: Vec::new(),
        kind: TransportKind::Door,
        player_delta: None,
        at,
        to,
        loc_id: wall_id,
        option: 1,
        ticks: 1,
        dir: Some(dir),
        open_loc_id: Some(leaf_id),
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
    }
}

pub(super) fn lever_gate_edges(
    content_root: &Path,
    ids: &HashMap<String, i32>,
    positions: &HashMap<i32, Vec<Placement>>,
    loc_defs: &LocDefs,
    graph: &mut TransportGraph,
    collision: &WorldCollision,
    skipped: &mut HashMap<&'static str, usize>,
) -> LeverGateBake {
    let mut blocks: HashMap<(String, String), Vec<String>> = HashMap::new();
    visit_rs2(&content_root.join("scripts"), &mut |text| {
        for (op, name, body) in script_blocks(text) {
            if op == "oploc1" || op == "label" {
                blocks.entry((op, name)).or_default().push(body);
            }
        }
    });
    let mut lever_blocks: HashMap<String, Vec<String>> = HashMap::new();
    for ((op, name), bodies) in &blocks {
        if op == "oploc1" && ids.contains_key(name) {
            lever_blocks.insert(name.clone(), bodies.clone());
        }
    }
    let mut names: Vec<&String> = lever_blocks.keys().collect();
    names.sort();
    let mut baked = LeverGateBake::default();
    let mut done: HashSet<(i32, WorldTile)> = HashSet::new();
    for name in names {
        let bodies = &lever_blocks[name];
        let [body] = bodies.as_slice() else {
            continue;
        };
        let Some(gate) = lever_gate(name, body) else {
            continue;
        };
        let (Some(&lever_id), Some(&wall_id), Some(&leaf_id)) = (
            ids.get(&gate.lever),
            ids.get(&gate.wall),
            ids.get(&gate.leaf),
        ) else {
            continue;
        };
        let wall_placement = positions.get(&wall_id).and_then(|placements| {
            placements.iter().find(|placement| {
                placement.x == gate.at.x
                    && placement.z == gate.at.z
                    && placement.level == gate.at.level
            })
        });
        let Some(wall_placement) = wall_placement else {
            continue;
        };
        if wall_placement.shape != LocShape::WALL_STRAIGHT {
            bump(skipped, SKIP_LEVER_GATE_PLACEMENT, 1);
            continue;
        }
        let Some(angle_dir) = door_dir(wall_placement.angle) else {
            bump(skipped, SKIP_LEVER_GATE_PLACEMENT, 1);
            continue;
        };
        if !done.insert((wall_id, gate.at)) {
            continue;
        }
        let inward_dir = opposite(angle_dir);
        let outward_dir = angle_dir;
        let (Some(inward_to), Some(outward_to)) = (
            straight_door_landing(gate.at, angle_dir, inward_dir, collision),
            straight_door_landing(gate.at, angle_dir, outward_dir, collision),
        ) else {
            bump(skipped, SKIP_LEVER_GATE_LANDING, 1);
            continue;
        };
        let outside_takeoff = crossing_start(gate.at, inward_dir);
        let Some(open_collision) = gate_collision_delta(
            collision,
            loc_defs,
            Some((wall_id, gate.at, wall_placement.shape, wall_placement.angle)),
            Some((
                leaf_id,
                WorldTile {
                    x: gate.at.x + gate.leaf_delta.0,
                    z: gate.at.z + gate.leaf_delta.1,
                    level: gate.at.level,
                },
                wall_placement.shape,
                gate.leaf_angle,
            )),
        ) else {
            bump(skipped, SKIP_LEVER_GATE_PLACEMENT, 1);
            continue;
        };
        if !crossing_blocked(collision, gate.at, angle_dir)
            || !crossing_free(&open_collision, gate.at, angle_dir)
        {
            bump(skipped, SKIP_LEVER_GATE_NO_OPEN, 1);
            continue;
        }
        let Some(lever_def) = loc_defs.loc(lever_id) else {
            bump(skipped, SKIP_LEVER_GATE_PLACEMENT, 1);
            continue;
        };
        let lever_placements = positions
            .get(&lever_id)
            .into_iter()
            .flatten()
            .filter(|placement| placement.level == gate.at.level)
            .collect::<Vec<_>>();
        if lever_placements.is_empty() {
            bump(skipped, SKIP_LEVER_GATE_PLACEMENT, 1);
            continue;
        }
        let Some((lever, stand, path)) = lever_placements
            .into_iter()
            .filter_map(|placement| {
                let (stand, path) = choose_stand(collision, placement, lever_def, outside_takeoff)?;
                Some((placement, stand, path))
            })
            .min_by_key(|(lever, stand, path)| {
                (
                    path.len(),
                    lever.x,
                    lever.z,
                    lever.level,
                    stand.x,
                    stand.z,
                    stand.level,
                )
            })
        else {
            bump(skipped, SKIP_LEVER_GATE_STAND, 1);
            continue;
        };
        let lever_at = WorldTile {
            x: lever.x,
            z: lever.z,
            level: lever.level,
        };
        let probe_tiles = [
            gate.at,
            WorldTile {
                x: gate.at.x + gate.leaf_delta.0,
                z: gate.at.z + gate.leaf_delta.1,
                level: gate.at.level,
            },
        ];
        if !probe_tiles
            .iter()
            .all(|&tile| within_two_zones(tile, stand) && within_two_zones(tile, outside_takeoff))
            || !within_two_zones(lever_at, stand)
            || !within_two_zones(lever_at, outside_takeoff)
        {
            bump(skipped, SKIP_LEVER_GATE_ZONE, 1);
            continue;
        }
        let var_id = StateVarId(baked.vars.len() as u16);
        let closed = StateValue {
            probes: Box::new([Probe {
                tile: gate.at,
                layer: LocLayer::Wall,
                content: SlotContent::Loc(wall_id),
            }]),
        };
        let open = StateValue {
            probes: Box::new([
                Probe {
                    tile: gate.at,
                    layer: LocLayer::Wall,
                    content: SlotContent::Empty,
                },
                Probe {
                    tile: WorldTile {
                        x: gate.at.x + gate.leaf_delta.0,
                        z: gate.at.z + gate.leaf_delta.1,
                        level: gate.at.level,
                    },
                    layer: LocLayer::Wall,
                    content: SlotContent::Loc(leaf_id),
                },
            ]),
        };
        let spec = Arc::new(StateVar {
            values: Box::new([closed, open]),
        });
        baked.vars.push(Arc::clone(&spec));
        let action_index = baked.actions.len() as u16;
        baked.actions.push(OperateAction {
            loc_id: lever_id,
            option: 1,
            at: lever_at,
            layer: layer_for_shape(lever.shape),
            stand,
            ticks: gate.action_ticks,
            var: var_id,
            spec: Arc::clone(&spec),
            from: 0,
            to: 1,
            life: gate.life,
        });
        let mut inward = edge(
            gate.at,
            inward_to,
            wall_id,
            leaf_id,
            inward_dir,
            Some(Box::new(EdgeExtra {
                conditions: vec![condition(&spec, var_id, 1)],
                walk_through: true,
                sequence: None,
            })),
        );
        inward.takeoff = None;
        let mut outward = edge(gate.at, outward_to, wall_id, leaf_id, outward_dir, None);
        if inside_open_proof(&blocks, &gate.wall, gate.at, &gate) {
            outward.extra = None;
        } else {
            outward.extra = Some(Box::new(EdgeExtra {
                conditions: vec![condition(&spec, var_id, 1)],
                walk_through: true,
                sequence: None,
            }));
        }
        let fits_life = gate
            .action_ticks
            .checked_add(path.len().saturating_sub(1) as i32)
            .and_then(|ticks| ticks.checked_add(1))
            .is_some_and(|ticks| ticks < gate.life);
        graph.edges.push(inward);
        graph.edges.push(outward);
        if !fits_life {
            bump(skipped, SKIP_LEVER_GATE_LIFE, 1);
            continue;
        }
        let inward_key = CrossingKey {
            kind: TransportKind::Door,
            at: gate.at,
            to: inward_to,
            loc_id: wall_id,
            option: 1,
            dir: Some(inward_dir),
            open_loc_id: Some(leaf_id),
            takeoff: None,
        };
        let path_index = baked.paths.len() as u16;
        baked.paths.push(path.into_boxed_slice());
        let sequence_index = baked.sequences.len() as u16;
        baked.sequences.push(Sequence {
            action: action_index,
            path: path_index,
            crossing: u32::MAX,
        });
        baked.pending.push((sequence_index, inward_key));
        let mut sequence = edge(
            gate.at,
            inward_to,
            wall_id,
            leaf_id,
            inward_dir,
            Some(Box::new(EdgeExtra {
                conditions: Vec::new(),
                walk_through: false,
                sequence: Some(sequence_index),
            })),
        );
        sequence.takeoff = Some(stand);
        sequence.ticks = gate.action_ticks + 1;
        graph.edges.push(sequence);
    }
    baked
}

#[cfg(test)]
#[path = "lever_gates_tests.rs"]
mod tests;
