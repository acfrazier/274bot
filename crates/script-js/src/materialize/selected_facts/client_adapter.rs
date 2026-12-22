use super::{cb, fail, js_i32, js_to_string, object_i32, set_key};
use crate::js_engine::{Arr, JsResult, Obj, Scope, Val};
use std::collections::HashMap;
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

/// One ClientAdapter action decision. The posted snapshot decides whether the
/// action may be queued and what it carries; the shim only queues the typed
/// request this returns, or reports `false` for `null`.
pub(super) fn action<'js>(
    scope: &Scope<'js>,
    method: &Val<'js>,
    args: [Val<'js>; 5],
) -> JsResult<'js, Val<'js>> {
    let [arg0, arg1, arg2, arg3, arg4] = args;
    let method = js_to_string(scope, method)?;
    let snapshot = snapshot(scope)?;
    let facts = property(scope, &snapshot, "client_adapter")?;
    match method.as_str() {
        "sayPublic" => say_public(scope, &facts, &arg0),
        "continueDialog" => continue_dialog(scope, &facts),
        "closeModal" => {
            let main = modal_id(scope, &snapshot, "main_modal_id")?;
            let chat = modal_id(scope, &snapshot, "chat_modal_id")?;
            Ok(scope.bool(main != -1.0 || chat != -1.0))
        }
        "flushOut" => {
            let attached = bool_property(scope, &facts, "attached")?;
            Ok(scope.bool(attached))
        }
        "woodcutBatchRaw" => woodcut_batch_raw(scope, &facts, &[arg0, arg1, arg2, arg3, arg4]),
        "walkTo" => walk_to_tile(scope, &snapshot, &arg0, &arg1),
        "answerCountDialog" => {
            let valid = matches!(js_i32(&arg0), Some(value) if value >= 0);
            let open = bool_property(scope, &snapshot, "count_dialog_open")?;
            Ok(scope.bool(valid && open))
        }
        "selectCombatMode" => select_combat_mode(scope, &snapshot, &facts, &arg0),
        other => Err(fail(
            scope,
            &format!("unsupported ClientAdapter action: {other}"),
        )),
    }
}

/// The trimmed `sayPublic` text, or `null` when it is empty or the client is detached.
fn say_public<'js>(
    scope: &Scope<'js>,
    facts: &Val<'js>,
    text: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let text = js_to_string(scope, text)?;
    let text = text.trim_matches(is_js_space);
    if text.is_empty() || !bool_property(scope, facts, "attached")? {
        return Ok(scope.null());
    }
    scope.string(text)
}

/// The posted continue component id, or `null` when there is none.
fn continue_dialog<'js>(scope: &Scope<'js>, facts: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let component = property(scope, facts, "chat_continue_component_id")?;
    match js_i32(&component) {
        Some(id) if id != -1 => Ok(scope.int(id)),
        _ => Ok(scope.null()),
    }
}

/// A `ClientAdapter` reader's value. Skill readers answer first; the rest read the snapshot
/// and its client-adapter facts, grouped by the reader's domain.
struct ReadFrame<'js> {
    snapshot: Val<'js>,
    facts: Val<'js>,
    args: [Val<'js>; 5],
}

pub(super) fn read<'js>(
    scope: &Scope<'js>,
    method: &Val<'js>,
    args: [Val<'js>; 5],
) -> JsResult<'js, Val<'js>> {
    let method = js_to_string(scope, method)?;
    if let Some(value) = read_skill(scope, method.as_str(), &args[0])? {
        return Ok(value);
    }
    let snapshot = snapshot(scope)?;
    let facts = property(scope, &snapshot, "client_adapter")?;
    let frame = ReadFrame {
        snapshot,
        facts,
        args,
    };
    if let Some(value) = read_frame(scope, &frame, method.as_str())? {
        return Ok(value);
    }
    Err(fail(scope, &format!("not impl: reader.{method}")))
}

/// The first reader group that reads `method`, in the reader's domain order.
fn read_frame<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
    if let Some(value) = read_frame_first(scope, frame, method)? {
        return Ok(Some(value));
    }
    read_frame_second(scope, frame, method)
}

fn read_frame_first<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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

fn read_frame_second<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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

fn read_skill<'js>(
    scope: &Scope<'js>,
    method: &str,
    arg0: &Val<'js>,
) -> JsResult<'js, Option<Val<'js>>> {
    Ok(Some(match method {
        "skillCount" => scope.int(api::snapshot::stat_count() as i32),
        "skillUsed" => skill_used(scope, arg0)?,
        "skillNames" => skill_names(scope)?,
        "skillUsedMask" => skill_used_mask(scope)?,
        _ => return Ok(None),
    }))
}

/// The bank's item rows while the bank is open (its component id is posted), else an empty list.
fn bank_contents<'js>(
    scope: &Scope<'js>,
    snapshot: &Val<'js>,
    facts: &Val<'js>,
) -> JsResult<'js, Val<'js>> {
    let component = object_i32(scope, facts, "bank_com_id")?.unwrap_or(-1);
    if component >= 0 {
        item_rows_property(scope, snapshot, "bank")
    } else {
        Ok(empty_array(scope)?.into_val())
    }
}

fn read_world<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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

fn read_actors<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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

fn read_chat<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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

fn read_combat<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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

fn read_camera_bank<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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

fn read_walk_projection<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
    let ReadFrame {
        snapshot,
        facts,
        args: [arg0, arg1, arg2, ..],
    } = frame;
    Ok(Some(match method {
        "toWorld" => to_world(scope, snapshot, facts, arg0, arg1)?,
        "toLocal" => to_local(scope, snapshot, facts, arg0, arg1)?,
        "collisionFlags" => collision_flags(scope, snapshot, facts, arg0, arg1)?,
        "locReachable" => loc_reachable(scope, snapshot, facts, arg0, arg1, arg2)?,
        "lastWalkPathWorld" => last_walk_path_world(scope, facts, snapshot)?,
        "mapBuildBase" => map_build_base(scope, facts)?,
        "overlayPosWorld" => {
            request_projection(scope)?;
            overlay_pos_world(scope, facts, &frame.args, false)?
        }
        "projectAreaGameWorld" => {
            request_projection(scope)?;
            overlay_pos_world(scope, facts, &frame.args, true)?
        }
        "locBox" => {
            request_projection(scope)?;
            loc_box(scope, snapshot, facts, arg0, arg1)?
        }
        "itemIconPixels" => item_icon_pixels(scope, facts, arg0)?,
        _ => return Ok(None),
    }))
}

fn read_text_trade<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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

fn read_trade_buttons<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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

fn read_widgets<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
    let ReadFrame {
        snapshot,
        facts,
        args: [arg0, arg1, arg2, ..],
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

fn read_misc<'js>(
    scope: &Scope<'js>,
    frame: &ReadFrame<'js>,
    method: &str,
) -> JsResult<'js, Option<Val<'js>>> {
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
