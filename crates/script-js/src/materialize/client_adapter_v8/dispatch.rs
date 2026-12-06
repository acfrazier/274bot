use super::super::{js_i32, js_to_string, v8_str, PENDING};
use super::interfaces::{
    read_button_modal, read_if_projection, read_trade_rows, read_world_coords, select_combat_mode,
};
use super::projection::read_projection_scene;
use super::values::{
    bool_property, bool_property_value, is_js_space, json_null, nullable_string_property,
    number_property, property,
};
use super::world::{
    chat, hint_tile, modal_id, npc_box, read_bank_camera, read_world_core, read_world_rows,
    self_face_entity, skill_names, skill_used, skill_used_mask, snapshot, stat, varp, walk_to_tile,
};

/// One ClientAdapter action decision. The posted snapshot decides whether the
/// action may be queued and what it carries; the shim only queues the typed
/// request this returns, or reports `false` for `null`.
pub fn action<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: v8::Local<'s, v8::Value>,
    arg0: v8::Local<'s, v8::Value>,
    arg1: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let method = js_to_string(scope, method)?;
    let snapshot = snapshot(scope)?;
    let facts = property(scope, snapshot, "client_adapter")?;
    match method.as_str() {
        // The trimmed text, once the client is attached.
        "sayPublic" => action_say_public(scope, arg0, facts),
        // The posted continue component, when there is one.
        "continueDialog" => {
            let component = property(scope, facts, "chat_continue_component_id")?;
            match js_i32(scope, component)? {
                Some(id) if id != -1 => Ok(v8::Integer::new(scope, id).into()),
                _ => Ok(json_null(scope)),
            }
        }
        // Whether any main or chat modal is open.
        "closeModal" => {
            let main = modal_id(scope, snapshot, "main_modal_id")?;
            let chat = modal_id(scope, snapshot, "chat_modal_id")?;
            Ok(v8::Boolean::new(scope, main != -1.0 || chat != -1.0).into())
        }
        // The world tile of a scene-local tile, when the scene is posted and
        // contains it.
        "walkTo" => walk_to_tile(scope, snapshot, arg0, arg1),
        // Whether a count dialog is open and the count is a non-negative i32.
        "answerCountDialog" => {
            let valid = matches!(js_i32(scope, arg0)?, Some(value) if value >= 0);
            let open = bool_property(scope, snapshot, "count_dialog_open")?;
            Ok(v8::Boolean::new(scope, valid && open).into())
        }
        // The combat-tab button that selects the style, once the tab is posted.
        "selectCombatMode" => select_combat_mode(scope, snapshot, facts, arg0),
        other => Err(format!("unsupported ClientAdapter action: {other}")),
    }
}

/// The trimmed public-chat text, or `null` when empty or the client is not
/// attached.
fn action_say_public<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let text = text
        .to_string(scope)
        .ok_or_else(|| PENDING.to_string())?
        .to_rust_string_lossy(scope);
    let text = text.trim_matches(is_js_space);
    if text.is_empty() || !bool_property(scope, facts, "attached")? {
        return Ok(json_null(scope));
    }
    v8_str(scope, text)
}

/// One ClientAdapter reader call. The reader name decides which posted fact
/// (or computed view) the shim receives; unknown readers are `not impl`.
pub fn read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let method = js_to_string(scope, method)?;
    if let Some(result) = read_skills(scope, method.as_str(), args[0])? {
        return Ok(result);
    }
    let snapshot = snapshot(scope)?;
    let facts = property(scope, snapshot, "client_adapter")?;
    if let Some(result) = read_world_group(scope, method.as_str(), snapshot, facts, args)? {
        return Ok(result);
    }
    if let Some(result) = read_trade_group(scope, method.as_str(), snapshot, facts, args)? {
        return Ok(result);
    }
    if let Some(result) = read_interface_group(scope, method.as_str(), snapshot, facts, args)? {
        return Ok(result);
    }
    if let Some(result) = read_projection_group(scope, method.as_str(), snapshot, facts, args)? {
        return Ok(result);
    }
    Err(format!("not impl: reader.{method}"))
}

/// The skill readers, answered before the snapshot is posted: they read the
/// process-wide skill tables, not the isolate's snapshot.
fn read_skills<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    arg0: v8::Local<'s, v8::Value>,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "skillCount" => Some(v8::Integer::new(scope, api::snapshot::stat_count() as i32).into()),
        "skillUsed" => Some(skill_used(scope, arg0)?),
        "skillNames" => Some(skill_names(scope)?),
        "skillUsedMask" => Some(skill_used_mask(scope)?),
        _ => None,
    };
    Ok(result)
}

/// The world reader groups, tried in the original reader order.
fn read_world_group<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    if let Some(result) = read_world_core(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    if let Some(result) = read_world_rows(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    if let Some(result) = read_player_facts(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    if let Some(result) = read_player_stats(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    if let Some(result) = read_bank_camera(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    Ok(None)
}

/// The trade reader groups, tried in the original reader order.
fn read_trade_group<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    if let Some(result) = read_trade_rows(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    if let Some(result) = read_button_modal(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    Ok(None)
}

/// The interface reader groups, tried in the original reader order.
fn read_interface_group<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    if let Some(result) = read_world_coords(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    if let Some(result) = read_if_projection(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    Ok(None)
}

/// The projection reader group.
fn read_projection_group<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    if let Some(result) = read_projection_scene(scope, method, snapshot, facts, args)? {
        return Ok(Some(result));
    }
    Ok(None)
}

/// The posted player facts: side tab, name, combat level, chat, hint tile,
/// npc box, retaliate controls and combat state.
fn read_player_facts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "activeSideTab" => Some(number_property(scope, snapshot, "side_tab", -1)?),
        "localPlayerName" => Some(nullable_string_property(scope, snapshot, "my_name")?),
        "combatLevel" => Some(combat_level(scope, snapshot)?),
        "selfChat" => Some(nullable_string_property(scope, snapshot, "self_chat")?),
        "hintTile" => Some(hint_tile(scope, snapshot, facts)?),
        "npcBox" => Some(npc_box(scope, snapshot, args[0])?),
        "retaliateControls" => Some(property(scope, snapshot, "retaliate_controls")?),
        "inCombat" => Some(bool_property_value(scope, snapshot, "in_combat")?),
        "selfAnim" => Some(number_property(scope, snapshot, "self_anim", -1)?),
        _ => None,
    };
    Ok(result)
}

/// The posted self-entity facts: face target, run energy, varps, stats,
/// weight, chat lines and the posted counts.
fn read_player_stats<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let result = match method {
        "selfFaceEntity" => Some(self_face_entity(scope, snapshot)?),
        "energy" => Some(number_property(scope, snapshot, "run_energy", 0)?),
        "varp" => Some(varp(scope, snapshot, args[0])?),
        "stat" => Some(stat(scope, snapshot, args[0])?),
        "statsReady" => Some(bool_property_value(scope, snapshot, "stats_ready")?),
        "weight" => Some(number_property(scope, snapshot, "weight", 0)?),
        "chat" => Some(chat(scope, snapshot, args[0])?),
        "playerCount" => Some(number_property(scope, facts, "player_count", 0)?),
        "npcCount" => Some(number_property(scope, facts, "npc_count", 0)?),
        _ => None,
    };
    Ok(result)
}

/// The combat level, 0 until the client is in game.
fn combat_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    if !bool_property(scope, snapshot, "ingame")? {
        return Ok(v8::Integer::new(scope, 0).into());
    }
    number_property(scope, snapshot, "combat_level", 0)
}
