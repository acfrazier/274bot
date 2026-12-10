//! Combat, spell, and prayer-facing reads the shims ask Rust for.

use super::super::{
    facing_player, interface_style, posted_spell_button_com, resolve_combat_style,
    resolve_combat_style_modes, retaliate_on_from_varp, PLAYER_FACE_BASE,
};
use super::{number, payload, reply, selected, text, Args};
use crate::materialize::callback_v8;
use serde::Serialize;
use serde_json::Value;

pub(super) fn spell_button_com<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let spell = text(scope, &args, 0);
    rv.set_int32(selected(scope).map_or(-1, |data| data.spell_button_com(&spell)));
}

pub(super) fn spell_button_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let spell = text(scope, &args, 0);
    rv.set_int32(posted_spell_button_com(&spell, selected(scope).as_deref()));
}

pub(super) fn combat_style_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    let style = text(scope, &args, 0);
    reply(scope, rv, &resolve_combat_style(&style));
}

pub(super) fn retaliate_on<'s>(
    _: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(retaliate_on_from_varp(number(args.get(0))));
}

pub(super) fn player_face_base<'s>(
    _: &mut v8::PinScope<'s, '_>,
    _: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(PLAYER_FACE_BASE);
}

pub(super) fn facing<'s>(_: &mut v8::PinScope<'s, '_>, args: Args<'s>, mut rv: v8::ReturnValue) {
    rv.set_bool(facing_player(number(args.get(0))));
}

pub(super) fn player_tile_ready<'s>(
    _: &mut v8::PinScope<'s, '_>,
    _: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(crate::scene::observed::with(|scene| {
        let obs = scene.since_login();
        obs.ingame() == Some(true) && obs.here().is_some()
    }));
}

pub(super) fn has_entrana_restricted_gear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(data) = selected(scope) else {
        let error = callback_v8::not_impl(scope, "hasEntranaRestrictedGear: selected game data");
        callback_v8::finish(scope, rv, Err(error));
        return;
    };
    let restricted = crate::scene::observed::with(|scene| {
        let obs = scene.since_login();
        for (items, pack) in [(obs.inv(), true), (obs.equipment(), false)] {
            for item in items.into_iter().flatten() {
                if item.count > 0
                    && script::clue::entrana::restricted_item(Some(&data), item.id, pack)
                {
                    return true;
                }
            }
        }
        false
    });
    rv.set_bool(restricted);
}

pub(super) fn parse_interface_combat_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    let label = text(scope, &args, 0);
    reply(scope, rv, &interface_style(&label));
}

pub(super) fn combat_style_modes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
) {
    let style = text(scope, &args, 0);
    let Some(offered_modes) = payload(scope, args.get(1)) else {
        return;
    };
    let levels = if style == "minimum" && !args.get(2).is_null_or_undefined() {
        match crate::materialize::combat_style_v8::melee_levels(scope, args.get(2)) {
            Ok(levels) => Some(levels),
            Err(error) => return callback_v8::finish(scope, rv, Err(error)),
        }
    } else {
        None
    };
    reply(
        scope,
        rv,
        &resolve_combat_style_modes(&style, &offered_modes, levels),
    );
}

#[derive(Serialize)]
struct RuneCost<'a> {
    rune: &'a str,
    count: i32,
}

pub(super) fn runes_per_cast<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    mut rv: v8::ReturnValue,
) {
    let spell = text(scope, &args, 0);
    let Some(wielded) = payload(scope, args.get(1)) else {
        return;
    };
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
            reply(scope, rv, &costs);
        }
        None => rv.set_null(),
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
