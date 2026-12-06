//! Client-adapter facts plus the widget, chat-modal and projection tables
//! embedded inside them.

use super::*;

fn widget_fact_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    widget: &WidgetFactInput<'_>,
) -> WIPOffset<WidgetFact<'b>> {
    let texts = widget_fact_text_offs(b, widget);
    let items = widget_fact_items_off(b, widget);
    let mut table = WidgetFactBuilder::new(b);
    widget_add_identity_fields(&mut table, widget);
    widget_add_optional_texts(&mut table, texts);
    widget_add_model_fields(&mut table, widget, items);
    table.finish()
}

struct WidgetFactTexts<'b> {
    text: Option<WIPOffset<&'b str>>,
    alternate_text: Option<WIPOffset<&'b str>>,
    button_text: Option<WIPOffset<&'b str>>,
    target_base: Option<WIPOffset<&'b str>>,
}

fn widget_fact_text_offs<'b>(
    b: &mut FlatBufferBuilder<'b>,
    widget: &WidgetFactInput<'_>,
) -> WidgetFactTexts<'b> {
    let text = widget.text.map(|value| b.create_string(value));
    let alternate_text = widget.alternate_text.map(|value| b.create_string(value));
    let button_text = widget.button_text.map(|value| b.create_string(value));
    let target_base = widget.target_base.map(|value| b.create_string(value));
    WidgetFactTexts {
        text,
        alternate_text,
        button_text,
        target_base,
    }
}

fn widget_fact_items_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    widget: &WidgetFactInput<'_>,
) -> WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<Row<'b>>>> {
    let items: Vec<_> = widget.items.iter().map(|item| row_off(b, item)).collect();
    b.create_vector(&items)
}

fn widget_add_identity_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut WidgetFactBuilder<'a, 'b, A>,
    widget: &WidgetFactInput<'_>,
) {
    table.add_component_id(widget.component_id);
    table.add_root_component_id(widget.root_component_id);
    table.add_parent_id(widget.parent_id);
    table.add_component_type(widget.type_);
    table.add_button_type(widget.button_type);
    table.add_client_code(widget.client_code);
    table.add_x(widget.x);
    table.add_y(widget.y);
    table.add_width(widget.width);
    table.add_height(widget.height);
    table.add_hidden(widget.hidden);
}

fn widget_add_optional_texts<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut WidgetFactBuilder<'a, 'b, A>,
    texts: WidgetFactTexts<'b>,
) {
    if let Some(value) = texts.text {
        table.add_text(value);
    }
    if let Some(value) = texts.alternate_text {
        table.add_alternate_text(value);
    }
    if let Some(value) = texts.button_text {
        table.add_button_text(value);
    }
    if let Some(value) = texts.target_base {
        table.add_target_base(value);
    }
}

fn widget_add_model_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut WidgetFactBuilder<'a, 'b, A>,
    widget: &WidgetFactInput<'_>,
    items: WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<Row<'b>>>>,
) {
    table.add_model_type(widget.model_type);
    table.add_model_id(widget.model_id);
    table.add_script_opcode(widget.script_opcode);
    table.add_script_varp(widget.script_varp);
    table.add_script_value(widget.script_value);
    table.add_colour(widget.colour);
    table.add_inventory_ready(widget.inventory_ready);
    table.add_items(items);
}

fn chat_modal_texts_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    pair: &ChatModalTextsInput<'_>,
) -> WIPOffset<ChatModalTexts<'b>> {
    let texts = pair
        .texts
        .iter()
        .map(|text| b.create_string(text))
        .collect::<Vec<_>>();
    let texts = b.create_vector(&texts);
    let mut table = ChatModalTextsBuilder::new(b);
    table.add_root(pair.root);
    table.add_texts(texts);
    table.finish()
}

fn projection_loc_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    loc: &api::snapshot::ProjectionLocView,
) -> WIPOffset<ProjectionLoc<'b>> {
    let name = loc.name.as_deref().map(|name| b.create_string(name));
    let mut table = ProjectionLocBuilder::new(b);
    table.add_id(loc.id);
    if let Some(name) = name {
        table.add_name(name);
    }
    table.add_rank(loc.rank);
    table.add_level(loc.level);
    table.add_min_tile_x(loc.min_tile_x);
    table.add_max_tile_x(loc.max_tile_x);
    table.add_min_tile_z(loc.min_tile_z);
    table.add_max_tile_z(loc.max_tile_z);
    table.add_scene_x(loc.scene_x);
    table.add_scene_z(loc.scene_z);
    table.add_half_width(loc.half_width);
    table.add_half_length(loc.half_length);
    table.add_top_height(loc.top_height);
    table.finish()
}

fn projection_scene_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    view: &api::snapshot::ProjectionSceneView,
) -> WIPOffset<ProjectionScene<'b>> {
    let heights = b.create_vector(view.heights.as_ref());
    let heights_above = b.create_vector(view.heights_above.as_ref());
    let link_below = b.create_vector(view.link_below.as_ref());
    let locs = view
        .locs
        .iter()
        .map(|loc| projection_loc_off(b, loc))
        .collect::<Vec<_>>();
    let locs = b.create_vector(&locs);
    let mut table = ProjectionSceneBuilder::new(b);
    table.add_level(view.level);
    table.add_camera_x(view.camera_x);
    table.add_camera_y(view.camera_y);
    table.add_camera_z(view.camera_z);
    table.add_sin_pitch(view.sin_pitch);
    table.add_cos_pitch(view.cos_pitch);
    table.add_sin_yaw(view.sin_yaw);
    table.add_cos_yaw(view.cos_yaw);
    table.add_heights(heights);
    table.add_heights_above(heights_above);
    table.add_link_below(link_below);
    table.add_locs(locs);
    table.finish()
}

pub(super) fn client_adapter_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    facts: &ClientAdapterFactsInput<'_>,
) -> WIPOffset<ClientAdapterFacts<'b>> {
    let server_tile = facts.server_tile.map(|tile| tile_off(b, tile));
    let projection_scene = facts
        .projection_scene
        .map(|projection| projection_scene_off(b, projection.view));
    let chat_modal_texts = chat_modal_texts_off(b, &facts.chat_modal_texts);
    let widgets = client_adapter_widgets_off(b, facts);
    let login_message = b.create_string(facts.login_message);
    let menu_entries = client_adapter_menu_entries_off(b, facts);
    let last_walk_path = client_adapter_walk_path_off(b, facts);
    let (run_on, run_off) = facts.run_controls.unwrap_or((-1, -1));
    let mut table = ClientAdapterFactsBuilder::new(b);
    client_adapter_add_head_fields(&mut table, facts, server_tile, chat_modal_texts, widgets);
    client_adapter_add_tail_fields(
        &mut table,
        facts,
        ClientAdapterTailOffs {
            projection_scene,
            login_message,
            menu_entries,
            last_walk_path,
            run_on,
            run_off,
        },
    );
    table.finish()
}

/// Precomputed table offsets and run-control ids for the tail fields.
struct ClientAdapterTailOffs<'b> {
    projection_scene: Option<WIPOffset<ProjectionScene<'b>>>,
    login_message: WIPOffset<&'b str>,
    menu_entries: WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<&'b str>>>,
    last_walk_path: WIPOffset<flatbuffers::Vector<'b, i32>>,
    run_on: i32,
    run_off: i32,
}

fn client_adapter_widgets_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    facts: &ClientAdapterFactsInput<'_>,
) -> WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<WidgetFact<'b>>>> {
    let widgets: Vec<_> = facts
        .widget_facts
        .iter()
        .map(|widget| widget_fact_off(b, widget))
        .collect();
    b.create_vector(&widgets)
}

fn client_adapter_menu_entries_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    facts: &ClientAdapterFactsInput<'_>,
) -> WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<&'b str>>> {
    let entries: Vec<_> = facts
        .menu_entries
        .iter()
        .map(|entry| b.create_string(entry))
        .collect();
    b.create_vector(&entries)
}

fn client_adapter_walk_path_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    facts: &ClientAdapterFactsInput<'_>,
) -> WIPOffset<flatbuffers::Vector<'b, i32>> {
    let mut path = Vec::with_capacity(facts.last_walk_path_local.len() * 2);
    for &(x, z) in facts.last_walk_path_local {
        path.extend([x, z]);
    }
    b.create_vector(&path)
}

fn client_adapter_add_head_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut ClientAdapterFactsBuilder<'a, 'b, A>,
    facts: &ClientAdapterFactsInput<'_>,
    server_tile: Option<WIPOffset<Tile<'b>>>,
    chat_modal_texts: WIPOffset<ChatModalTexts<'b>>,
    widgets: WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<WidgetFact<'b>>>>,
) {
    table.add_attached(facts.attached);
    table.add_map_build_base_x(facts.map_build_base.0);
    table.add_map_build_base_z(facts.map_build_base.1);
    if let Some(tile) = server_tile {
        table.add_server_tile(tile);
    }
    table.add_hint_tile_level(facts.hint_tile_level.unwrap_or(-1));
    table.add_bank_com_id(facts.bank_com_id);
    table.add_chat_continue_component_id(facts.chat_continue_component_id);
    table.add_chat_modal_texts(chat_modal_texts);
    table.add_widgets(widgets);
}

fn client_adapter_add_tail_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut ClientAdapterFactsBuilder<'a, 'b, A>,
    facts: &ClientAdapterFactsInput<'_>,
    tail: ClientAdapterTailOffs<'b>,
) {
    table.add_player_count(facts.player_count);
    table.add_npc_count(facts.npc_count);
    table.add_run_on_com_id(tail.run_on);
    table.add_run_off_com_id(tail.run_off);
    table.add_login_message(tail.login_message);
    table.add_menu_entries(tail.menu_entries);
    table.add_last_walk_path_local(tail.last_walk_path);
    table.add_session_generation(facts.session_generation);
    table.add_modal_close_generation(facts.modal_close_generation);
    if let Some(scene) = tail.projection_scene {
        table.add_projection_scene(scene);
    }
}
