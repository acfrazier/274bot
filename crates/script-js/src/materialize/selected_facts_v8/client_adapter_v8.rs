use super::{js_i32, js_to_string, object_i32, set_key, v8_str, PENDING};
use crate::runtime::v8_runtime::Runtime;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
mod combat;
mod modals;
mod values;
mod widgets;
mod world;
use self::combat::*;
use self::modals::*;
pub(crate) use self::values::new_object;
use self::values::*;
pub(crate) use self::widgets::posted_quest_rows;
use self::widgets::*;
use self::world::*;

#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum ClientAdapterObjectShape {
    ItemRow,
    Modals,
    ChatOption,
    Tile,
    Point,
    Stat,
    ChatLine,
    RunControls,
    MapBuildBase,
    LocalTile,
    SelectButtonLabel,
    ModalButton,
    TradeConfirmOffers,
    DuelOffers,
    QuestStatus,
    MakeProduct,
    MakeButton,
    ModalCloseState,
    ModalCloseObservation,
    ItemIconPixels,
    // Posted-snapshot objects (`runtime/snapshot.rs`): built from these templates so every row
    // is born with fast properties.
    SnapshotFacts,
    SnapshotModalTexts,
    SnapshotWidgetRow,
    SnapshotProjectionScene,
    SnapshotProjectionLoc,
}

const OBJECT_SHAPE_FIELDS: &[&[&str]] = &[
    &["slot", "id", "name", "count", "ops", "comId"],
    &["main", "chat", "side"],
    &["text", "comId"],
    &["x", "z", "level"],
    &["x", "y"],
    &["name", "effective", "base", "xp"],
    &["type", "username", "text"],
    &["onComId", "offComId"],
    &["x", "z"],
    &["lx", "lz"],
    &["mode", "label"],
    &["comId", "label", "menu", "hidden", "pause"],
    &["mine", "theirs"],
    &["ready", "mine", "theirs"],
    &["comId", "name", "colour"],
    &["obj", "name", "buttons"],
    &["qty", "comId"],
    &["session_generation", "token"],
    &["session", "generation"],
    &["width", "height", "data"],
    &[
        "attached",
        "map_build_base",
        "server_tile",
        "hint_tile_level",
        "bank_com_id",
        "chat_continue_component_id",
        "chat_modal_texts",
        "widgets",
        "player_count",
        "npc_count",
        "run_on_com_id",
        "run_off_com_id",
        "login_message",
        "menu_entries",
        "last_walk_path_local",
        "session_generation",
        "modal_close_generation",
        "projection_scene",
    ],
    &["root", "texts"],
    &[
        "component_id",
        "root_component_id",
        "parent_id",
        "type_",
        "button_type",
        "client_code",
        "x",
        "y",
        "width",
        "height",
        "model_type",
        "model_id",
        "script_opcode",
        "script_varp",
        "script_value",
        "colour",
        "hidden",
        "inventory_ready",
        "text",
        "alternate_text",
        "button_text",
        "target_base",
        "items",
    ],
    &[
        "level",
        "camera_x",
        "camera_y",
        "camera_z",
        "sin_pitch",
        "cos_pitch",
        "sin_yaw",
        "cos_yaw",
        "heights",
        "heights_above",
        "link_below",
        "locs",
    ],
    &[
        "id",
        "name",
        "rank",
        "level",
        "min_tile_x",
        "max_tile_x",
        "min_tile_z",
        "max_tile_z",
        "scene_x",
        "scene_z",
        "half_width",
        "half_length",
        "top_height",
    ],
];

struct ClientAdapterObjectShapes {
    templates: Vec<v8::Global<v8::ObjectTemplate>>,
}

pub(super) fn install(runtime: &mut Runtime) -> Result<(), String> {
    let shapes = {
        crate::runtime::v8_runtime::scope!(scope, runtime);
        let templates = OBJECT_SHAPE_FIELDS
            .iter()
            .map(|fields| object_template(scope, fields))
            .collect::<Result<Vec<_>, _>>()?;
        Rc::new(RefCell::new(ClientAdapterObjectShapes { templates }))
    };
    if runtime.isolate().set_slot(shapes) {
        Ok(())
    } else {
        Err("ClientAdapter object shape cache already installed".to_string())
    }
}

fn object_template(
    scope: &mut v8::PinScope,
    fields: &[&str],
) -> Result<v8::Global<v8::ObjectTemplate>, String> {
    let template = v8::ObjectTemplate::new(scope);
    let placeholder: v8::Local<v8::Data> = v8::undefined(scope).into();
    for field in fields {
        let key =
            v8::String::new_from_utf8(scope, field.as_bytes(), v8::NewStringType::Internalized)
                .ok_or_else(|| format!("ClientAdapter object shape key `{field}`"))?;
        template.set(key.into(), placeholder);
    }
    Ok(v8::Global::new(scope, template))
}

/// One ClientAdapter action decision. The posted snapshot decides whether the
/// action may be queued and what it carries; the shim only queues the typed
/// request this returns, or reports `false` for `null`.
pub(super) fn action<'s>(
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
        "sayPublic" => say_public(scope, facts, arg0),
        // The posted continue component, when there is one.
        "continueDialog" => continue_dialog(scope, facts),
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

/// The trimmed `sayPublic` text, or `null` when it is empty or the client is detached.
fn say_public<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
    text: v8::Local<'s, v8::Value>,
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

/// The posted continue component id, or `null` when there is none.
fn continue_dialog<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let component = property(scope, facts, "chat_continue_component_id")?;
    match js_i32(scope, component)? {
        Some(id) if id != -1 => Ok(v8::Integer::new(scope, id).into()),
        _ => Ok(json_null(scope)),
    }
}

/// A `ClientAdapter` reader's value. Skill readers answer first; the rest read the snapshot
/// and its client-adapter facts, grouped by the reader's domain.
#[derive(Clone, Copy)]
struct ReadFrame<'s> {
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
}

pub(super) fn read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: v8::Local<'s, v8::Value>,
    args: [v8::Local<'s, v8::Value>; 5],
) -> Result<v8::Local<'s, v8::Value>, String> {
    let method = js_to_string(scope, method)?;
    if let Some(value) = read_skill(scope, method.as_str(), args[0])? {
        return Ok(value);
    }
    let snapshot = snapshot(scope)?;
    let facts = property(scope, snapshot, "client_adapter")?;
    let frame = ReadFrame {
        snapshot,
        facts,
        args,
    };
    if let Some(value) = read_frame(scope, frame, method.as_str())? {
        return Ok(value);
    }
    Err(format!("not impl: reader.{method}"))
}

/// The first reader group that reads `method`, in the reader's domain order.
fn read_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    if let Some(value) = read_frame_first(scope, frame, method)? {
        return Ok(Some(value));
    }
    read_frame_second(scope, frame, method)
}

fn read_frame_first<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    if let Some(value) = read_world(scope, frame, method)? {
        return Ok(Some(value));
    }
    if let Some(value) = read_actors(scope, frame, method)? {
        return Ok(Some(value));
    }
    if let Some(value) = read_chat(scope, frame, method)? {
        return Ok(Some(value));
    }
    if let Some(value) = read_combat(scope, frame, method)? {
        return Ok(Some(value));
    }
    read_camera_bank(scope, frame, method)
}

fn read_frame_second<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    if let Some(value) = read_walk_projection(scope, frame, method)? {
        return Ok(Some(value));
    }
    if let Some(value) = read_text_trade(scope, frame, method)? {
        return Ok(Some(value));
    }
    if let Some(value) = read_trade_buttons(scope, frame, method)? {
        return Ok(Some(value));
    }
    if let Some(value) = read_widgets(scope, frame, method)? {
        return Ok(Some(value));
    }
    read_misc(scope, frame, method)
}

fn read_skill<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    arg0: v8::Local<'s, v8::Value>,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    Ok(Some(match method {
        "skillCount" => v8::Integer::new(scope, api::snapshot::stat_count() as i32).into(),
        "skillUsed" => skill_used(scope, arg0)?,
        "skillNames" => skill_names(scope)?,
        "skillUsedMask" => skill_used_mask(scope)?,
        _ => return Ok(None),
    }))
}

/// The bank's item rows while the bank is open (its component id is posted), else an empty list.
fn bank_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: v8::Local<'s, v8::Value>,
    facts: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let component = object_i32(scope, facts, "bank_com_id")?.unwrap_or(-1);
    if component >= 0 {
        item_rows_property(scope, snapshot, "bank")
    } else {
        Ok(empty_array(scope).into())
    }
}

fn read_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot, facts, ..
    } = frame;
    Ok(Some(match method {
        "worldTile" => world_tile(scope, snapshot)?,
        "serverTile" => property(scope, facts, "server_tile")?,
        "selfSlot" => number_property(scope, snapshot, "self_slot", -1)?,
        "inventorySize" => number_property(scope, snapshot, "inv_size", 0)?,
        "inventory" => item_rows_property(scope, snapshot, "inv")?,
        "bankSideItems" => item_rows_property(scope, snapshot, "bank_side")?,
        "bankItems" => bank_contents(scope, snapshot, facts)?,
        "sceneState" => number_property(scope, snapshot, "scene_state", 0)?,
        "ingame" => bool_property_value(scope, snapshot, "ingame")?,
        _ => return Ok(None),
    }))
}

fn read_actors<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot, facts, ..
    } = frame;
    Ok(Some(match method {
        "npcs" => property(scope, snapshot, "npcs")?,
        "locs" => property(scope, snapshot, "locs")?,
        "players" => property(scope, snapshot, "players")?,
        "groundItems" => property(scope, snapshot, "ground")?,
        "equipment" => item_rows_property(scope, snapshot, "equipment")?,
        "playerCount" => number_property(scope, facts, "player_count", 0)?,
        "npcCount" => number_property(scope, facts, "npc_count", 0)?,
        "weight" => number_property(scope, snapshot, "weight", 0)?,
        "energy" => number_property(scope, snapshot, "run_energy", 0)?,
        _ => return Ok(None),
    }))
}

fn read_chat<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot, facts, ..
    } = frame;
    Ok(Some(match method {
        "modals" => modals(scope, snapshot)?,
        "chatContinueComId" => number_property(scope, facts, "chat_continue_component_id", -1)?,
        "chatOptions" => chat_options(scope, snapshot)?,
        "chatModalTexts" => modal_texts(
            scope,
            facts,
            "chat_modal_texts",
            Some((snapshot, "chat_modal_id")),
        )?,
        "activeSideTab" => number_property(scope, snapshot, "side_tab", -1)?,
        "localPlayerName" => nullable_string_property(scope, snapshot, "my_name")?,
        "combatLevel" => combat_level(scope, snapshot)?,
        "selfChat" => nullable_string_property(scope, snapshot, "self_chat")?,
        "hintTile" => hint_tile(scope, snapshot, facts)?,
        _ => return Ok(None),
    }))
}

fn read_combat<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot,
        args: [arg0, ..],
        ..
    } = frame;
    Ok(Some(match method {
        "npcBox" => npc_box(scope, snapshot, arg0)?,
        "retaliateControls" => property(scope, snapshot, "retaliate_controls")?,
        "inCombat" => bool_property_value(scope, snapshot, "in_combat")?,
        "selfAnim" => number_property(scope, snapshot, "self_anim", -1)?,
        "selfFaceEntity" => self_face_entity(scope, snapshot)?,
        "varp" => varp(scope, snapshot, arg0)?,
        "stat" => stat(scope, snapshot, arg0)?,
        "statsReady" => bool_property_value(scope, snapshot, "stats_ready")?,
        "chat" => chat(scope, snapshot, arg0)?,
        _ => return Ok(None),
    }))
}

fn read_camera_bank<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot, facts, ..
    } = frame;
    Ok(Some(match method {
        "cameraYaw" => camera_yaw(scope, snapshot)?,
        "cameraPitch" => number_property(scope, snapshot, "camera_pitch", 128)?,
        "takingDamage" => bool_property_value(scope, snapshot, "taking_damage")?,
        "inventorySnapshotReady" => bool_property_value(scope, snapshot, "inv_ready")?,
        "bankComId" => number_property(scope, facts, "bank_com_id", -1)?,
        "bankSnapshotReady" => bank_snapshot_ready(scope, snapshot, facts)?,
        "bankSideSnapshotReady" => bank_side_snapshot_ready(scope, snapshot)?,
        "bankSnapshotGeneration" => bank_snapshot_generation(scope, snapshot, facts)?,
        "runControls" => run_controls(scope, facts)?,
        _ => return Ok(None),
    }))
}

fn read_walk_projection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot,
        facts,
        args: [arg0, arg1, arg2, arg3, arg4],
    } = frame;
    Ok(Some(match method {
        "toWorld" => to_world(scope, snapshot, facts, arg0, arg1)?,
        "toLocal" => to_local(scope, snapshot, facts, arg0, arg1)?,
        "collisionFlags" => collision_flags(scope, snapshot, facts, arg0, arg1)?,
        "lastWalkPathWorld" => last_walk_path_world(scope, facts, snapshot)?,
        "mapBuildBase" => map_build_base(scope, facts)?,
        "overlayPosWorld" => {
            request_projection(scope)?;
            overlay_pos_world(scope, facts, [arg0, arg1, arg2, arg3, arg4], false)?
        }
        "projectAreaGameWorld" => {
            request_projection(scope)?;
            overlay_pos_world(scope, facts, [arg0, arg1, arg2, arg3, arg4], true)?
        }
        "locBox" => {
            request_projection(scope)?;
            loc_box(scope, snapshot, facts, arg0, arg1)?
        }
        "itemIconPixels" => item_icon_pixels(scope, facts, arg0)?,
        _ => return Ok(None),
    }))
}

fn read_text_trade<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot,
        facts,
        args: [arg0, ..],
    } = frame;
    Ok(Some(match method {
        "loginMessage" => string_property(scope, facts, "login_message")?,
        "menuEntries" => string_array_property(scope, facts, "menu_entries")?,
        "shopInv" => shop_inventory(scope, facts, arg0)?,
        "puzzleBoardComId" => puzzle_board_field(scope, snapshot, "component_id", -1)?,
        "puzzleBoard" => puzzle_board_items(scope, snapshot)?,
        "puzzleBoardSize" => puzzle_board_field(scope, snapshot, "size", 0)?,
        "duelOffers" => duel_offers(scope, snapshot, facts)?,
        "tradeOfferOpen" => bool_property_value(scope, snapshot, "trade_offer_open")?,
        "tradeConfirmOpen" => bool_property_value(scope, snapshot, "trade_confirm_open")?,
        _ => return Ok(None),
    }))
}

fn read_trade_buttons<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot,
        facts,
        args: [arg0, ..],
    } = frame;
    Ok(Some(match method {
        "tradeMyOffer" => item_rows_property(scope, snapshot, "trade_mine")?,
        "tradeTheirOffer" => item_rows_property(scope, snapshot, "trade_theirs")?,
        "tradeSidePack" => item_rows_property(scope, snapshot, "trade_side")?,
        "tradePartner" => nullable_string_property(scope, snapshot, "trade_partner")?,
        "tradeConfirmOffers" => trade_confirm_offers(scope, facts)?,
        "tradeConfirmReady" => trade_confirm_ready(scope, facts)?,
        "closeButtonComId" => close_button(scope, facts, arg0)?,
        "mainModalTexts" => modal_texts(
            scope,
            snapshot,
            "main_modal_texts",
            Some((snapshot, "main_modal_id")),
        )?,
        "ifModelObjId" => if_model_obj_id(scope, facts, arg0)?,
        _ => return Ok(None),
    }))
}

fn read_widgets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot,
        facts,
        args: [arg0, arg1, arg2, _, _],
    } = frame;
    Ok(Some(match method {
        "modalButtons" => modal_buttons(scope, facts, arg0)?,
        "buttonByText" => button_by_text(scope, facts, arg0, arg1)?,
        "targetButtonByBase" => target_button_by_base(scope, facts, arg0, arg1)?,
        "selectButtonByVarp" => select_button_by_varp(scope, snapshot, facts, arg0, arg1, arg2)?,
        "selectButtonLabelsByVarp" => {
            select_button_labels_by_varp(scope, snapshot, facts, arg0, arg1)?
        }
        "mainModalButtonNearText" => main_modal_button_near_text(scope, snapshot, facts, arg0)?,
        "mainSkillMultiItems" => main_skill_multi_items(scope, snapshot)?,
        "questStatuses" => quest_statuses(scope, snapshot, facts)?,
        "sideTabInterface" => side_tab_interface(scope, snapshot, arg0)?,
        _ => return Ok(None),
    }))
}

fn read_misc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    frame: ReadFrame<'s>,
    method: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, String> {
    let ReadFrame {
        snapshot,
        facts,
        args: [arg0, ..],
    } = frame;
    Ok(Some(match method {
        "combatStyleLabels" => combat_style_labels(scope, snapshot, facts)?,
        "attached" => bool_property_value(scope, facts, "attached")?,
        "modalCloseObservation" => modal_close_observation(scope, snapshot, facts)?,
        "ifText" => if_text(scope, snapshot, arg0)?,
        "countDialogOpen" => bool_property_value(scope, snapshot, "count_dialog_open")?,
        "makeProducts" => make_products(scope, snapshot)?,
        _ => return Ok(None),
    }))
}
