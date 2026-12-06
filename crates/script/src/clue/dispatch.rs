//! The clue card's compatibility dispatcher, its native adapter, and the
//! lifecycle hooks the host calls on the thread's own clue machine.

use super::*;
use std::ops::ControlFlow;

/// The casket's held-item display name, or `None` when not a casket. The host
/// resolves `held` by first name match, so no item id is emitted.
pub(super) fn casket_name<'a>(
    selected: Option<&'a SelectedGameData>,
    row: &TrailMembershipRow,
) -> Option<&'a str> {
    if row.role != CASKET_ROLE {
        return None;
    }
    let name = selected?.item_by_id(row.id)?.name.as_deref()?;
    (!name.is_empty()).then_some(name)
}

/// Progress line: landed role, alias and id only.
pub(super) fn progress(row: &TrailMembershipRow) -> String {
    format!("clue step held: {} {} [{}]", row.role, row.alias, row.id)
}

/// Status line: the landed alias only.
pub(super) fn status(row: &TrailMembershipRow) -> String {
    format!("clue: {}", row.alias)
}

/// Frozen `paintClueProgress` rows: phase and last walk dest only.
pub(super) fn paint_rows(rt: &ClueRuntime) -> Value {
    if matches!(rt.phase, Phase::Idle) {
        return Value::Array(Vec::new());
    }
    let mut rows = vec![json!({ "text": format!("clue: {}", phase_name(&rt.phase)) })];
    if let Some(dest) = rt.walk_dest {
        rows.push(json!({
            "text": format!("walk dest ({},{},{})", dest.x, dest.z, dest.level)
        }));
    }
    Value::Array(rows)
}

pub(super) fn phase_name(phase: &Phase) -> &'static str {
    match phase {
        Phase::Idle => "idle",
        Phase::Gate => "gate",
        Phase::Reporting => "reporting",
        Phase::Steady => "steady",
        Phase::Collecting => "collecting",
    }
}

/// Selected display forms for every frozen food key, deduplicated; only these
/// are compared to posted names.
pub(super) fn droppable_forms(selected: Option<&SelectedGameData>) -> Vec<String> {
    let mut forms: Vec<String> = Vec::new();
    for key in FOOD_OPTION_KEYS {
        for form in food_forms_for(selected, key) {
            if !forms.iter().any(|seen| seen.eq_ignore_ascii_case(&form)) {
                forms.push(form);
            }
        }
    }
    forms
}

/// Frozen pack-full pick: `hard` takes `SHARK_ID`, else the first row the
/// selected food forms resolve. Rows without a name or positive count are
/// skipped.
pub(super) fn drop_row<'a>(
    selected: Option<&SelectedGameData>,
    pages: &'a dyn Pages,
    hard: bool,
) -> Option<(i32, &'a str)> {
    let forms = (!hard).then(|| droppable_forms(selected));
    let mut found = None;
    pages.for_each_inv(&mut |row| {
        if let Some(candidate) = drop_candidate(row, hard, forms.as_deref()) {
            found = Some(candidate);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    found
}

/// The pack row a pack-full drop may take: a counted, named row that is the
/// shark when `hard`, and otherwise one of the selected food forms.
fn drop_candidate<'a>(
    row: ItemRef<'a>,
    hard: bool,
    forms: Option<&[String]>,
) -> Option<(i32, &'a str)> {
    let id = row.id?;
    if hard && id != SHARK_ID {
        return None;
    }
    if !positive_count(row.count) {
        return None;
    }
    let name = row.name.filter(|name| !name.is_empty())?;
    if forms.is_some_and(|forms| !form_listed(forms, name)) {
        return None;
    }
    Some((id, name))
}

/// Whether a selected food form is `name`, ignoring ASCII case.
fn form_listed(forms: &[String], name: &str) -> bool {
    forms.iter().any(|form| form.eq_ignore_ascii_case(name))
}

/// The frozen `collectReward` line for a Take that settled next call.
pub(super) fn took_line(name: &str) -> String {
    format!("took '{name}' from the casket")
}

/// The frozen pack-full warning line.
pub(super) fn pack_full_warning(name: &str, hard: bool) -> String {
    format!(
        "WARNING: '{name}' is left on the ground, the pack is full with no {} to drop",
        if hard { "Shark" } else { "food" }
    )
}

pub fn on_pause() {
    RUNTIME.with(|rt| {
        let held = rt.borrow().clock.held;
        rt.borrow_mut().apply_freeze(Freeze { paused: true, held });
    });
}

pub fn on_resume() {
    RUNTIME.with(|rt| {
        let held = rt.borrow().clock.held;
        rt.borrow_mut().apply_freeze(Freeze {
            paused: false,
            held,
        });
    });
}

pub fn on_hold(held: bool) {
    RUNTIME.with(|rt| {
        let paused = rt.borrow().clock.paused;
        rt.borrow_mut().apply_freeze(Freeze { paused, held });
    });
}

/// The connection boundary: drops the live step and token only. The strip list
/// and abandon latch outlive a relog; operator Stop is [`on_stop`], not this.
pub fn on_reset() {
    RUNTIME.with(|rt| rt.borrow_mut().abort());
}

/// Operator Stop / fresh task instance: clears the strip list and abandon latch
/// with the step.
pub fn on_stop() {
    RUNTIME.with(|rt| {
        let mut rt = rt.borrow_mut();
        rt.stripped.clear();
        rt.abandoned = None;
        rt.abort();
    });
}

/// Whether the named token is this thread's live clue session: the machine
/// family's begin gate, answered off the machine's own phase.
pub fn session_live(token: u64) -> bool {
    RUNTIME.with(|rt| {
        let rt = rt.borrow();
        rt.phase != Phase::Idle && rt.token == token
    })
}

/// Compatibility dispatcher; native death authority enters only through
/// `next_native`. `input` carries the control fields (the op and its own
/// arguments, the token, the generation, `resume`, `duel_crossed`,
/// `combat_driver`); every page read goes through `pages`.
pub fn dispatch(selected: Option<&SelectedGameData>, input: &Value, pages: &dyn Pages) -> Value {
    let op = input.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "trailKit" => acquire::trail_kit(input.get("scrollId")),
        "nextCoordTool" => acquire::next_coord_tool(input.get("held")),
        "begin" => RUNTIME.with(|rt| rt.borrow_mut().begin(selected, input, pages)),
        "next" => RUNTIME.with(|rt| {
            rt.borrow_mut().next(
                selected,
                input,
                pages,
                DeathObservation::Compatibility,
                None,
                None,
            )
        }),
        // Machine-state seats: no page step and no token.
        "ownsEquipment" | "retry" | "abandon" => machine_seat(op),
        // Paint rows; `[]` lets the caller print its own idle line.
        "paint" => RUNTIME.with(|rt| paint_rows(&rt.borrow())),
        // Frozen `setTeleports` / `trailWalkOpts`: the choice lives for the
        // isolate's life.
        "setTeleports" => set_teleports(input),
        "trailWalkOpts" => trail_walk_opts(),
        _ => json!({ "kind": "notImpl", "reason": "unknown clue op" }),
    }
}

/// The machine-state seats: no page step and no token.
fn machine_seat(op: &str) -> Value {
    RUNTIME.with(|rt| match op {
        "ownsEquipment" => rt.borrow().owns_equipment(),
        "retry" => rt.borrow_mut().retry(),
        "abandon" => rt.borrow_mut().abandoned(),
        _ => unreachable!("machine seat op"),
    })
}

/// Frozen `setTeleports`: the choice lives for the isolate's life.
fn set_teleports(input: &Value) -> Value {
    let on = input.get("on").and_then(Value::as_bool).unwrap_or(false);
    TRAIL_TELEPORTS.with(|slot| slot.set(on));
    Value::Null
}

/// Frozen `trailWalkOpts`: the teleport policy the isolate's choice implies.
fn trail_walk_opts() -> Value {
    if TRAIL_TELEPORTS.with(std::cell::Cell::get) {
        json!({
            "useTeleportCatalog": true,
            "policy": { "useTeleports": true, "distanceBeforeTeleport": TELEPORT_MIN_SPAN },
        })
    } else {
        json!({ "useTeleportCatalog": false, "policy": { "useTeleports": false } })
    }
}

/// Rust-native next-page adapter. Death authority and observed tick are typed
/// host arguments, never optional JSON keys accepted from callers, and the
/// combat report is the driver's own typed outcome of this token's delegation.
pub fn next_native(
    selected: Option<&SelectedGameData>,
    input: &Value,
    pages: &dyn Pages,
    death_observed: bool,
    observed_tick: u64,
    combat: Option<&Outcome>,
) -> Value {
    RUNTIME.with(|rt| {
        rt.borrow_mut().next(
            selected,
            input,
            pages,
            DeathObservation::Native(death_observed),
            Some(observed_tick),
            combat,
        )
    })
}

/// Frozen `TELEPORT_MIN_SPAN` (`ClueExecutor.ts:53`).
pub(super) const TELEPORT_MIN_SPAN: i32 = 40;
