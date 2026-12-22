//! The panel fields: the camera, the trade and shop windows, the make panel, and the reach,
//! collision and attack flags.

use super::collision::{collision_object, reach_object, unavailable_collision, unavailable_reach};
use super::fields::*;
use super::rows::row_array;
use crate::js_engine::Scope;
use crate::materialize::js_values::js_string;

/// The camera's scene state and its orientation.
pub(super) fn fill_camera<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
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
pub(super) fn fill_teleports_slot<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "teleports_enabled",
        snap.has_teleports_enabled(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.teleports_enabled())),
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
pub(super) fn fill_trade<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "trade_offer_open",
        snap.has_trade_offer_open(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.trade_offer_open())),
    )?;
    put(
        scope,
        fill,
        "trade_confirm_open",
        snap.has_trade_confirm_open(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.trade_confirm_open())),
    )?;
    put(
        scope,
        fill,
        "trade_partner",
        snap.has_trade_partner(),
        Absent::Null,
        |s| match snap.trade_partner() {
            Some(name) => js_string(s, name),
            None => Ok(s.null()),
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
pub(super) fn fill_trade_tail<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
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
pub(super) fn fill_shop<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "shop_open",
        snap.has_shop_open(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.shop_open())),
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
                Ok(fill.empty_rows.clone())
            }
        },
    )
}

/// The make panel: its availability and its make items, which are empty when unavailable.
pub(super) fn fill_main_make<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    put(
        scope,
        fill,
        "main_make_available",
        snap.has_main_make_available(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.main_make_available())),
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
                Ok(fill.empty_rows.clone())
            }
        },
    )
}

/// The reach and collision planes, then the attack flag.
pub(super) fn fill_reach_collision<'js>(
    scope: &Scope<'js>,
    fill: &Fill<'js>,
    snap: &crate::wire::Snapshot<'_>,
) -> Result<(), String> {
    if snap.has_reach() {
        set(
            scope,
            &fill.obj,
            "reach",
            reach_object(scope, snap.reach())?,
        )?;
    } else if !fill.had {
        set(scope, &fill.obj, "reach", unavailable_reach(scope)?)?;
    }
    if snap.has_collision() {
        set(
            scope,
            &fill.obj,
            "collision",
            collision_object(scope, snap.collision())?,
        )?;
    } else if !fill.had {
        set(scope, &fill.obj, "collision", unavailable_collision(scope)?)?;
    }
    put(
        scope,
        fill,
        "attacked_by_player",
        snap.has_attacked_by_player(),
        Absent::Falsy,
        |s| Ok(s.bool(snap.attacked_by_player())),
    )
}
