//! The client adapter's facts: the map build base, the chat modal texts, the widget facts, the
//! menu, the projection scene (its height grid, link flags and locs) and the puzzle board.

use super::fields::*;
use super::rows::{row_array, tile_object};
use crate::js_engine::{Obj, Scope, Val};
use crate::materialize::js_values::js_string;
use crate::materialize::selected_facts_v8::client_adapter_v8::{
    new_object, ClientAdapterObjectShape,
};
use flatbuffers::Vector;

pub(super) fn client_adapter_facts_object<'js>(
    scope: &Scope<'js>,
    facts: crate::wire::ClientAdapterFacts<'_>,
) -> Result<Val<'js>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::SnapshotFacts)
        .map_err(|_| "snapshot facts object allocation failed".to_string())?;
    facts_base(scope, &object, &facts)?;
    facts_modal_texts(scope, &object, &facts)?;
    facts_chat(scope, &object, &facts)?;
    facts_menu_path(scope, &object, &facts)?;
    facts_tail(scope, &object, &facts)?;
    Ok(object.into_val())
}

fn facts_base<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    facts: &crate::wire::ClientAdapterFacts<'_>,
) -> Result<(), String> {
    set_bool(scope, object, "attached", facts.attached())?;
    let base = new_object(scope, ClientAdapterObjectShape::MapBuildBase)
        .map_err(|_| "map build base object allocation failed".to_string())?;
    set_num(scope, &base, "x", facts.map_build_base_x() as f64)?;
    set_num(scope, &base, "z", facts.map_build_base_z() as f64)?;
    set(scope, object, "map_build_base", base.into_val())?;
    let server_tile = match facts.server_tile() {
        Some(tile) => tile_object(scope, &tile)?,
        None => scope.null(),
    };
    set(scope, object, "server_tile", server_tile)?;
    set_num(
        scope,
        object,
        "hint_tile_level",
        facts.hint_tile_level() as f64,
    )?;
    set_num(scope, object, "bank_com_id", facts.bank_com_id() as f64)?;
    set_num(
        scope,
        object,
        "chat_continue_component_id",
        facts.chat_continue_component_id() as f64,
    )
}

fn facts_modal_texts<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    facts: &crate::wire::ClientAdapterFacts<'_>,
) -> Result<(), String> {
    if let Some(pair) = facts.chat_modal_texts() {
        let modal = new_object(scope, ClientAdapterObjectShape::SnapshotModalTexts)
            .map_err(|_| "snapshot modal object allocation failed".to_string())?;
        set_num(scope, &modal, "root", pair.root() as f64)?;
        let texts = scope
            .new_array()
            .map_err(|_| "js array allocation failed".to_string())?;
        for (index, text) in pair
            .texts()
            .into_iter()
            .flat_map(|rows| rows.iter())
            .enumerate()
        {
            push_index(scope, &texts, index, js_string(scope, text)?)?;
        }
        set(scope, &modal, "texts", texts.into_val())?;
        set(scope, object, "chat_modal_texts", modal.into_val())?;
    }
    Ok(())
}

fn facts_chat<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    facts: &crate::wire::ClientAdapterFacts<'_>,
) -> Result<(), String> {
    set(
        scope,
        object,
        "widgets",
        widget_fact_array(scope, facts.widgets())?,
    )?;
    set_num(scope, object, "player_count", facts.player_count() as f64)?;
    set_num(scope, object, "npc_count", facts.npc_count() as f64)?;
    set_num(scope, object, "run_on_com_id", facts.run_on_com_id() as f64)?;
    set_num(
        scope,
        object,
        "run_off_com_id",
        facts.run_off_com_id() as f64,
    )?;
    set_str(
        scope,
        object,
        "login_message",
        facts.login_message().unwrap_or_default(),
    )
}

fn facts_menu_path<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    facts: &crate::wire::ClientAdapterFacts<'_>,
) -> Result<(), String> {
    let menu_entries = scope
        .new_array()
        .map_err(|_| "js array allocation failed".to_string())?;
    for (index, entry) in facts
        .menu_entries()
        .into_iter()
        .flat_map(|entries| entries.iter())
        .enumerate()
    {
        push_index(scope, &menu_entries, index, js_string(scope, entry)?)?;
    }
    set(scope, object, "menu_entries", menu_entries.into_val())?;
    let last_walk_path_local = scope
        .new_array()
        .map_err(|_| "js array allocation failed".to_string())?;
    for (index, point) in facts
        .last_walk_path_local()
        .into_iter()
        .flat_map(|path| path.iter())
        .enumerate()
    {
        push_index(
            scope,
            &last_walk_path_local,
            index,
            num(scope, point as f64),
        )?;
    }
    set(
        scope,
        object,
        "last_walk_path_local",
        last_walk_path_local.into_val(),
    )
}

fn facts_tail<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    facts: &crate::wire::ClientAdapterFacts<'_>,
) -> Result<(), String> {
    set_num(
        scope,
        object,
        "session_generation",
        facts.session_generation() as f64,
    )?;
    set_num(
        scope,
        object,
        "modal_close_generation",
        facts.modal_close_generation() as f64,
    )?;
    let projection_scene = match facts.projection_scene() {
        Some(scene) => projection_scene_object(scope, scene)?,
        None => scope.null(),
    };
    set(scope, object, "projection_scene", projection_scene)
}

fn widget_fact_array<'js, 'a>(
    scope: &Scope<'js>,
    rows: TableVector<'a, crate::wire::WidgetFact<'a>>,
) -> Result<Val<'js>, String> {
    let array = scope
        .new_array()
        .map_err(|_| "js array allocation failed".to_string())?;
    for (index, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        push_index(
            scope,
            &array,
            index,
            widget_fact_object(scope, &row)?.into_val(),
        )?;
    }
    Ok(array.into_val())
}

fn widget_fact_object<'js>(
    scope: &Scope<'js>,
    row: &crate::wire::WidgetFact<'_>,
) -> Result<Obj<'js>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::SnapshotWidgetRow)
        .map_err(|_| "snapshot widget row allocation failed".to_string())?;
    widget_geometry(scope, &object, row)?;
    widget_model(scope, &object, row)?;
    set_bool(scope, &object, "hidden", row.hidden())?;
    set_bool(scope, &object, "inventory_ready", row.inventory_ready())?;
    widget_texts(scope, &object, row)?;
    set(scope, &object, "items", row_array(scope, row.items())?)?;
    Ok(object)
}

fn widget_geometry<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    row: &crate::wire::WidgetFact<'_>,
) -> Result<(), String> {
    for (key, value) in [
        ("component_id", row.component_id()),
        ("root_component_id", row.root_component_id()),
        ("parent_id", row.parent_id()),
        ("type_", row.component_type()),
        ("button_type", row.button_type()),
        ("client_code", row.client_code()),
        ("x", row.x()),
        ("y", row.y()),
        ("width", row.width()),
        ("height", row.height()),
    ] {
        set_num(scope, object, key, value as f64)?;
    }
    Ok(())
}

fn widget_model<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    row: &crate::wire::WidgetFact<'_>,
) -> Result<(), String> {
    for (key, value) in [
        ("model_type", row.model_type()),
        ("model_id", row.model_id()),
        ("script_opcode", row.script_opcode()),
        ("script_varp", row.script_varp()),
        ("script_value", row.script_value()),
        ("colour", row.colour()),
    ] {
        set_num(scope, object, key, value as f64)?;
    }
    Ok(())
}

fn widget_texts<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    row: &crate::wire::WidgetFact<'_>,
) -> Result<(), String> {
    for (key, value) in [
        ("text", row.text()),
        ("alternate_text", row.alternate_text()),
        ("button_text", row.button_text()),
        ("target_base", row.target_base()),
    ] {
        let value = match value {
            Some(value) => js_string(scope, value)?,
            None => scope.null(),
        };
        set(scope, object, key, value)?;
    }
    Ok(())
}

fn projection_scene_object<'js>(
    scope: &Scope<'js>,
    scene: crate::wire::ProjectionScene<'_>,
) -> Result<Val<'js>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::SnapshotProjectionScene)
        .map_err(|_| "projection scene allocation failed".to_string())?;
    projection_camera(scope, &object, &scene)?;
    projection_grids(scope, &object, &scene)?;
    projection_locs(scope, &object, &scene)?;
    Ok(object.into_val())
}

fn projection_camera<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    scene: &crate::wire::ProjectionScene<'_>,
) -> Result<(), String> {
    for (key, value) in [
        ("level", scene.level()),
        ("camera_x", scene.camera_x()),
        ("camera_y", scene.camera_y()),
        ("camera_z", scene.camera_z()),
        ("sin_pitch", scene.sin_pitch()),
        ("cos_pitch", scene.cos_pitch()),
        ("sin_yaw", scene.sin_yaw()),
        ("cos_yaw", scene.cos_yaw()),
    ] {
        set_i32(scope, object, key, value)?;
    }
    Ok(())
}

fn projection_grids<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    scene: &crate::wire::ProjectionScene<'_>,
) -> Result<(), String> {
    set(
        scope,
        object,
        "heights",
        int32_array_view(scope, scene.heights())?,
    )?;
    set(
        scope,
        object,
        "heights_above",
        int32_array_view(scope, scene.heights_above())?,
    )?;
    set(
        scope,
        object,
        "link_below",
        uint8_array_view(scope, scene.link_below())?,
    )
}

fn projection_locs<'js>(
    scope: &Scope<'js>,
    object: &Obj<'js>,
    scene: &crate::wire::ProjectionScene<'_>,
) -> Result<(), String> {
    let locs = scope
        .new_array()
        .map_err(|_| "js array allocation failed".to_string())?;
    for (index, loc) in scene
        .locs()
        .into_iter()
        .flat_map(|rows| rows.iter())
        .enumerate()
    {
        push_index(
            scope,
            &locs,
            index,
            projection_loc_object(scope, loc)?.into_val(),
        )?;
    }
    set(scope, object, "locs", locs.into_val())
}

fn projection_loc_object<'js>(
    scope: &Scope<'js>,
    loc: crate::wire::ProjectionLoc<'_>,
) -> Result<Obj<'js>, String> {
    let row = new_object(scope, ClientAdapterObjectShape::SnapshotProjectionLoc)
        .map_err(|_| "projection loc allocation failed".to_string())?;
    set_i32(scope, &row, "id", loc.id())?;
    let name = match loc.name() {
        Some(name) => js_string(scope, name)?,
        None => scope.null(),
    };
    set(scope, &row, "name", name)?;
    set_i32(scope, &row, "rank", loc.rank())?;
    set_i32(scope, &row, "level", loc.level())?;
    projection_loc_bounds(scope, &row, &loc)?;
    Ok(row)
}

fn projection_loc_bounds<'js>(
    scope: &Scope<'js>,
    row: &Obj<'js>,
    loc: &crate::wire::ProjectionLoc<'_>,
) -> Result<(), String> {
    for (key, value) in [
        ("min_tile_x", loc.min_tile_x()),
        ("max_tile_x", loc.max_tile_x()),
        ("min_tile_z", loc.min_tile_z()),
        ("max_tile_z", loc.max_tile_z()),
        ("scene_x", loc.scene_x()),
        ("scene_z", loc.scene_z()),
        ("half_width", loc.half_width()),
        ("half_length", loc.half_length()),
        ("top_height", loc.top_height()),
    ] {
        set_i32(scope, row, key, value)?;
    }
    Ok(())
}

fn int32_array_view<'js, 'a>(
    scope: &Scope<'js>,
    values: Option<Vector<'a, i32>>,
) -> Result<Val<'js>, String> {
    let array = scope
        .new_array()
        .map_err(|_| "projection height array allocation".to_string())?;
    for (index, value) in values
        .into_iter()
        .flat_map(|values| values.iter())
        .enumerate()
    {
        push_index(scope, &array, index, num(scope, value as f64))?;
    }
    let ctor = scope
        .global()
        .get(scope, "Int32Array")
        .map_err(|_| "projection heights Int32Array".to_string())?;
    ctor.as_fn()
        .ok_or_else(|| "projection heights Int32Array".to_string())?
        .construct(scope, &[array.into_val()])
        .map_err(|_| "projection heights Int32Array".to_string())
}

fn uint8_array_view<'js, 'a>(
    scope: &Scope<'js>,
    values: Option<Vector<'a, u8>>,
) -> Result<Val<'js>, String> {
    let bytes: Vec<u8> = values
        .into_iter()
        .flat_map(|values| values.iter())
        .collect();
    scope
        .new_uint8_array(&bytes)
        .map_err(|_| "projection link Uint8Array".to_string())
}

pub(super) fn puzzle_board_object<'js>(
    scope: &Scope<'js>,
    board: Option<crate::wire::PuzzleBoard<'_>>,
) -> Result<Val<'js>, String> {
    match board {
        Some(board) => board_object(scope, board.component_id(), board.size(), board.items()),
        None => closed_puzzle_board(scope),
    }
}

pub(super) fn closed_puzzle_board<'js>(scope: &Scope<'js>) -> Result<Val<'js>, String> {
    board_object(scope, -1, 0, None)
}

fn board_object<'js, 'a>(
    scope: &Scope<'js>,
    component_id: i32,
    size: i32,
    rows: TableVector<'a, crate::wire::Row<'a>>,
) -> Result<Val<'js>, String> {
    let o = scope
        .new_object()
        .map_err(|_| "js object allocation failed".to_string())?;
    set_num(scope, &o, "component_id", component_id as f64)?;
    set_num(scope, &o, "size", size as f64)?;
    set(scope, &o, "items", row_array(scope, rows)?)?;
    Ok(o.into_val())
}
