//! The Fight projection: the site row, the area it covers, and the host
//! values one step reads. Parsed once per token from the site JSON and
//! refreshed from the script's CombatHost hooks.

use super::Tile;
use crate::hunt::{flag, hook, index, number, strict_true, text, Ended, Host};
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Melee,
    Range,
    Mage,
}

#[derive(Clone, Debug)]
pub struct SiteBox {
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
    pub level: i32,
}

#[derive(Clone, Debug)]
pub struct Site {
    pub key: String,
    pub target: String,
    pub also_hunt: Vec<String>,
    pub safespots: Vec<Tile>,
    pub melee_anchor: Tile,
    pub area: Area,
    pub fire_at_range: bool,
    pub ranged_threat: bool,
    /// WalkToSpot stops. Default empty. Fight, Hold, and Retreat ignore it.
    pub approach: Vec<Tile>,
}

/// A site's area: its boxes (v2 and data sites), or, when the script's
/// own `site.inArea(t)` predicate is held, that predicate's answers for
/// the tiles a decision reads ([`crate::hunt::prepare`] asks for new tiles
/// before each step).
#[derive(Clone, Debug, Default)]
pub struct Area {
    pub boxes: Vec<SiteBox>,
    pub known: Option<HashMap<Tile, bool>>,
}

impl Area {
    pub fn of(boxes: Vec<SiteBox>) -> Self {
        Self { boxes, known: None }
    }

    /// With the predicate: the frozen point test on `origin` (a tile not
    /// asked about is outside). With boxes: any body tile overlaps.
    pub fn contains(&self, origin: Tile, size: i32) -> bool {
        match &self.known {
            Some(known) => known.get(&origin).copied().unwrap_or(false),
            None => in_area_body(origin, size, &self.boxes),
        }
    }
}

pub fn gap_sw(from: Tile, origin: Tile, size: i32) -> i32 {
    let size = size.max(1);
    let dx = (origin.x - from.x)
        .max(from.x - (origin.x + size - 1))
        .max(0);
    let dz = (origin.z - from.z)
        .max(from.z - (origin.z + size - 1))
        .max(0);
    dx.max(dz)
}

pub fn in_area_body(origin: Tile, size: i32, boxes: &[SiteBox]) -> bool {
    let size = size.max(1);
    let x1 = origin.x + size - 1;
    let z1 = origin.z + size - 1;
    boxes.iter().any(|b| {
        origin.level == b.level
            && origin.x <= b.max_x
            && x1 >= b.min_x
            && origin.z <= b.max_z
            && z1 >= b.min_z
    })
}

fn parse_style(v: &Value) -> Style {
    match v.get("style").and_then(Value::as_str).unwrap_or("melee") {
        "range" => Style::Range,
        "mage" => Style::Mage,
        _ => Style::Melee,
    }
}

fn parse_tile(v: Option<&Value>, fallback: Tile) -> Tile {
    let Some(v) = v else {
        return fallback;
    };
    Tile {
        x: v.get("x")
            .and_then(Value::as_i64)
            .unwrap_or(fallback.x as i64) as i32,
        z: v.get("z")
            .and_then(Value::as_i64)
            .unwrap_or(fallback.z as i64) as i32,
        level: v
            .get("level")
            .and_then(Value::as_i64)
            .unwrap_or(fallback.level as i64) as i32,
    }
}

fn parse_flag(input: &Value, key: &str) -> bool {
    input.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn parse_name(input: &Value, key: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn parse_names(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn parse_name_list(input: &Value, key: &str) -> Vec<String> {
    input
        .get(key)
        .and_then(Value::as_array)
        .map(|rows| parse_names(rows))
        .unwrap_or_default()
}

fn parse_tiles(rows: &[Value], origin: Tile) -> Vec<Tile> {
    rows.iter()
        .map(|row| parse_tile(Some(row), origin))
        .collect()
}

fn parse_tile_list(input: &Value, key: &str, origin: Tile) -> Vec<Tile> {
    input
        .get(key)
        .and_then(Value::as_array)
        .map(|rows| parse_tiles(rows, origin))
        .unwrap_or_default()
}

fn parse_site_box(row: &Value) -> SiteBox {
    SiteBox {
        min_x: row.get("minX").and_then(Value::as_i64).unwrap_or(0) as i32,
        max_x: row.get("maxX").and_then(Value::as_i64).unwrap_or(0) as i32,
        min_z: row.get("minZ").and_then(Value::as_i64).unwrap_or(0) as i32,
        max_z: row.get("maxZ").and_then(Value::as_i64).unwrap_or(0) as i32,
        level: row.get("level").and_then(Value::as_i64).unwrap_or(0) as i32,
    }
}

fn parse_site_boxes(rows: &[Value]) -> Vec<SiteBox> {
    rows.iter().map(parse_site_box).collect()
}

fn parse_box_list(input: &Value) -> Vec<SiteBox> {
    input
        .get("boxes")
        .and_then(Value::as_array)
        .map(|rows| parse_site_boxes(rows))
        .unwrap_or_default()
}

fn parse_site(input: &Value, origin: Tile) -> Site {
    Site {
        key: parse_name(input, "key"),
        target: parse_name(input, "target"),
        also_hunt: parse_name_list(input, "alsoHunt"),
        safespots: parse_tile_list(input, "safespots", origin),
        melee_anchor: parse_tile(input.get("meleeAnchor"), origin),
        area: Area::of(parse_box_list(input)),
        fire_at_range: parse_flag(input, "fireAtRange"),
        ranged_threat: parse_flag(input, "rangedThreat"),
        approach: parse_tile_list(input, "approach", origin),
    }
}

fn parse_target_idx(input: &Value) -> Option<i32> {
    match input.get("targetIdx") {
        None | Some(Value::Null) => None,
        Some(v) => v.as_i64().map(|i| i as i32),
    }
}

fn parse_fraction(input: &Value, key: &str) -> f64 {
    input.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn read_step_vitals(input: &Value, proj: &mut Projection) {
    proj.died = parse_flag(input, "died");
    proj.target_idx = parse_target_idx(input);
    proj.hp_fraction = input
        .get("hpFraction")
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    proj.panic_hp = parse_fraction(input, "panicHp");
    proj.retreat_hp = parse_fraction(input, "retreatHp");
    proj.has_food = parse_flag(input, "hasFood");
    proj.need_eat = parse_flag(input, "needEat");
}

fn read_step_combat(input: &Value, proj: &mut Projection) {
    proj.style = parse_style(input);
    proj.safespot_index = input
        .get("safespotIndex")
        .and_then(Value::as_i64)
        .unwrap_or(0) as i32;
    proj.bury_bones = parse_flag(input, "buryBones");
    proj.bone_name = parse_name(input, "boneName");
    proj.has_vlog = parse_flag(input, "hasVlog");
    proj.has_arm_special = parse_flag(input, "hasArmSpecial");
    proj.has_shield_ready = parse_flag(input, "hasShieldReady");
    proj.shield_ready = parse_flag(input, "shieldReady");
}

pub(super) fn parse_projection(input: &Value) -> Projection {
    let origin = Tile {
        x: 0,
        z: 0,
        level: 0,
    };
    let mut proj = Projection {
        died: false,
        target_idx: None,
        hp_fraction: 1.0,
        panic_hp: 0.0,
        retreat_hp: 0.0,
        has_food: false,
        need_eat: false,
        style: Style::Melee,
        safespot_index: 0,
        bury_bones: false,
        bone_name: String::new(),
        has_vlog: false,
        has_arm_special: false,
        has_shield_ready: false,
        shield_ready: false,
        site: parse_site(input, origin),
    };
    read_step_vitals(input, &mut proj);
    read_step_combat(input, &mut proj);
    proj
}

pub(super) fn shield_false(proj: &Projection) -> bool {
    proj.has_shield_ready && !proj.shield_ready
}

/// The CombatHost values a Fight / Hold / Retreat / WalkToSpot decision
/// reads, from the script's own getters (the order the old projection
/// read them in). An absent hook reads as the old projection's default.
pub(super) fn refresh_projection(proj: &mut Projection, host: &mut dyn Host) -> Result<(), Ended> {
    proj.died = flag(host, hook::DIED, false)?;
    proj.target_idx = index(host, hook::TARGET_IDX)?;
    proj.hp_fraction = number(host, hook::HP_FRACTION, 1.0)?;
    proj.panic_hp = number(host, hook::PANIC_HP, 0.0)?;
    proj.retreat_hp = number(host, hook::RETREAT_HP, 0.0)?;
    proj.has_food = flag(host, hook::HAS_FOOD, false)?;
    proj.need_eat = flag(host, hook::NEED_EAT, false)?;
    proj.style = parse_style(&json!({ "style": text(host, hook::STYLE, "melee")? }));
    proj.safespot_index = index(host, hook::SAFESPOT_INDEX)?.unwrap_or(0);
    proj.bury_bones = flag(host, hook::BURY_BONES, false)?;
    proj.bone_name = text(host, hook::BONE_NAME, "")?;
    proj.has_vlog = host.has(hook::VLOG);
    proj.has_arm_special = host.has(hook::ARM_SPECIAL);
    proj.has_shield_ready = host.has(hook::SHIELD_READY);
    proj.shield_ready = strict_true(host, hook::SHIELD_READY)?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Projection {
    pub(super) died: bool,
    /// Chase-gate field. Fight validate_inner / next_effect must not read
    /// this. Hold validate and Walk validate read it for the chase gate only.
    pub(super) target_idx: Option<i32>,
    pub(super) hp_fraction: f64,
    pub(super) panic_hp: f64,
    pub(super) retreat_hp: f64,
    pub(super) has_food: bool,
    pub(super) need_eat: bool,
    pub(super) style: Style,
    pub(super) safespot_index: i32,
    pub(super) bury_bones: bool,
    pub(super) bone_name: String,
    pub(super) has_vlog: bool,
    pub(super) has_arm_special: bool,
    pub(super) has_shield_ready: bool,
    pub(super) shield_ready: bool,
    pub site: Site,
}
