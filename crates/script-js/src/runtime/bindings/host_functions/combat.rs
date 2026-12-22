//! Combat, spell, and prayer-facing reads the shims ask Rust for.

use super::super::{
    facing_player, interface_style, posted_spell_button_com, resolve_combat_style,
    resolve_combat_style_modes, retaliate_on_from_varp, PLAYER_FACE_BASE,
};
use super::{number, payload, reply, selected, text, Args};
use crate::js_engine::{JsResult, Scope, Val};
use crate::materialize::callback_v8;
use serde::Serialize;
use serde_json::Value;

pub(super) fn spell_button_com<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let spell = text(scope, &args, 0);
    Ok(scope.int(selected(scope).map_or(-1, |data| data.spell_button_com(&spell))))
}

pub(super) fn spell_button_row<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let spell = text(scope, &args, 0);
    Ok(scope.int(posted_spell_button_com(&spell, selected(scope).as_deref())))
}

pub(super) fn combat_style_row<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let style = text(scope, &args, 0);
    reply(scope, &resolve_combat_style(&style))
}

pub(super) fn retaliate_on<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    Ok(scope.bool(retaliate_on_from_varp(number(&args.get(scope, 0)))))
}

pub(super) fn player_face_base<'js>(
    scope: &mut Scope<'js>,
    _: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    Ok(scope.int(PLAYER_FACE_BASE))
}

pub(super) fn facing<'js>(scope: &mut Scope<'js>, args: Args<'js>) -> JsResult<'js, Val<'js>> {
    Ok(scope.bool(facing_player(number(&args.get(scope, 0)))))
}

pub(super) fn player_tile_ready<'js>(
    scope: &mut Scope<'js>,
    _: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    Ok(scope.bool(crate::scene::observed::with(|scene| {
        let obs = scene.since_login();
        obs.ingame() == Some(true) && obs.here().is_some()
    })))
}

pub(super) fn has_entrana_restricted_gear<'js>(
    scope: &mut Scope<'js>,
    _: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let Some(data) = selected(scope) else {
        return Err(callback_v8::not_impl(
            scope,
            "hasEntranaRestrictedGear: selected game data",
        ));
    };
    let restricted = crate::scene::observed::with(|scene| {
        let obs = scene.since_login();
        for (items, pack) in [(obs.inv(), true), (obs.equipment(), false)] {
            for item in items.into_iter().flatten() {
                if item.count > 0
                    && crate::clue::entrana::restricted_item(Some(&data), item.id, pack)
                {
                    return true;
                }
            }
        }
        false
    });
    Ok(scope.bool(restricted))
}

pub(super) fn parse_interface_combat_style<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let label = text(scope, &args, 0);
    reply(scope, &interface_style(&label))
}

pub(super) fn combat_style_modes<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let style = text(scope, &args, 0);
    let offered_modes = payload(scope, args.get(scope, 1))?;
    let level_value = args.get(scope, 2);
    let levels = if style == "minimum" && !level_value.is_null_or_undefined() {
        Some(crate::materialize::combat_style_v8::melee_levels(
            scope,
            level_value,
        )?)
    } else {
        None
    };
    reply(
        scope,
        &resolve_combat_style_modes(&style, &offered_modes, levels),
    )
}

#[derive(Serialize)]
struct RuneCost<'a> {
    rune: &'a str,
    count: i32,
}

pub(super) fn runes_per_cast<'js>(
    scope: &mut Scope<'js>,
    args: Args<'js>,
) -> JsResult<'js, Val<'js>> {
    let spell = text(scope, &args, 0);
    let wielded = payload(scope, args.get(scope, 1))?;
    let wielded = wielded_names(&wielded);
    let costs = selected(scope).and_then(|data| data.runes_per_cast(&spell, &wielded));
    match costs {
        Some(costs) => {
            let costs: Vec<RuneCost> = costs
                .iter()
                .map(|cost| RuneCost {
                    rune: &cost.rune,
                    count: cost.count,
                })
                .collect();
            reply(scope, &costs)
        }
        None => Ok(scope.null()),
    }
}

/// The string entries of a wielded-items array; an empty list when it is not one.
fn wielded_names(wielded: &Value) -> Vec<String> {
    let Some(rows) = wielded.as_array() else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| row.as_str().map(str::to_string))
        .collect()
}
