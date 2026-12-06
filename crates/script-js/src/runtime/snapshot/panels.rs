//! The panel fields: the camera, the trade and shop windows, the make panel, and the reach,
//! collision and attack flags.

use super::collision::{collision_object, reach_object, unavailable_collision, unavailable_reach};
use super::fields::*;
use super::rows::row_array;
use crate::materialize::js_values::js_string;

/// The camera's scene state and its orientation.
pub(super) fn fill_camera<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "scene_state",
        snap.has_scene_state(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.scene_state() as f64)),
    )?;
    put(
        scope,
        fill,
        "weight",
        snap.has_weight(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.weight() as f64)),
    )?;
    put(
        scope,
        fill,
        "combat_level",
        snap.has_combat_level(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.combat_level() as f64)),
    )?;
    put(
        scope,
        fill,
        "camera_yaw",
        snap.has_camera_yaw(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.camera_yaw() as f64)),
    )?;
    put(
        scope,
        fill,
        "camera_pitch",
        snap.has_camera_pitch(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.camera_pitch() as f64)),
    )
}

/// The run-teleport flag and the self slot.
pub(super) fn fill_teleports_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "teleports_enabled",
        snap.has_teleports_enabled(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.teleports_enabled()).into()),
    )?;
    put(
        scope,
        fill,
        "self_slot",
        snap.has_self_slot(),
        Absent::Num(0.0),
        |s| Ok(num(s, snap.self_slot() as f64)),
    )
}

/// The trade window's offer and confirm flags, its partner and its item rows.
pub(super) fn fill_trade<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "trade_offer_open",
        snap.has_trade_offer_open(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.trade_offer_open()).into()),
    )?;
    put(
        scope,
        fill,
        "trade_confirm_open",
        snap.has_trade_confirm_open(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.trade_confirm_open()).into()),
    )?;
    put(
        scope,
        fill,
        "trade_partner",
        snap.has_trade_partner(),
        Absent::Null,
        |s| match snap.trade_partner() {
            Some(name) => js_string(s, name),
            None => Ok(v8::null(s).into()),
        },
    )?;
    put(
        scope,
        fill,
        "trade_mine",
        snap.has_trade_mine(),
        Absent::EmptyRows,
        |s| row_array(s, snap.trade_mine()),
    )?;
    put(
        scope,
        fill,
        "trade_theirs",
        snap.has_trade_theirs(),
        Absent::EmptyRows,
        |s| row_array(s, snap.trade_theirs()),
    )
}

/// The trade window's side rows and accept and decline ids.
pub(super) fn fill_trade_tail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "trade_side",
        snap.has_trade_side(),
        Absent::EmptyRows,
        |s| row_array(s, snap.trade_side()),
    )?;
    put(
        scope,
        fill,
        "trade_accept_id",
        snap.has_trade_accept_id(),
        Absent::Num(-1.0),
        |s| Ok(num(s, snap.trade_accept_id() as f64)),
    )?;
    put(
        scope,
        fill,
        "trade_decline_id",
        snap.has_trade_decline_id(),
        Absent::Num(-1.0),
        |s| Ok(num(s, snap.trade_decline_id() as f64)),
    )
}

/// The shop window: its open flag, its stock and the player's own offers.
pub(super) fn fill_shop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "shop_open",
        snap.has_shop_open(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.shop_open()).into()),
    )?;
    put(
        scope,
        fill,
        "shop_stock",
        snap.has_shop_stock(),
        Absent::EmptyRows,
        |s| row_array(s, snap.shop_stock()),
    )?;
    put(
        scope,
        fill,
        "shop_player",
        snap.has_shop_player_available(),
        Absent::EmptyRows,
        |s| {
            if snap.shop_player_available() {
                row_array(s, snap.shop_player())
            } else {
                Ok(fill.empty_rows)
            }
        },
    )
}

/// The make panel: its availability and its make items, which are empty when unavailable.
pub(super) fn fill_main_make<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "main_make_available",
        snap.has_main_make_available(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.main_make_available()).into()),
    )?;
    put(
        scope,
        fill,
        "main_make_items",
        snap.has_main_make_available(),
        Absent::EmptyRows,
        |s| {
            if snap.main_make_available() {
                row_array(s, snap.main_make())
            } else {
                Ok(fill.empty_rows)
            }
        },
    )
}

/// The reach and collision planes, then the attack flag.
pub(super) fn fill_reach_collision<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fill: Fill<'s>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_reach() {
        let reach = reach_object(scope, snap.reach())?;
        set(scope, fill.obj, "reach", reach)?;
    } else if !fill.had {
        let reach = unavailable_reach(scope)?;
        set(scope, fill.obj, "reach", reach)?;
    }
    if snap.has_collision() {
        let collision = collision_object(scope, snap.collision())?;
        set(scope, fill.obj, "collision", collision)?;
    } else if !fill.had {
        let collision = unavailable_collision(scope)?;
        set(scope, fill.obj, "collision", collision)?;
    }
    put(
        scope,
        fill,
        "attacked_by_player",
        snap.has_attacked_by_player(),
        Absent::Falsy,
        |s| Ok(v8::Boolean::new(s, snap.attacked_by_player()).into()),
    )
}
