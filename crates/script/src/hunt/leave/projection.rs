use crate::escape_runes::EscapeRunesFact;
use crate::hunt::fight::{Area, SiteBox, Tile};
use crate::hunt::scene::{self, Scene};
use api::game_data::SelectedGameData;
use serde_json::Value;
use std::ops::ControlFlow;

const KBD_LOCS: [i32; 4] = [1765, 1766, 1816, 1817];

#[derive(Clone, Debug)]
pub struct LeaveLoc {
    pub id: i32,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub distance: i32,
}

#[derive(Clone, Debug)]
pub struct LeaveInv {
    pub id: i32,
    pub count: i32,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct LeaveObservation {
    pub here: Option<Tile>,
    pub ingame: bool,
    pub hold: bool,
    pub ours: bool,
    pub locs: Vec<LeaveLoc>,
    pub inv: Vec<LeaveInv>,
    /// `Stat::base` for Magic. `None` is a shortfall, including a
    /// missing stats table or a missing magic row.
    pub magic_base: Option<i32>,
    pub tick: u64,
}

impl LeaveObservation {
    /// Fields read from the isolate scene over the `empty` defaults. A
    /// logout clears `here` (a tile posted with the logout still counts);
    /// every other page keeps its last posted value. The rows are
    /// converted once, straight from the borrowed lens.
    fn from_scene(scene: &dyn Scene) -> Self {
        let empty = Self::empty();
        let latest = scene.latest();
        let mut locs = Vec::new();
        latest.for_each_loc(&mut |loc| {
            locs.push(LeaveLoc {
                id: loc.id,
                x: loc.x,
                z: loc.z,
                level: loc.level,
                distance: loc.distance,
            });
            ControlFlow::Continue(())
        });
        let mut inv = Vec::new();
        latest.for_each_inv(&mut |row| {
            inv.push(LeaveInv {
                id: row.id,
                count: row.count,
                name: row.name_or_empty().to_string(),
            });
            ControlFlow::Continue(())
        });
        Self {
            here: scene.since_logout().here(),
            ingame: latest.ingame().unwrap_or(empty.ingame),
            hold: latest.hold().unwrap_or(empty.hold),
            ours: latest.ours().unwrap_or(empty.ours),
            locs,
            inv,
            magic_base: latest
                .stats()
                .and_then(|skills| skills.magic)
                .map(|row| row.base),
            tick: scene.tick().unwrap_or(empty.tick),
        }
    }

    fn empty() -> Self {
        Self {
            here: None,
            ingame: true,
            hold: false,
            ours: false,
            locs: Vec::new(),
            inv: Vec::new(),
            magic_base: None,
            tick: 1,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct ExitLoc {
    pub(super) loc_id: i32,
    pub(super) op: String,
    pub(super) stand: Option<Tile>,
}

#[derive(Clone, Debug)]
pub(super) struct Gate {
    pub(super) loc_id: i32,
    pub(super) op: String,
    pub(super) inside: Option<Tile>,
}

#[derive(Clone, Debug)]
pub struct LeaveProj {
    pub(super) leave_by_walk: Option<bool>,
    pub(super) key: String,
    pub(super) area: Area,
    pub(super) escape_id: String,
    pub(super) walk_out: Option<Tile>,
    pub(super) exit: Option<ExitLoc>,
    pub(super) gate: Option<Gate>,
    pub(super) route_present: bool,
    pub(super) loc_ids: Vec<i32>,
}

fn i32_of(v: Option<&Value>) -> i32 {
    v.and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
}

fn parse_tile(v: Option<&Value>) -> Option<Tile> {
    let v = v?;
    if !v.is_object() {
        return None;
    }
    Some(Tile {
        x: i32_of(v.get("x")),
        z: i32_of(v.get("z")),
        level: i32_of(v.get("level")),
    })
}

fn parse_box_rows(rows: &[Value]) -> Vec<SiteBox> {
    rows.iter()
        .map(|row| SiteBox {
            min_x: i32_of(row.get("minX")),
            max_x: i32_of(row.get("maxX")),
            min_z: i32_of(row.get("minZ")),
            max_z: i32_of(row.get("maxZ")),
            level: i32_of(row.get("level")),
        })
        .collect()
}

fn parse_boxes(input: &Value) -> Vec<SiteBox> {
    input
        .get("boxes")
        .and_then(Value::as_array)
        .map(|rows| parse_box_rows(rows))
        .unwrap_or_default()
}

fn present(v: Option<&Value>) -> bool {
    v.is_some_and(|v| !v.is_null())
}

fn push_loc_ids(ids: &mut Vec<i32>, v: &Value) {
    match v {
        Value::Array(rows) => {
            for row in rows {
                push_loc_ids(ids, row);
            }
        }
        Value::Object(map) => {
            for key in ["locId", "id"] {
                if let Some(n) = map.get(key).and_then(Value::as_i64) {
                    ids.push(n as i32);
                }
            }
            for (key, child) in map {
                if key != "locId" && key != "id" {
                    push_loc_ids(ids, child);
                }
            }
        }
        _ => {}
    }
}

fn parse_exit(v: Option<&Value>) -> Option<ExitLoc> {
    let v = v.filter(|v| v.is_object())?;
    Some(ExitLoc {
        loc_id: i32_of(v.get("locId")),
        op: v
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        stand: parse_tile(v.get("stand")),
    })
}

fn parse_gate(v: Option<&Value>) -> Option<Gate> {
    let v = v.filter(|v| v.is_object())?;
    Some(Gate {
        loc_id: i32_of(v.get("locId")),
        op: v
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        inside: parse_tile(v.get("inside")),
    })
}

pub(super) fn parse_proj(input: &Value) -> LeaveProj {
    let mut loc_ids = Vec::new();
    for key in ["exit", "gate", "route", "outLever", "upLadder"] {
        if let Some(v) = input.get(key) {
            push_loc_ids(&mut loc_ids, v);
        }
    }
    LeaveProj {
        leave_by_walk: input.get("leaveByWalk").and_then(Value::as_bool),
        key: input
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        area: Area::of(parse_boxes(input)),
        escape_id: input
            .get("escapeTeleportId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        walk_out: parse_tile(input.get("walkOut")),
        exit: parse_exit(input.get("exit")),
        gate: parse_gate(input.get("gate")),
        route_present: present(input.get("route"))
            || present(input.get("outLever"))
            || present(input.get("upLadder")),
        loc_ids,
    }
}

pub(super) fn is_kbd(proj: &LeaveProj) -> bool {
    proj.key == "kbd-lair"
        || proj.route_present
        || proj.loc_ids.iter().any(|id| KBD_LOCS.contains(id))
}

fn u64_of_i64(i: i64) -> Option<u64> {
    u64::try_from(i).ok()
}

fn token_u64(t: &Value) -> Option<u64> {
    t.as_u64().or_else(|| t.as_i64().and_then(u64_of_i64))
}

pub(super) fn token_of(input: &Value) -> u64 {
    input.get("token").and_then(token_u64).unwrap_or(0)
}

pub(super) fn reply_u64(reply: Option<&Value>, key: &str) -> Option<u64> {
    let v = reply?.get(key)?;
    v.as_u64().or_else(|| v.as_i64().and_then(u64_of_i64))
}

pub(super) fn unexpected(reply: Option<&Value>) -> bool {
    let Some(reply) = reply else {
        return false;
    };
    if reply.get("eatOk").is_some() {
        return true;
    }
    let kind = reply.get("kind").and_then(Value::as_str).unwrap_or("");
    let op = reply.get("op").and_then(Value::as_str).unwrap_or("");
    let action = reply.get("action").and_then(Value::as_str).unwrap_or("");
    matches!(
        kind,
        "walk-to" | "bank-open" | "attack" | "use-on" | "wait-fed-done"
    ) || matches!(op, "walk-to" | "bank-open" | "attack" | "use-on")
        || action.eq_ignore_ascii_case("attack")
}

fn distance_to(a: Tile, b: Tile) -> i32 {
    let xz = (a.x - b.x).abs().max((a.z - b.z).abs());
    if a.level != b.level {
        1_000_000 + xz
    } else {
        xz
    }
}

pub(super) fn in_area(proj: &LeaveProj, obs: &LeaveObservation) -> bool {
    let Some(here) = obs.here else {
        return false;
    };
    proj.area.contains(here, 1)
}

pub(super) fn signal(obs: &LeaveObservation) -> bool {
    obs.hold || obs.ours
}

pub(super) fn observation() -> LeaveObservation {
    scene::with_scene(LeaveObservation::from_scene)
}

pub(super) fn loc_by_id(obs: &LeaveObservation, id: i32, within: i32) -> Option<&LeaveLoc> {
    obs.locs
        .iter()
        .filter(|loc| loc.id == id && loc.distance <= within)
        .min_by_key(|loc| loc.distance)
}

pub(super) fn arrived(here: Option<Tile>, dest: Tile, radius: i32) -> bool {
    here.is_some_and(|h| distance_to(dest, h) <= radius)
}

/// Frozen `escapeRunesFor(site.escapeTeleportId)`: an id the catalog does
/// not name casts nothing.
pub(super) fn escape_of(data: Option<&SelectedGameData>, proj: &LeaveProj) -> EscapeRunesFact {
    crate::escape_runes::escape_runes_for_optional(data, &proj.escape_id).unwrap_or_else(|_| {
        EscapeRunesFact {
            runes: Vec::new(),
            level: 0,
            label: proj.escape_id.clone(),
        }
    })
}

/// Frozen `escapeShortfall(esc)`: why the cast will not fire now, or `None`.
pub(super) fn shortfall(esc: &EscapeRunesFact) -> Option<String> {
    let runes: Vec<(String, i32)> = esc
        .runes
        .iter()
        .map(|rune| (rune.rune.clone(), rune.count))
        .collect();
    crate::hunt::teleport_out::escape_shortfall(esc.level, &runes)
}
