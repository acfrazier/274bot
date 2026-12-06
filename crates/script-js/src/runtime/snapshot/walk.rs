//! The walk and route fields: the walk outcome, the route-inspect records, and the bank
//! selection and bank operation results.

use super::fields::*;
use super::rows::{carry_array, inspect_hop_array};
use crate::materialize::js_values::js_string;

/// The walk outcome: a carried walk writes every field; a keyframe without one writes the
/// closed outcome. A delta without one keeps the last outcome.
pub(super) fn fill_walk_outcome<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_walk_outcome_seq() {
        walk_outcome_fields(scope, fill.obj, snap)
    } else if !fill.had {
        walk_outcome_defaults(scope, fill)
    } else {
        Ok(())
    }
}

fn walk_outcome_fields<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    set_num(
        scope,
        obj,
        "walk_outcome_seq",
        snap.walk_outcome_seq() as f64,
    )?;
    set_num(
        scope,
        obj,
        "walk_outcome_generation",
        snap.walk_outcome_generation() as f64,
    )?;
    set_bool(
        scope,
        obj,
        "walk_outcome_failed",
        snap.walk_outcome_failed(),
    )?;
    set_num(scope, obj, "walk_outcome_x", snap.walk_outcome_x() as f64)?;
    set_num(scope, obj, "walk_outcome_z", snap.walk_outcome_z() as f64)?;
    set_num(
        scope,
        obj,
        "walk_outcome_level",
        snap.walk_outcome_level() as f64,
    )?;
    set_num(
        scope,
        obj,
        "walk_outcome_radius",
        snap.walk_outcome_radius() as f64,
    )?;
    set_bool(
        scope,
        obj,
        "walk_outcome_allow_teleports",
        snap.walk_outcome_allow_teleports(),
    )?;
    let cancel_reason = match snap.walk_outcome_cancel_reason() {
        crate::wire::WalkCancelReason::None => "none",
        crate::wire::WalkCancelReason::UserInput => "user-input",
        _ => return Err("unknown walk outcome cancellation reason".to_string()),
    };
    set_str(scope, obj, "walk_outcome_cancel_reason", cancel_reason)?;
    set_num(
        scope,
        obj,
        "walk_outcome_request_id",
        snap.walk_outcome_request_id() as f64,
    )?;
    let carry = carry_array(scope, snap.walk_missing_carry())?;
    set(scope, obj, "walk_missing_carry", carry)
}

fn walk_outcome_defaults<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
) -> Result<(), String> {
    let obj = fill.obj;
    let zero = num(scope, 0.0);
    set(scope, obj, "walk_outcome_seq", zero)?;
    set(scope, obj, "walk_outcome_generation", zero)?;
    set(scope, obj, "walk_outcome_failed", fill.falsy)?;
    set(scope, obj, "walk_outcome_x", zero)?;
    set(scope, obj, "walk_outcome_z", zero)?;
    set(scope, obj, "walk_outcome_level", zero)?;
    set(scope, obj, "walk_outcome_radius", zero)?;
    set(scope, obj, "walk_outcome_allow_teleports", fill.falsy)?;
    set(scope, obj, "walk_outcome_request_id", zero)?;
    set(scope, obj, "walk_missing_carry", fill.empty_rows)?;
    let none = js_string(scope, "none")?;
    set(scope, obj, "walk_outcome_cancel_reason", none)
}

/// The route-inspect record: the current request first, then the previous one, then the
/// running, pending, accepted and refused ids. All of it is one carried record.
pub(super) fn fill_route_inspect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    route_current(scope, fill, snap)?;
    route_previous_head(scope, fill, snap)?;
    route_previous_tail(scope, fill, snap)?;
    route_ids(scope, fill, snap)?;
    route_refused(scope, fill, snap)
}

fn route_current<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    let present = snap.has_route_inspect_seq();
    put(
        scope,
        fill,
        "route_inspect_seq",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_seq() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_generation",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_generation() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_request_id",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_request_id() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_ok",
        present,
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.route_inspect_ok()).into()),
    )?;
    put(
        scope,
        fill,
        "route_inspect_reason",
        present,
        Absent::Text(""),
        |s| js_string(s, snap.route_inspect_reason().unwrap_or_default()),
    )
}

fn route_previous_head<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    let present = snap.has_route_inspect_seq();
    put(
        scope,
        fill,
        "route_inspect_bank_planned",
        present,
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.route_inspect_bank_planned()).into()),
    )?;
    put(
        scope,
        fill,
        "route_inspect_ticks",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_ticks())),
    )?;
    put(
        scope,
        fill,
        "route_inspect_hops",
        present,
        Absent::EmptyRows,
        |s| inspect_hop_array(s, snap.route_inspect_hops()),
    )?;
    put(
        scope,
        fill,
        "route_inspect_prev_seq",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_prev_seq() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_prev_generation",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_prev_generation() as f64)),
    )
}

fn route_previous_tail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    let present = snap.has_route_inspect_seq();
    put(
        scope,
        fill,
        "route_inspect_prev_request_id",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_prev_request_id() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_prev_ok",
        present,
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.route_inspect_prev_ok()).into()),
    )?;
    put(
        scope,
        fill,
        "route_inspect_prev_reason",
        present,
        Absent::Text(""),
        |s| js_string(s, snap.route_inspect_prev_reason().unwrap_or_default()),
    )?;
    put(
        scope,
        fill,
        "route_inspect_prev_bank_planned",
        present,
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.route_inspect_prev_bank_planned()).into()),
    )?;
    put(
        scope,
        fill,
        "route_inspect_prev_ticks",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_prev_ticks())),
    )
}

fn route_ids<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    let present = snap.has_route_inspect_seq();
    put(
        scope,
        fill,
        "route_inspect_prev_hops",
        present,
        Absent::EmptyRows,
        |s| inspect_hop_array(s, snap.route_inspect_prev_hops()),
    )?;
    put(
        scope,
        fill,
        "route_inspect_running_id",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_running_id() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_pending_id",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_pending_id() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_accepted_id",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_accepted_id() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_replaced_id",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_replaced_id() as f64)),
    )
}

fn route_refused<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    let present = snap.has_route_inspect_seq();
    put(
        scope,
        fill,
        "route_inspect_replaced_prev_id",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_replaced_prev_id() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_refused_id",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_refused_id() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_refused_id_2",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_refused_id_2() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_refused_id_3",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_refused_id_3() as f64)),
    )?;
    put(
        scope,
        fill,
        "route_inspect_unobserved",
        present,
        Absent::Num(0.0),
        |s| Ok(num(s, snap.route_inspect_unobserved() as f64)),
    )
}

/// The bank selection record: the bank the player's selection resolved to, or null.
pub(super) fn fill_bank_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if let Some(selection) = snap.bank_selection() {
        let value = if selection.kind == 0 {
            serde_json::Value::Null
        } else {
            serde_json::json!({
                "request_id": selection.request_id,
                "generation": selection.generation,
                "kind": match selection.kind {
                    1 => "near",
                    2 => "reachable",
                    3 => "fallback",
                    _ => "none",
                },
                "bank": crate::scene::bank_select::selected(selection.bank_index),
            })
        };
        let value =
            crate::materialize::value_v8::to_v8(scope, &value).map_err(|e| e.to_string())?;
        set(scope, fill.obj, "bank_selection", value)?;
    } else if !fill.had {
        set(scope, fill.obj, "bank_selection", fill.none)?;
    }
    Ok(())
}

/// The bank operation results: the count dialog, the withdraw-x and bank-op results.
pub(super) fn fill_bank_results<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "count_dialog_open",
        snap.has_count_dialog_open(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.count_dialog_open()).into()),
    )?;
    put(
        scope,
        fill,
        "withdraw_x_result_seq",
        snap.has_withdraw_x_result_seq(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.withdraw_x_result_seq() as f64)),
    )?;
    put(
        scope,
        fill,
        "withdraw_x_result",
        snap.has_withdraw_x_result(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.withdraw_x_result()).into()),
    )?;
    bank_op_results(scope, fill, snap)
}

/// The bank operation's sequence and result, then the bank note flags.
fn bank_op_results<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "bank_op_result_seq",
        snap.has_bank_op_result_seq(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.bank_op_result_seq() as f64)),
    )?;
    put(
        scope,
        fill,
        "bank_op_result",
        snap.has_bank_op_result(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.bank_op_result()).into()),
    )?;
    put(
        scope,
        fill,
        "bank_note_on",
        snap.has_bank_note_on(),
        Absent::Num(-1.0),
        |s| Ok(num(s, snap.bank_note_on() as f64)),
    )?;
    put(
        scope,
        fill,
        "bank_note_off",
        snap.has_bank_note_off(),
        Absent::Num(-1.0),
        |s| Ok(num(s, snap.bank_note_off() as f64)),
    )
}
