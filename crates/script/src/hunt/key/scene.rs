//! The AcquireKey scene observation and the site-row projection: the posted
//! pages converted to plain rows, and the card's key parse.

use crate::hunt::fight::{Area, SiteBox, Tile};
use crate::hunt::scene::{self, ItemRef, LocRef, NpcRef, Scene};
use serde_json::Value;
use std::ops::ControlFlow;

#[derive(Clone, Debug)]
pub struct KeyInv {
    pub id: i32,
    pub count: i32,
}

#[derive(Clone, Debug)]
pub struct KeyGround {
    pub id: i32,
    pub name: String,
    pub tile: Tile,
}

#[derive(Clone, Debug)]
pub struct KeyNpc {
    pub index: i32,
    pub name: String,
    pub actions: Vec<String>,
    /// The NPC's south-west path-head tile, absent when its size is unknown.
    pub network: Option<Tile>,
}

#[derive(Clone, Debug)]
pub struct KeyObservation {
    pub here: Option<Tile>,
    pub ingame: bool,
    pub hold: bool,
    pub ours: bool,
    pub inv: Vec<KeyInv>,
    pub ground: Vec<KeyGround>,
    pub npcs: Vec<KeyNpc>,
    pub locs: Vec<i32>,
}

impl KeyObservation {
    /// Fields read from the isolate scene over the `empty` defaults. A
    /// logout clears `here` (a tile posted with the logout still counts);
    /// every other page keeps its last posted value. The rows are
    /// converted once, straight from the borrowed lens.
    pub(super) fn from_scene(scene: &dyn Scene) -> Self {
        let empty = Self::empty();
        let latest = scene.latest();
        let session = scene.since_login();
        let inv = collect_inv(latest);
        let ground = collect_ground(latest);
        let npcs = collect_npcs(latest);
        let locs = collect_locs(latest);
        Self {
            here: session.here(),
            ingame: latest.ingame().unwrap_or(empty.ingame),
            hold: latest.hold().unwrap_or(empty.hold),
            ours: latest.ours().unwrap_or(empty.ours),
            inv,
            ground,
            npcs,
            locs,
        }
    }

    fn empty() -> Self {
        Self {
            here: None,
            ingame: true,
            hold: false,
            ours: false,
            inv: Vec::new(),
            ground: Vec::new(),
            npcs: Vec::new(),
            locs: Vec::new(),
        }
    }
}

/// The posted inventory rows.
fn collect_inv(latest: &dyn scene::Pages) -> Vec<KeyInv> {
    let mut inv = Vec::new();
    latest.for_each_inv(&mut |row: ItemRef<'_>| {
        inv.push(KeyInv {
            id: row.id,
            count: row.count,
        });
        ControlFlow::Continue(())
    });
    inv
}

/// The posted ground rows.
fn collect_ground(latest: &dyn scene::Pages) -> Vec<KeyGround> {
    let mut ground = Vec::new();
    latest.for_each_ground(&mut |row: LocRef<'_>| {
        ground.push(KeyGround {
            id: row.id,
            name: row.name_or_empty().to_string(),
            tile: row.tile(),
        });
        ControlFlow::Continue(())
    });
    ground
}

/// The posted npc rows.
fn collect_npcs(latest: &dyn scene::Pages) -> Vec<KeyNpc> {
    let mut npcs = Vec::new();
    latest.for_each_npc(&mut |row: NpcRef<'_>| {
        npcs.push(KeyNpc {
            index: row.index,
            name: row.name.to_string(),
            actions: action_names(&row),
            network: row.network_tile(),
        });
        ControlFlow::Continue(())
    });
    npcs
}

/// The npc's posted action labels.
fn action_names(row: &NpcRef<'_>) -> Vec<String> {
    row.actions
        .iter()
        .map(|action| action.to_string())
        .collect()
}

/// The posted loc ids.
fn collect_locs(latest: &dyn scene::Pages) -> Vec<i32> {
    let mut locs = Vec::new();
    latest.for_each_loc(&mut |loc: LocRef<'_>| {
        locs.push(loc.id);
        ControlFlow::Continue(())
    });
    locs
}

#[derive(Clone, Debug)]
pub struct KeyProj {
    pub(super) key: String,
    pub(super) key_item_present: bool,
    pub(super) area: Area,
    pub(super) route_present: bool,
    pub(super) loc_ids: Vec<i32>,
}

fn i32_of(v: Option<&Value>) -> i32 {
    v.and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0)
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

pub(super) fn parse_boxes(input: &Value) -> Vec<SiteBox> {
    input
        .get("boxes")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().map(site_box).collect())
        .unwrap_or_default()
}

/// One posted box row.
fn site_box(row: &Value) -> SiteBox {
    SiteBox {
        min_x: i32_of(row.get("minX")),
        max_x: i32_of(row.get("maxX")),
        min_z: i32_of(row.get("minZ")),
        max_z: i32_of(row.get("maxZ")),
        level: i32_of(row.get("level")),
    }
}

pub(super) fn parse_proj(input: &Value) -> KeyProj {
    let mut loc_ids = Vec::new();
    for key in ["route", "outLever", "upLadder"] {
        if let Some(v) = input.get(key) {
            push_loc_ids(&mut loc_ids, v);
        }
    }
    KeyProj {
        key: string_field(input, "key"),
        key_item_present: match input.get("keyItem") {
            None | Some(Value::Null) => false,
            Some(_) => true,
        },
        area: Area::of(parse_boxes(input)),
        route_present: present(input.get("route"))
            || present(input.get("outLever"))
            || present(input.get("upLadder")),
        loc_ids,
    }
}

/// A posted string, empty when absent.
fn string_field(input: &Value, key: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub(super) fn token_of(input: &Value) -> u64 {
    input.get("token").and_then(token_field).unwrap_or(0)
}

/// The token field as a u64: a negative i64 has no u64 form.
fn token_field(t: &Value) -> Option<u64> {
    t.as_u64().or_else(|| negative_u64(t.as_i64()))
}

pub(super) fn reply_u64(reply: Option<&Value>, key: &str) -> Option<u64> {
    let v = reply?.get(key)?;
    u64_field(v)
}

/// A posted number as a u64: a negative i64 has no u64 form.
fn u64_field(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| negative_u64(v.as_i64()))
}

/// A signed count as a u64 when it fits.
fn negative_u64(v: Option<i64>) -> Option<u64> {
    v.and_then(|i| u64::try_from(i).ok())
}

pub(super) fn reply_left(reply: Option<&Value>) -> bool {
    reply.and_then(|r| r.get("left")).and_then(Value::as_bool) == Some(true)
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
        "walk-to"
            | "bank-open"
            | "attack"
            | "use-on"
            | "loc"
            | "continue"
            | "answer"
            | "teleport"
            | "wait-fed-done"
    ) || matches!(
        op,
        "walk-to" | "bank-open" | "attack" | "use-on" | "loc" | "continue" | "answer" | "teleport"
    ) || action.eq_ignore_ascii_case("attack")
        || action.eq_ignore_ascii_case("eat")
}
