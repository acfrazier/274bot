//! The fire service ops the shim calls without a row: the next burn tile,
//! the plot test, the lane length and the westward-lane test.

use super::lanes::{self, LaneQuery, Plot, BURN_DIRS};
use crate::economy::scene::{Pages, Scene};
use crate::hunt::scene::Tile;
use serde_json::{json, Value};
use std::collections::HashSet;

/// Answer one fire service op.
pub fn dispatch(input: &Value, scene: &dyn Scene) -> Value {
    match input.get("op").and_then(Value::as_str).unwrap_or("") {
        "next-tile" => next_tile(input, scene.since_login()),
        "in-fire-plot" => in_fire_plot(input),
        "burn-lane-want" => burn_lane_want(input),
        "is-burn-west" => is_burn_west(input),
        "fire-reaction-ticks" => json!(1),
        _ => json!({ "kind": "notImpl", "reason": "unknown op" }),
    }
}

fn i32_field(value: &Value, key: &str) -> Option<i32> {
    value
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
}

fn tile_from(value: Option<&Value>) -> Option<Tile> {
    let value = value?;
    Some(Tile {
        x: i32_field(value, "x")?,
        z: i32_field(value, "z")?,
        level: i32_field(value, "level").unwrap_or(0),
    })
}

/// A plot argument: its bounds and its bank's level.
pub(super) fn plot_from(value: &Value) -> Option<Plot> {
    let bank_level = value
        .get("bank")
        .and_then(|bank| i32_field(bank, "level"))
        .unwrap_or(0);
    Some(Plot {
        x0: i32_field(value, "x0")?,
        x1: i32_field(value, "x1")?,
        z0: i32_field(value, "z0")?,
        z1: i32_field(value, "z1")?,
        level: bank_level,
    })
}

fn refused_keys(value: Option<&Value>) -> HashSet<(i32, i32)> {
    let Some(Value::Array(items)) = value else {
        return HashSet::new();
    };
    items
        .iter()
        .filter_map(Value::as_str)
        .filter_map(refused_key)
        .collect()
}

fn refused_key(key: &str) -> Option<(i32, i32)> {
    let (x, z) = key.split_once(',')?;
    Some((x.parse().ok()?, z.parse().ok()?))
}

fn direction_from(value: &Value) -> Option<(i32, i32)> {
    Some((i32_field(value, "dx")?, i32_field(value, "dz")?))
}

fn directions_from(value: Option<&Value>) -> Vec<(i32, i32)> {
    let directions: Vec<(i32, i32)> = value
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(direction_from).collect())
        .unwrap_or_default();
    if directions.is_empty() {
        BURN_DIRS.to_vec()
    } else {
        directions
    }
}

fn next_tile(input: &Value, pages: &dyn Pages) -> Value {
    let Some(plot) = input.get("plot").and_then(plot_from) else {
        return json!({ "kind": "notImpl", "reason": "missing plot" });
    };
    let refused = refused_keys(input.get("refused"));
    let want = input
        .get("want")
        .and_then(Value::as_i64)
        .unwrap_or(1)
        .clamp(1, 27) as i32;
    let directions = directions_from(input.get("directions"));
    let query = LaneQuery {
        plot,
        here: tile_from(input.get("here")).map(Tile::world),
        refused: &refused,
        want,
        directions: &directions,
    };
    lanes::next_tile(pages, &query)
}

fn in_fire_plot(input: &Value) -> Value {
    let (Some(tile), Some(plot)) = (
        tile_from(input.get("tile")),
        input.get("plot").and_then(plot_from),
    ) else {
        return json!(false);
    };
    json!(plot.contains(tile))
}

fn burn_lane_want(input: &Value) -> Value {
    let count = input
        .get("logCount")
        .and_then(Value::as_f64)
        .filter(|count| count.is_finite())
        .map_or(0, |count| count.floor() as i64);
    json!(count.clamp(1, 27))
}

fn is_burn_west(input: &Value) -> Value {
    let dir = input.get("dir").unwrap_or(&Value::Null);
    json!(i32_field(dir, "dx") == Some(-1) && i32_field(dir, "dz") == Some(0))
}
