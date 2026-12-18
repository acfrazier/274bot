//! Helper evaluators for concrete quest simulation (`skip_if`, trigger lookup, real `WorldState`).

use super::map_check::op_matches;
use super::model::AuditQuestDoc;
use super::AuditWorld;
use api_read::snapshot::WorldTile;
use nav_planner::router::{find_first_with, FindOptions};
use nav_planner::world_state::WorldState;
use rs2vm::sim::SimState;
use rs2vm::{Coord, LocTypeId, ScriptId, VarpId};

pub const SKILL_NAMES: [&str; 21] = [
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
    "farming",
    "runecraft",
];

pub fn skill_id_by_name(raw: &str) -> Option<usize> {
    let key = raw.trim().to_ascii_lowercase();
    match key.as_str() {
        "runecrafting" => Some(20),
        "defense" => Some(1),
        _ => SKILL_NAMES.iter().position(|&n| n == key),
    }
}

pub fn skill_name(id: u8) -> &'static str {
    SKILL_NAMES.get(usize::from(id)).copied().unwrap_or("?")
}

pub fn init_sim_state(world: &AuditWorld, doc: &AuditQuestDoc) -> SimState {
    let spawn = Coord::new(3222, 0, 3218);
    let mut state = SimState::from_program(&world.program, spawn, true);
    if quest_has_combat(doc) {
        for sid in [0, 1, 2, 3, 4, 6] {
            state.set_stat(sid, 40);
        }
        state.set_stat(5, 43);
    }
    for req in &doc.skills {
        if let Some(sid) = skill_id_by_name(&req.skill) {
            let cur = state.stats_base[sid];
            state.set_stat(sid, cur.max(req.level));
        }
    }
    if doc.min_qp > 0 {
        for name in ["qp", "questpoints", "quest_points"] {
            if let Some((vid, _)) = world.find_varp(name) {
                state.set_varp(vid, doc.min_qp);
            }
        }
    }
    for prereq in &doc.prereqs {
        if let Some((varp, complete, bit)) =
            world.quest_completions.get(&prereq.to_ascii_lowercase())
        {
            if let Some((vid, _)) = world.find_varp(varp) {
                let val = bit.map_or(*complete, |b| 1i32 << b);
                state.set_varp(vid, val);
            }
        }
        if prereq.eq_ignore_ascii_case("troll") {
            if let Some((vid, _)) = world.find_varp("troll_varbit") {
                state.set_varp(vid, 63);
            }
        }
    }
    if doc.extra_coins > 0 {
        if let Some(coins_id) = world.resolve_obj_id("coins") {
            state
                .inv_mut(state.inv_id)
                .add(coins_id, doc.extra_coins as i32, true);
        }
    }
    state
}

pub fn eval_skip_if(
    world: &AuditWorld,
    state: &SimState,
    quest_varp: Option<VarpId>,
    recent_msgs: &[String],
    val: &serde_json::Value,
) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if let Some(any) = obj.get("any").and_then(|v| v.as_array()) {
        if !any.is_empty()
            && !any
                .iter()
                .any(|sub| eval_skip_if(world, state, quest_varp, recent_msgs, sub))
        {
            return false;
        }
    }
    let has_cond = obj.keys().any(|k| k != "has_qty" && k != "any");
    if !has_cond {
        return obj
            .get("any")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty());
    }
    check_skip_fields(world, state, quest_varp, recent_msgs, obj)
}

fn item_total(inv: Option<&rs2vm::sim::SimInv>, id: i32) -> i32 {
    inv.map_or(0, |i| i.total(id))
}

fn check_skip_fields(
    world: &AuditWorld,
    state: &SimState,
    quest_varp: Option<VarpId>,
    recent_msgs: &[String],
    obj: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    let inv = state.inv(state.inv_id);
    let worn = state.inv(state.worn_id);
    if let Some(item) = obj.get("has_item").and_then(|v| v.as_str()) {
        let want = obj.get("has_qty").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
        let have = world
            .resolve_obj_id(item)
            .map_or(0, |id| item_total(inv, id) + item_total(worn, id));
        if have < want {
            return false;
        }
    }
    if let Some(item) = obj.get("lacks_item").and_then(|v| v.as_str()) {
        let have = world
            .resolve_obj_id(item)
            .map_or(0, |id| item_total(inv, id));
        if have > 0 {
            return false;
        }
    }
    if let Some(item) = obj.get("worn_item").and_then(|v| v.as_str()) {
        let have = world
            .resolve_obj_id(item)
            .map_or(0, |id| item_total(worn, id));
        if have == 0 {
            return false;
        }
    }
    check_skip_area(state, obj) && check_skip_chat_and_varp(state, quest_varp, recent_msgs, obj)
}

fn check_skip_area(state: &SimState, obj: &serde_json::Map<String, serde_json::Value>) -> bool {
    if let Some(arr) = obj.get("in_area").and_then(|v| v.as_array()) {
        if !in_area(state.player_pos, arr) {
            return false;
        }
    }
    if let Some(arr) = obj.get("not_in_area").and_then(|v| v.as_array()) {
        if in_area(state.player_pos, arr) {
            return false;
        }
    }
    if let Some(lvl) = obj.get("on_level").and_then(|v| v.as_i64()) {
        if state.player_pos.level() != lvl as i32 {
            return false;
        }
    }
    true
}

fn check_skip_chat_and_varp(
    state: &SimState,
    quest_varp: Option<VarpId>,
    recent_msgs: &[String],
    obj: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    if let Some(needle) = obj.get("chat_contains").and_then(|v| v.as_str()) {
        let lo = needle.to_ascii_lowercase();
        if !recent_msgs
            .iter()
            .any(|m| m.to_ascii_lowercase().contains(&lo))
        {
            return false;
        }
    }
    let v = quest_varp.map_or(0, |id| state.varp(id));
    if let Some(bit) = obj.get("varp_bit_set").and_then(|v| v.as_u64()) {
        if (v & (1i32 << (bit as u32))) == 0 {
            return false;
        }
    }
    if let Some(bit) = obj.get("varp_bit_clear").and_then(|v| v.as_u64()) {
        if (v & (1i32 << (bit as u32))) != 0 {
            return false;
        }
    }
    true
}

fn in_area(pos: Coord, arr: &[serde_json::Value]) -> bool {
    if arr.len() != 5 {
        return false;
    }
    let mut vals = [0i32; 5];
    for (dst, v) in vals.iter_mut().zip(arr.iter()) {
        let Some(n) = v.as_i64() else {
            return false;
        };
        *dst = n as i32;
    }
    pos.x() >= vals[0]
        && pos.z() >= vals[1]
        && pos.x() <= vals[2]
        && pos.z() <= vals[3]
        && pos.level() == vals[4]
}

fn compute_combat_level(stats: &[i32; 21]) -> i32 {
    let atk = f64::from(stats[0].max(1));
    let def = f64::from(stats[1].max(1));
    let str_ = f64::from(stats[2].max(1));
    let hp = f64::from(stats[3].max(10));
    let rng = f64::from(stats[4].max(1));
    let pray = f64::from(stats[5].max(1));
    let mag = f64::from(stats[6].max(1));
    let base = 0.25 * (def + hp + (pray / 2.0).floor());
    let melee = 0.325 * (atk + str_);
    let range = 0.325 * ((rng * 1.5).floor());
    let magic = 0.325 * ((mag * 1.5).floor());
    (base + melee.max(range).max(magic)).floor() as i32
}

pub fn build_nav_world_state(
    state: &SimState,
    coins_id: Option<i32>,
    quest_id: &str,
) -> WorldState {
    let mut ws = WorldState::empty().with_map_members(state.members);
    ws.admit_unknown_quest_gates = true;
    ws.bypass_quest = Some(std::sync::Arc::from(quest_id));
    ws.combat_level = Some(compute_combat_level(&state.stats_base));
    for (idx, &lvl) in state.stats_base.iter().enumerate() {
        ws.stats.insert(idx as i32, lvl.max(1));
    }
    for (&vid, &val) in &state.varps {
        ws.varps.insert(i32::from(vid.0), val);
    }
    if let Some(inv) = state.inv(state.inv_id) {
        for (obj, qty) in inv.slots.iter().flatten() {
            *ws.inv.entry(*obj).or_insert(0) += (*qty).max(0);
        }
    }
    if let Some(cid) = coins_id {
        let entry = ws.inv.entry(cid).or_insert(0);
        *entry = (*entry).max(1000);
    }
    if let Some(worn) = state.inv(state.worn_id) {
        for (obj, _) in worn.slots.iter().flatten() {
            ws.worn.insert(*obj);
        }
    }
    ws.inventory_ready = true;
    ws.equipment_ready = true;
    ws
}

pub fn plan_nav_leg(
    world: &AuditWorld,
    state: &SimState,
    quest_id: &str,
    tile: [i32; 3],
    radius: i32,
    allow_wilderness: bool,
) -> Result<Coord, String> {
    let Some(nav) = world.nav.as_ref() else {
        return Ok(Coord::new(tile[0], tile[2], tile[1]));
    };
    let from = WorldTile {
        x: state.player_pos.x(),
        z: state.player_pos.z(),
        level: state.player_pos.level(),
    };
    let to = WorldTile {
        x: tile[0],
        z: tile[1],
        level: tile[2],
    };
    if from.level == to.level
        && (from.x - to.x).abs().max((from.z - to.z).abs()) <= radius.max(2) + 2
    {
        return Ok(Coord::new(to.x, to.level, to.z));
    }
    let goals = walkable_ring(nav, to, radius.clamp(2, 6));
    if goals.is_empty() {
        return Err(format!(
            "no walkable tile within radius {} of [{},{},{}]",
            radius.clamp(2, 6),
            to.x,
            to.z,
            to.level
        ));
    }
    let ws = build_nav_world_state(state, world.resolve_obj_id("coins"), quest_id);
    let opts = FindOptions {
        allow_wilderness,
        ..FindOptions::default()
    };
    let res = find_first_with(&nav.collision, &nav.graph, from, &goals, opts, &ws);
    match res.into_route() {
        Ok(route) => Ok(Coord::new(route.dest.x, route.dest.level, route.dest.z)),
        Err(err) => Err(format!(
            "NoPath from [{},{},{}] -> [{},{},{}] (r={}, wildy={}): {err:?}",
            from.x, from.z, from.level, to.x, to.z, to.level, radius, allow_wilderness
        )),
    }
}

fn walkable_ring(
    nav: &nav_planner::world::NavWorld,
    center: WorldTile,
    radius: i32,
) -> Vec<WorldTile> {
    let mut out = Vec::new();
    for d in 0..=radius {
        for dx in -d..=d {
            for dz in -d..=d {
                if dx.abs().max(dz.abs()) != d {
                    continue;
                }
                let t = WorldTile {
                    x: center.x + dx,
                    z: center.z + dz,
                    level: center.level,
                };
                if nav.collision.walkable(t) {
                    out.push(t);
                }
            }
        }
    }
    out
}

pub fn lookup_npc_trigger(
    world: &AuditWorld,
    npc_id: i32,
    action: Option<&str>,
) -> Option<ScriptId> {
    let slot = npc_op_slot(world, npc_id, action).unwrap_or(1);
    let cat = world
        .program
        .packs
        .npcs
        .get(&npc_id)
        .and_then(|c| c.category);
    for prefix in ["OPNPC", "APNPC"] {
        let name = format!("{prefix}{slot}");
        if let Some(trig) = world.program.trigger(&name) {
            if let Some(sid) = world.program.lookup(trig, Some(npc_id), cat) {
                return Some(sid);
            }
        }
    }
    None
}

pub fn lookup_loc_trigger(world: &AuditWorld, loc_id: i32, action: &str) -> Option<ScriptId> {
    let slot = loc_op_slot(world, loc_id, action).unwrap_or(1);
    let cat = world
        .program
        .packs
        .locs
        .get(&LocTypeId(loc_id))
        .and_then(|c| c.category);
    for prefix in ["OPLOC", "APLOC"] {
        let name = format!("{prefix}{slot}");
        if let Some(trig) = world.program.trigger(&name) {
            if let Some(sid) = world.program.lookup(trig, Some(loc_id), cat) {
                return Some(sid);
            }
        }
    }
    None
}

pub fn lookup_use_trigger(
    world: &AuditWorld,
    target_kind: &str,
    target_id: i32,
) -> Option<ScriptId> {
    let (names, cat) = match target_kind {
        "loc" => (
            &["OPLOCU", "APLOCU"][..],
            world
                .program
                .packs
                .locs
                .get(&LocTypeId(target_id))
                .and_then(|c| c.category),
        ),
        "npc" => (
            &["OPNPCU", "APNPCU"][..],
            world
                .program
                .packs
                .npcs
                .get(&target_id)
                .and_then(|c| c.category),
        ),
        "item" => (
            &["OPHELDU"][..],
            world
                .program
                .packs
                .obj_meta
                .get(&target_id)
                .and_then(|c| c.category),
        ),
        _ => return None,
    };
    for name in names {
        if let Some(trig) = world.program.trigger(name) {
            if let Some(sid) = world.program.lookup(trig, Some(target_id), cat) {
                return Some(sid);
            }
        }
    }
    None
}

fn find_op_slot(ops: &[Option<String>], want: &str) -> Option<usize> {
    for (idx, op) in ops.iter().enumerate() {
        if let Some(s) = op.as_deref() {
            if op_matches(s, want) {
                return Some(idx + 1);
            }
        }
    }
    None
}

pub fn lookup_item_trigger(world: &AuditWorld, obj_id: i32, action: &str) -> Option<ScriptId> {
    let slot = usize::try_from(obj_id)
        .ok()
        .and_then(|i| world.objs.get(i))
        .and_then(|o| find_op_slot(&o.iop, action))
        .unwrap_or(1);
    let cat = world
        .program
        .packs
        .obj_meta
        .get(&obj_id)
        .and_then(|c| c.category);
    let trig = world.program.trigger(&format!("OPHELD{slot}"))?;
    world.program.lookup(trig, Some(obj_id), cat)
}

fn npc_op_slot(world: &AuditWorld, npc_id: i32, action: Option<&str>) -> Option<usize> {
    let want = action?;
    let npc = usize::try_from(npc_id)
        .ok()
        .and_then(|i| world.npcs.get(i))?;
    find_op_slot(&npc.op, want)
}

fn loc_op_slot(world: &AuditWorld, loc_id: i32, action: &str) -> Option<usize> {
    let loc = usize::try_from(loc_id)
        .ok()
        .and_then(|i| world.locs.get(i))?;
    find_op_slot(&loc.op, action)
}

fn quest_has_combat(doc: &AuditQuestDoc) -> bool {
    if doc.gear.is_some() {
        return true;
    }
    doc.sequences
        .iter()
        .any(|seq| steps_have_combat(&seq.steps))
}

fn steps_have_combat(steps: &[super::model::AuditStep]) -> bool {
    steps.iter().any(|step| match step {
        super::model::AuditStep::Combat { .. } => true,
        super::model::AuditStep::Repeat { steps, .. } => steps_have_combat(steps),
        _ => false,
    })
}
