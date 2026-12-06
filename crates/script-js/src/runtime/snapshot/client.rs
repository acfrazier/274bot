//! The client adapter's facts: the map build base, the chat modal texts, the widget facts, the
//! menu, the projection scene (its height grid, link flags and locs) and the puzzle board.

use super::fields::*;
use super::rows::{row_array, tile_object};
use crate::materialize::js_values::js_string;
use crate::materialize::selected_facts_v8::client_adapter_v8::{
    new_object, ClientAdapterObjectShape,
};
use flatbuffers::Vector;

/// The client adapter facts object: its base fields, then the chat and widget fields, then the
/// menu, the walk path and the projection scene.
pub(super) fn client_adapter_facts_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    facts: crate::wire::ClientAdapterFacts<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::SnapshotFacts)?;
    facts_base(scope, object, &facts)?;
    facts_modal_texts(scope, object, &facts)?;
    facts_chat(scope, object, &facts)?;
    facts_menu_path(scope, object, &facts)?;
    facts_tail(scope, object, &facts)?;
    Ok(object.into())
}

fn facts_base<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    facts: &crate::wire::ClientAdapterFacts<'_>,
) -> Result<(), String> {
    let attached = v8::Boolean::new(scope, facts.attached());
    set(scope, object, "attached", attached.into())?;
    let base = new_object(scope, ClientAdapterObjectShape::MapBuildBase)?;
    set_num(scope, base, "x", facts.map_build_base_x() as f64)?;
    set_num(scope, base, "z", facts.map_build_base_z() as f64)?;
    set(scope, object, "map_build_base", base.into())?;
    let server_tile: v8::Local<v8::Value> = facts
        .server_tile()
        .map(|tile| tile_object(scope, &tile))
        .transpose()?
        .unwrap_or_else(|| v8::null(scope).into());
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

fn facts_modal_texts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    facts: &crate::wire::ClientAdapterFacts<'_>,
) -> Result<(), String> {
    if let Some(pair) = facts.chat_modal_texts() {
        let modal = new_object(scope, ClientAdapterObjectShape::SnapshotModalTexts)?;
        set_num(scope, modal, "root", pair.root() as f64)?;
        let rows = pair.texts();
        let texts = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
        for (index, text) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
            let text = js_string(scope, text)?;
            push_index(scope, texts, index, text)?;
        }
        set(scope, modal, "texts", texts.into())?;
        set(scope, object, "chat_modal_texts", modal.into())?;
    }
    Ok(())
}

fn facts_chat<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    facts: &crate::wire::ClientAdapterFacts<'_>,
) -> Result<(), String> {
    let widgets = widget_fact_array(scope, facts.widgets())?;
    set(scope, object, "widgets", widgets)?;
    set_num(scope, object, "player_count", facts.player_count() as f64)?;
    set_num(scope, object, "npc_count", facts.npc_count() as f64)?;
    set_num(scope, object, "run_on_com_id", facts.run_on_com_id() as f64)?;
    set_num(
        scope,
        object,
        "run_off_com_id",
        facts.run_off_com_id() as f64,
    )?;
    let login_message = js_string(scope, facts.login_message().unwrap_or_default())?;
    set(scope, object, "login_message", login_message)
}

fn facts_menu_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    facts: &crate::wire::ClientAdapterFacts<'_>,
) -> Result<(), String> {
    let entries = facts.menu_entries();
    let menu_entries = v8::Array::new(
        scope,
        entries.as_ref().map_or(0, |entries| entries.len()) as i32,
    );
    for (index, entry) in entries
        .into_iter()
        .flat_map(|entries| entries.iter())
        .enumerate()
    {
        let entry = js_string(scope, entry)?;
        push_index(scope, menu_entries, index, entry)?;
    }
    set(scope, object, "menu_entries", menu_entries.into())?;
    let path = facts.last_walk_path_local();
    let last_walk_path_local =
        v8::Array::new(scope, path.as_ref().map_or(0, |path| path.len()) as i32);
    for (index, point) in path.into_iter().flat_map(|path| path.iter()).enumerate() {
        let point = num(scope, point as f64);
        push_index(scope, last_walk_path_local, index, point)?;
    }
    set(
        scope,
        object,
        "last_walk_path_local",
        last_walk_path_local.into(),
    )
}

fn facts_tail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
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
    let projection_scene = facts
        .projection_scene()
        .map(|scene| projection_scene_object(scope, scene))
        .transpose()?
        .unwrap_or_else(|| v8::null(scope).into());
    set(scope, object, "projection_scene", projection_scene)
}

/// One widget fact row per posted widget, with its children as widget rows.
fn widget_fact_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    rows: TableVector<'a, crate::wire::WidgetFact<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let array = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
    for (index, row) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let object = widget_fact_object(scope, &row)?;
        push_index(scope, array, index, object.into())?;
    }
    Ok(array.into())
}

fn widget_fact_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &crate::wire::WidgetFact<'_>,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::SnapshotWidgetRow)?;
    widget_geometry(scope, object, row)?;
    widget_model(scope, object, row)?;
    set_bool(scope, object, "hidden", row.hidden())?;
    set_bool(scope, object, "inventory_ready", row.inventory_ready())?;
    widget_texts(scope, object, row)?;
    let items = row_array(scope, row.items())?;
    set(scope, object, "items", items)?;
    Ok(object)
}

/// A widget's identity, parentage and placement.
fn widget_geometry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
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

/// A widget's model, script and colour fields.
fn widget_model<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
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

/// A widget's text fields: a missing text posts as null.
fn widget_texts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    row: &crate::wire::WidgetFact<'_>,
) -> Result<(), String> {
    for (key, value) in [
        ("text", row.text()),
        ("alternate_text", row.alternate_text()),
        ("button_text", row.button_text()),
        ("target_base", row.target_base()),
    ] {
        let value: v8::Local<v8::Value> = match value {
            Some(value) => js_string(scope, value)?,
            None => v8::null(scope).into(),
        };
        set(scope, object, key, value)?;
    }
    Ok(())
}

/// The projection scene: its camera and grid, then its locs.
fn projection_scene_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    scene: crate::wire::ProjectionScene<'_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let object = new_object(scope, ClientAdapterObjectShape::SnapshotProjectionScene)?;
    projection_camera(scope, object, &scene)?;
    projection_grids(scope, object, &scene)?;
    projection_locs(scope, object, &scene)?;
    Ok(object.into())
}

/// The projection's camera trig and level.
fn projection_camera<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    scene: &crate::wire::ProjectionScene<'_>,
) -> Result<(), String> {
    set_i32(scope, object, "level", scene.level())?;
    set_i32(scope, object, "camera_x", scene.camera_x())?;
    set_i32(scope, object, "camera_y", scene.camera_y())?;
    set_i32(scope, object, "camera_z", scene.camera_z())?;
    set_i32(scope, object, "sin_pitch", scene.sin_pitch())?;
    set_i32(scope, object, "cos_pitch", scene.cos_pitch())?;
    set_i32(scope, object, "sin_yaw", scene.sin_yaw())?;
    set_i32(scope, object, "cos_yaw", scene.cos_yaw())
}

/// The projection's height grids and link flags.
fn projection_grids<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    scene: &crate::wire::ProjectionScene<'_>,
) -> Result<(), String> {
    let heights = int32_array_view(scope, scene.heights())?;
    set(scope, object, "heights", heights)?;
    let heights_above = int32_array_view(scope, scene.heights_above())?;
    set(scope, object, "heights_above", heights_above)?;
    let link_below = uint8_array_view(scope, scene.link_below())?;
    set(scope, object, "link_below", link_below)
}

/// The projection's locs, one row per loc.
fn projection_locs<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    scene: &crate::wire::ProjectionScene<'_>,
) -> Result<(), String> {
    let rows = scene.locs();
    let locs = v8::Array::new(scope, rows.as_ref().map_or(0, |rows| rows.len()) as i32);
    for (index, loc) in rows.into_iter().flat_map(|rows| rows.iter()).enumerate() {
        let row = projection_loc_object(scope, loc)?;
        locs.set_index(scope, index as u32, row.into())
            .ok_or_else(|| "v8 projection loc set failed".to_string())?;
    }
    set(scope, object, "locs", locs.into())
}

/// One projection loc: its identity and name, then its tile bounds and footprint.
fn projection_loc_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    loc: crate::wire::ProjectionLoc<'_>,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let row = new_object(scope, ClientAdapterObjectShape::SnapshotProjectionLoc)?;
    set_i32(scope, row, "id", loc.id())?;
    let name = loc
        .name()
        .map(|name| js_string(scope, name))
        .transpose()?
        .unwrap_or_else(|| v8::null(scope).into());
    set(scope, row, "name", name)?;
    set_i32(scope, row, "rank", loc.rank())?;
    set_i32(scope, row, "level", loc.level())?;
    projection_loc_bounds(scope, row, &loc)?;
    Ok(row)
}

/// One projection loc's tile bounds, scene position and footprint.
fn projection_loc_bounds<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: v8::Local<'s, v8::Object>,
    loc: &crate::wire::ProjectionLoc<'_>,
) -> Result<(), String> {
    set_i32(scope, row, "min_tile_x", loc.min_tile_x())?;
    set_i32(scope, row, "max_tile_x", loc.max_tile_x())?;
    set_i32(scope, row, "min_tile_z", loc.min_tile_z())?;
    set_i32(scope, row, "max_tile_z", loc.max_tile_z())?;
    set_i32(scope, row, "scene_x", loc.scene_x())?;
    set_i32(scope, row, "scene_z", loc.scene_z())?;
    set_i32(scope, row, "half_width", loc.half_width())?;
    set_i32(scope, row, "half_length", loc.half_length())?;
    set_i32(scope, row, "top_height", loc.top_height())
}

fn int32_array_view<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    values: Option<Vector<'a, i32>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let len = values.as_ref().map_or(0, |values| values.len());
    let byte_len = len
        .checked_mul(std::mem::size_of::<i32>())
        .ok_or_else(|| "projection height byte length".to_string())?;
    let buffer = v8::ArrayBuffer::new(scope, byte_len);
    if let Some(values) = values {
        if len > 0 {
            let backing = buffer.get_backing_store();
            let Some(ptr) = backing.data() else {
                return Err("projection height backing store".to_string());
            };
            let dest = ptr.as_ptr() as *mut i32;
            for (index, value) in values.iter().enumerate() {
                // The V8 Int32Array uses native-endian elements.
                // SAFETY: V8 allocated `len * size_of::<i32>()` bytes and
                // the verified vector iterator yields exactly `len` values.
                unsafe { dest.add(index).write_unaligned(value) };
            }
        }
    }
    let view = v8::Int32Array::new(scope, buffer, 0, len)
        .ok_or_else(|| "projection heights Int32Array".to_string())?;
    Ok(view.into())
}

fn uint8_array_view<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    values: Option<Vector<'a, u8>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let len = values.as_ref().map_or(0, |values| values.len());
    let buffer = v8::ArrayBuffer::new(scope, len);
    if let Some(values) = values {
        if len > 0 {
            let backing = buffer.get_backing_store();
            let Some(ptr) = backing.data() else {
                return Err("projection link backing store".to_string());
            };
            let dest = ptr.as_ptr() as *mut u8;
            for (index, value) in values.iter().enumerate() {
                // SAFETY: the backing store has exactly `len` bytes and the
                // verified vector provides exactly that many scalar values.
                unsafe { dest.add(index).write(value) };
            }
        }
    }
    let view = v8::Uint8Array::new(scope, buffer, 0, len)
        .ok_or_else(|| "projection link Uint8Array".to_string())?;
    Ok(view.into())
}

/// The puzzle board as the page reads it: the identified component, its
/// `link_obj_type` slot count and its sparse rows. All three keys are always
/// written — a closed board is `{ component_id: -1, size: 0, items: [] }`,
/// never a missing property.
pub(super) fn puzzle_board_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    board: Option<crate::wire::PuzzleBoard<'_>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    match board {
        Some(board) => board_object(scope, board.component_id(), board.size(), board.items()),
        None => closed_puzzle_board(scope),
    }
}

/// The observed closed board: `{ component_id: -1, size: 0, items: [] }`.
/// A present object, not an omitted property.
pub(super) fn closed_puzzle_board<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    board_object(scope, -1, 0, None)
}

fn board_object<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    component_id: i32,
    size: i32,
    rows: TableVector<'a, crate::wire::Row<'a>>,
) -> Result<v8::Local<'s, v8::Value>, String> {
    let o = v8::Object::new(scope);
    set_num(scope, o, "component_id", component_id as f64)?;
    set_num(scope, o, "size", size as f64)?;
    let items = row_array(scope, rows)?;
    set(scope, o, "items", items)?;
    Ok(o.into())
}
