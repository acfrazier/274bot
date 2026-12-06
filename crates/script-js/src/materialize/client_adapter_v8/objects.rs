use crate::runtime::v8_runtime::Runtime;
use std::cell::RefCell;
use std::rc::Rc;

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

pub fn install(runtime: &mut Runtime) -> Result<(), String> {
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

pub(super) fn object_template(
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

pub(crate) fn new_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    shape: ClientAdapterObjectShape,
) -> Result<v8::Local<'s, v8::Object>, String> {
    let cache = scope
        .get_slot::<Rc<RefCell<ClientAdapterObjectShapes>>>()
        .cloned()
        .ok_or_else(|| "ClientAdapter object shape cache is not installed".to_string())?;
    let template = {
        let cache = cache.borrow();
        let template = cache
            .templates
            .get(shape as usize)
            .ok_or_else(|| "ClientAdapter object shape index is invalid".to_string())?;
        v8::Local::new(scope, template)
    };
    template
        .new_instance(scope)
        .ok_or_else(|| "ClientAdapter object allocation failed".to_string())
}
