//! The catalog's shared value and geometry helpers, the scene reads, and
//! the `call` entry point that chains the four domain dispatchers.

use super::{combat, loot, supply};
use crate::hunt::scene;
use serde_json::{json, Value};
use std::ops::ControlFlow;

/// The jail cell (frozen `CELL`), level 0.
const CELL: (i32, i32, i32, i32) = (2928, 2934, 9683, 9689);

/// The i-th posted argument.
pub(super) fn arg(args: &[Value], i: usize) -> Option<&Value> {
    args.get(i)
}

/// The i-th posted argument as text, empty when absent.
pub(super) fn arg_text(args: &[Value], i: usize) -> String {
    arg(args, i)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub(super) fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

pub(super) fn flag(v: Option<&Value>) -> bool {
    crate::economy::js::truthy(v.unwrap_or(&Value::Null))
}

pub(super) fn field<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    v.and_then(|v| v.get(key))
}

pub(super) fn spot(v: Option<&Value>) -> (f64, f64) {
    (num(field(v, "x")), num(field(v, "z")))
}

pub(super) fn spots(v: Option<&Value>) -> Vec<(f64, f64)> {
    v.and_then(Value::as_array)
        .map(|rows| rows.iter().map(row_spot).collect())
        .unwrap_or_default()
}

/// One posted spot row.
fn row_spot(row: &Value) -> (f64, f64) {
    (num(row.get("x")), num(row.get("z")))
}

pub(super) fn nearest(from: (f64, f64), spots: &[(f64, f64)]) -> usize {
    let mut best = 0;
    let mut best_dist = f64::INFINITY;
    for (i, s) in spots.iter().enumerate() {
        let dist = (s.0 - from.0).abs().max((s.1 - from.1).abs());
        if dist < best_dist {
            best_dist = dist;
            best = i;
        }
    }
    best
}

pub(super) fn body_origin(tile: (f64, f64), size: f64) -> (f64, f64) {
    let back = ((size as i64) >> 1) as f64;
    (tile.0 - back, tile.1 - back)
}

pub(super) fn gap_to(from: (f64, f64), tile: (f64, f64), size: f64) -> f64 {
    let o = body_origin(tile, size);
    let dx = (o.0 - from.0).max(from.0 - (o.0 + size - 1.0)).max(0.0);
    let dz = (o.1 - from.1).max(from.1 - (o.1 + size - 1.0)).max(0.0);
    dx.max(dz)
}

pub(super) fn chase(style: &str, fire_at_range: bool) -> bool {
    style == "melee" && fire_at_range
}

pub(super) fn attack_range(style: &str) -> Value {
    match style {
        "melee" => json!(1),
        "range" => json!(7),
        "mage" => json!(10),
        _ => Value::Null,
    }
}

/// `CLUE_DB[id] !== undefined || CASKET_IDS[id] !== undefined`: the
/// selected trail facts are this revision's clue scrolls and caskets.
pub(super) fn is_clue_obj(id: i32) -> bool {
    scene::selected_data().is_some_and(|data| trails_have(data, id))
}

/// The selected trail facts name this id as a scroll or a casket.
fn trails_have(data: std::sync::Arc<api::game_data::SelectedGameData>, id: i32) -> bool {
    data.trails().is_some_and(|facts| trail_has(facts, id))
}

/// The trail facts name this id as a scroll or a casket.
fn trail_has(facts: &api::game_data::TrailFacts, id: i32) -> bool {
    facts.rows.iter().any(|row| row.id == id)
        || facts.challenge_answers.iter().any(|row| row.id == id)
}

pub(super) fn in_cell() -> bool {
    scene::with_scene(in_cell_box)
}

/// The login tile sits inside the frozen cell box, level 0.
fn in_cell_box(s: &dyn scene::Scene) -> bool {
    s.since_login().here().is_some_and(|here| {
        here.level == 0
            && here.x >= CELL.0
            && here.x <= CELL.1
            && here.z >= CELL.2
            && here.z <= CELL.3
    })
}

/// Frozen `keyStatus(Inventory.countById(id), Bank.countById(id))` off the
/// posted pack and bank pages (a shut bank posts no rows).
pub(super) fn key_state(id: i32) -> &'static str {
    let (held, banked) = scene::with_scene(|s| count_key_rows(s, id));
    key_status(held as f64, banked as f64)
}

/// The key's posted pack and bank counts.
fn count_key_rows(s: &dyn scene::Scene, id: i32) -> (i64, i64) {
    let session = s.since_login();
    let mut held = 0i64;
    session.for_each_inv(&mut |row| {
        if row.id == id {
            held += i64::from(row.count.max(0));
        }
        ControlFlow::Continue(())
    });
    let mut banked = 0i64;
    session.for_each_bank(&mut |row| {
        if row.id == id {
            banked += i64::from(row.count.max(0));
        }
        ControlFlow::Continue(())
    });
    (held, banked)
}

pub(super) fn key_status(held: f64, banked: f64) -> &'static str {
    if held > 0.0 {
        "held"
    } else if banked > 0.0 {
        "bank"
    } else {
        "fetch"
    }
}

/// The catalog entry point: each dispatcher answers its own names, and an
/// unknown name reaches the frozen not-impl error.
pub fn call(name: &str, args: &[Value]) -> Result<Value, String> {
    super::sites::call(name, args)
        .or_else(|_| combat::call(name, args))
        .or_else(|_| loot::call(name, args))
        .or_else(|_| supply::call(name, args))
}
