//! Clue Duel Arena protocol.
//!
//! The isolate's families are only await/name adapters. Partner matching,
//! no-stake and rule validation, timing, retries, leaving, travel legs, the
//! modal verbs and the arena tables live here: the handshake in
//! [`handshake`], the helper and the crossing travel in [`travel`], the
//! pen leave in [`leave`] and the duel close in [`close`]. The account's
//! global clue duel partner and its own name are read here too, from the
//! posted settings bag and scene, never echoed back through JavaScript.

pub mod close;
pub mod handshake;
mod leave;
pub mod travel;

use super::scene::{Pages, Scene};
use super::Host;
use crate::hunt::scene::Tile;
use api::game_data::DuelControls;
use script::duel_arena::{duel_name, duel_partner_name};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::ops::ControlFlow;

/// Frozen `CLUE_DUEL_OPTIONS`: obstacles only.
const RULES: i32 = 1024;
/// Frozen `CLUE_DUEL_LOBBY`.
const LOBBY: Tile = Tile {
    x: 3368,
    z: 3274,
    level: 0,
};
/// Frozen `DUEL_CLUE_TILE` (`duelTravel.ts:11-12`): the clue machine's own
/// constant, as the crossing families compare it.
const CLUE_TILE: Tile = Tile {
    x: crate::clue::DUEL_CLUE_TILE.x,
    z: crate::clue::DUEL_CLUE_TILE.z,
    level: crate::clue::DUEL_CLUE_TILE.level,
};

thread_local! {
    /// The account's global clue duel partner as last posted.
    static PARTNER: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Record the global partner from a posted settings bag (frozen
/// `SettingsStore.globalBag().str('clueDuelPartner', '').trim()`).
pub fn settings(bag: &serde_json::Map<String, Value>) {
    let partner = bag
        .get(script::CLUE_DUEL_PARTNER)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    PARTNER.with(|slot| *slot.borrow_mut() = partner);
}

/// Forget the handshake and helper memories (`ResetSession`).
pub fn on_reset() {
    handshake::reset();
    travel::reset();
}

fn global_partner() -> String {
    PARTNER.with(|slot| slot.borrow().clone())
}

/// The selected content's duel controls.
fn controls(host: &dyn Host) -> Option<DuelControls> {
    host.selected_data()
        .ok()
        .and_then(|data| data.duel_controls().copied())
}

/// Frozen upstream `inDuelChallengeArea`, excluding every fight pen.
fn pen_at(tile: Tile) -> Option<usize> {
    script::duel_arena::pen_at(tile.x, tile.z, tile.level)
}

fn in_challenge_area(tile: Tile) -> bool {
    tile.level == 0
        && (3328..=3393).contains(&tile.x)
        && (3203..=3325).contains(&tile.z)
        && pen_at(tile).is_none()
}

fn within(here: Tile, dest: Tile, radius: i32) -> bool {
    here.level == dest.level && (here.x - dest.x).abs().max((here.z - dest.z).abs()) <= radius
}

fn tile_json(tile: Tile) -> Value {
    json!({ "x": tile.x, "z": tile.z, "level": tile.level })
}

/// Frozen `!partner || clueDuelName(partner) === clueDuelName(localPlayerName())`
/// refuses; anything else is a partner to enter a pen with.
pub fn valid_partner(partner: &str, self_name: &str) -> bool {
    !partner.trim().is_empty() && duel_name(partner) != duel_name(self_name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Closed,
    Offer,
    Confirm,
    Win,
    Other,
}

fn screen(pages: &dyn Pages, controls: DuelControls) -> Screen {
    match pages.main_modal_id().unwrap_or(-1) {
        id if id == controls.select_modal => Screen::Offer,
        id if id == controls.confirm_modal => Screen::Confirm,
        id if id == controls.win_modal => Screen::Win,
        -1 => Screen::Closed,
        _ => Screen::Other,
    }
}

/// The posted widget `component_id`'s text and item count, read by `read`.
fn widget<T>(pages: &dyn Pages, component_id: i32, read: impl Fn(&str, i32) -> T) -> Option<T> {
    let mut found = None;
    pages.for_each_widget(&mut |row| {
        if row.component_id != component_id {
            return ControlFlow::Continue(());
        }
        found = Some(read(row.text, row.item_count));
        ControlFlow::Break(())
    });
    found
}

/// The posted varp `index`.
fn varp(pages: &dyn Pages, index: i32) -> Option<i32> {
    let mut found = None;
    pages.for_each_varp(&mut |row| {
        if row.index != index {
            return ControlFlow::Continue(());
        }
        found = Some(row.value);
        ControlFlow::Break(())
    });
    found
}

/// Whether widget `component_id`'s text starts with `prefix` (lowercase),
/// trimmed and case-folded.
fn widget_starts(pages: &dyn Pages, component_id: i32, prefix: &str) -> bool {
    widget(pages, component_id, |text, _| {
        text.trim().to_ascii_lowercase().starts_with(prefix)
    })
    .unwrap_or(false)
}

fn waiting(pages: &dyn Pages, component_id: i32) -> bool {
    widget_starts(pages, component_id, "waiting for other player")
}

fn other_accepted(pages: &dyn Pages, component_id: i32) -> bool {
    widget_starts(pages, component_id, "other player has accepted")
}

/// The partner the offer screen names.
fn offer_partner(pages: &dyn Pages, controls: DuelControls) -> Option<String> {
    widget(pages, controls.select_partner, |text, _| {
        duel_partner_name(text)
    })
    .flatten()
}

/// Frozen `Duel.active()`: the offer or the confirm screen is open.
fn duel_active(pages: &dyn Pages, controls: DuelControls) -> bool {
    matches!(screen(pages, controls), Screen::Offer | Screen::Confirm)
}

fn json_tile(value: Option<&Value>) -> Option<Tile> {
    let value = value?;
    Some(Tile {
        x: i32::try_from(value.get("x")?.as_i64()?).ok()?,
        z: i32::try_from(value.get("z")?.as_i64()?).ok()?,
        level: i32::try_from(value.get("level")?.as_i64()?).ok()?,
    })
}

/// The duel service ops the shim calls without a row.
pub fn dispatch(value: &Value, scene: &dyn Scene, controls: Option<DuelControls>) -> Value {
    let text = |key| value.get(key).and_then(Value::as_str);
    match value.get("op").and_then(Value::as_str).unwrap_or("") {
        "name" => json!(duel_name(text("name").unwrap_or(""))),
        "header" => text("text")
            .and_then(duel_partner_name)
            .map_or(Value::Null, Value::String),
        "handshake-new" => {
            handshake::fresh(text("partner").unwrap_or(""));
            Value::Null
        }
        "tables" => tables(),
        "facts" => controls.map_or(Value::Null, |controls| facts(scene.latest(), controls)),
        "accept" => controls.map_or(Value::Null, |controls| accept_op(scene.latest(), controls)),
        op => tile_op(op, value, scene),
    }
}

/// The tile queries. `pen` is the index into `tables.pens`: the shim
/// answers with that frozen object, so callers can compare pens by
/// identity as frozen does.
fn tile_op(op: &str, value: &Value, scene: &dyn Scene) -> Value {
    let tile = json_tile(value.get("tile"));
    match op {
        "pen" => tile
            .and_then(pen_at)
            .map_or(Value::Null, |index| json!(index)),
        "challenge-area" => json!(tile.is_some_and(in_challenge_area)),
        "crosses" => {
            let here_in_pen = scene.latest().here().and_then(pen_at).is_some();
            json!(tile.is_some_and(|dest| dest == CLUE_TILE || here_in_pen))
        }
        _ => Value::Null,
    }
}

fn tables() -> Value {
    let pens = script::duel_arena::PENS.map(|(min_x, max_x, min_z, max_z)| {
        json!({ "minX": min_x, "maxX": max_x, "minZ": min_z, "maxZ": max_z })
    });
    json!({
        "pens": pens,
        "lobby": tile_json(LOBBY),
        "rules": RULES,
        "clue": { "id": crate::clue::DUEL_CLUE_ID, "tile": tile_json(CLUE_TILE) },
    })
}

fn facts(pages: &dyn Pages, controls: DuelControls) -> Value {
    let current = screen(pages, controls);
    let status = match current {
        Screen::Offer => controls.select_status,
        Screen::Confirm => controls.confirm_status,
        _ => -1,
    };
    json!({
        "offer": current == Screen::Offer,
        "confirm": current == Screen::Confirm,
        "win": current == Screen::Win,
        "partner": offer_partner(pages, controls),
        "waiting": status >= 0 && waiting(pages, status),
    })
}

/// Frozen `Duel.accept`: the open screen's accept button, as the op the
/// shim queues; null when neither screen is open.
fn accept_op(pages: &dyn Pages, controls: DuelControls) -> Value {
    let component_id = match screen(pages, controls) {
        Screen::Offer => controls.select_accept,
        Screen::Confirm => controls.confirm_accept,
        _ => return Value::Null,
    };
    json!({ "op": "if-button", "component_id": component_id })
}
