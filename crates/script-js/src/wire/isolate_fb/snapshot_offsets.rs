//! Per-table `*_off` builders used by the snapshot encoder.

use super::*;

pub(super) fn tile_off<'b>(b: &mut FlatBufferBuilder<'b>, t: TileInput) -> WIPOffset<Tile<'b>> {
    let mut table = TileBuilder::new(b);
    table.add_x(t.x);
    table.add_z(t.z);
    table.add_level(t.level);
    table.finish()
}
pub(super) fn door_crossing_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    input: DoorCrossingInput<'_>,
) -> WIPOffset<DoorCrossing<'b>> {
    let name = b.create_string(input.name);
    let tile = tile_off(b, input.tile);
    let mut table = DoorCrossingBuilder::new(b);
    table.add_request_id(input.request_id);
    table.add_tile(tile);
    table.add_name(name);
    table.add_open_sent(input.open_sent);
    table.add_opened(input.opened);
    table.add_stepped(input.stepped);
    table.add_crossed(input.crossed);
    table.finish()
}

pub(super) fn combat_projectile_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    projectile: &ProjectileView,
) -> WIPOffset<CombatProjectile<'b>> {
    let mut table = CombatProjectileBuilder::new(b);
    table.add_spotanim(projectile.spotanim);
    if let Some(target) = projectile
        .target
        .filter(|target| target.kind == ActorKind::Player)
    {
        if let Ok(index) = i32::try_from(target.index) {
            table.add_target_player_index(index);
        }
    }
    table.finish()
}

pub(super) fn booth_off<'b>(b: &mut FlatBufferBuilder<'b>, t: TileInput) -> WIPOffset<Booth<'b>> {
    let mut table = BoothBuilder::new(b);
    table.add_x(t.x);
    table.add_z(t.z);
    table.add_level(t.level);
    table.finish()
}

pub(super) fn avoid_rect_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    level: Option<i32>,
) -> WIPOffset<AvoidRect<'b>> {
    let mut table = AvoidRectBuilder::new(b);
    table.add_min_x(min_x);
    table.add_max_x(max_x);
    table.add_min_z(min_z);
    table.add_max_z(max_z);
    table.add_level(level.unwrap_or(-1));
    table.finish()
}
pub(super) fn avoid_catalog_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    catalog_id: &str,
) -> WIPOffset<AvoidRect<'b>> {
    let catalog_id = b.create_string(catalog_id);
    let mut table = AvoidRectBuilder::new(b);
    table.add_catalog_id(catalog_id);
    table.finish()
}

pub(super) fn avoid_invalid_off<'b>(b: &mut FlatBufferBuilder<'b>) -> WIPOffset<AvoidRect<'b>> {
    avoid_catalog_off(b, "")
}

pub(super) fn inspect_hop_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    hop: &InspectHopInput<'_>,
) -> WIPOffset<InspectHop<'b>> {
    let kind = b.create_string(hop.kind);
    let loc_name = b.create_string(hop.loc_name);
    let action = b.create_string(hop.action);
    let mut table = InspectHopBuilder::new(b);
    table.add_kind(kind);
    table.add_loc_id(hop.loc_id);
    table.add_loc_name(loc_name);
    table.add_action(action);
    table.add_option(hop.option);
    table.add_from_x(hop.from_x);
    table.add_from_z(hop.from_z);
    table.add_from_level(hop.from_level);
    table.add_to_x(hop.to_x);
    table.add_to_z(hop.to_z);
    table.add_to_level(hop.to_level);
    table.add_ticks(hop.ticks);
    table.finish()
}

pub(super) fn bank_approach_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    row: &BankApproachInput,
) -> WIPOffset<BankApproach<'b>> {
    let mut table = BankApproachBuilder::new(b);
    table.add_loc_id(row.loc_id);
    table.add_x(row.x);
    table.add_z(row.z);
    table.add_level(row.level);
    table.add_can_operate(row.can_operate);
    table.add_dest_ok(row.dest_ok);
    table.add_dest_x(row.dest_x);
    table.add_dest_z(row.dest_z);
    table.add_dest_level(row.dest_level);
    table.finish()
}

pub(super) fn collision_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    c: &CollisionViewInput<'_>,
) -> WIPOffset<Collision<'b>> {
    let flags = b.create_vector(c.flags);
    let mut table = CollisionBuilder::new(b);
    table.add_available(c.available);
    table.add_base_x(c.base_x);
    table.add_base_z(c.base_z);
    table.add_level(c.level);
    table.add_width(c.width);
    table.add_height(c.height);
    table.add_flags(flags);
    table.finish()
}

pub(super) fn reach_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    r: &ReachViewInput<'_>,
) -> WIPOffset<Reach<'b>> {
    let walkable = b.create_vector(r.walkable);
    let reachable = b.create_vector(r.reachable);
    let reachable_adj = b.create_vector(r.reachable_adj);
    let step = b.create_vector(r.step);
    let exact_rank = b.create_vector(r.exact_rank);
    let adjacent_rank = b.create_vector(r.adjacent_rank);
    let canlight = b.create_vector(r.canlight);
    let mut table = ReachBuilder::new(b);
    table.add_available(r.available);
    table.add_base_x(r.base_x);
    table.add_base_z(r.base_z);
    table.add_level(r.level);
    table.add_width(r.width);
    table.add_height(r.height);
    table.add_walkable(walkable);
    table.add_reachable(reachable);
    table.add_reachable_adj(reachable_adj);
    table.add_step(step);
    table.add_exact_rank(exact_rank);
    table.add_adjacent_rank(adjacent_rank);
    table.add_canlight(canlight);
    table.finish()
}

pub(super) fn row_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    r: &ItemRowInput<'_>,
) -> WIPOffset<Row<'b>> {
    let name_off = r.name.map(|n| b.create_string(n));
    let ops_offs: Vec<_> = r.ops.iter().map(|a| b.create_string(a)).collect();
    let ops_off = b.create_vector(&ops_offs);
    let mut table = RowBuilder::new(b);
    if let Some(off) = name_off {
        table.add_name(off);
    }
    table.add_count(r.count);
    table.add_id(r.id);
    table.add_ops(ops_off);
    table.add_noted(r.noted);
    table.add_cert(r.cert);
    table.add_component_id(r.component_id);
    if r.slot >= 0 {
        table.add_slot(r.slot);
    }
    table.finish()
}

pub(super) fn stat_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    s: &StatInput<'_>,
) -> WIPOffset<Stat<'b>> {
    let name_off = b.create_string(s.name);
    let mut table = StatBuilder::new(b);
    table.add_index(s.index);
    table.add_name(name_off);
    table.add_xp(s.xp);
    table.add_base(s.base);
    table.add_effective(s.effective);
    table.finish()
}

pub(super) fn scene_entity_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    e: &SceneEntityInput<'_>,
    ground_count: Option<i32>,
) -> WIPOffset<SceneEntity<'b>> {
    let name_off = e.name.map(|n| b.create_string(n));
    let actions_off = scene_entity_actions_off(b, e);
    let mut table = SceneEntityBuilder::new(b);
    scene_entity_add_head_fields(&mut table, e, name_off, actions_off);
    scene_entity_add_tail_fields(&mut table, e, ground_count);
    table.finish()
}

fn scene_entity_actions_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    e: &SceneEntityInput<'_>,
) -> WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<&'b str>>> {
    let action_offs: Vec<_> = e.actions.iter().map(|a| b.create_string(a)).collect();
    b.create_vector(&action_offs)
}

fn scene_entity_add_head_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut SceneEntityBuilder<'a, 'b, A>,
    e: &SceneEntityInput<'_>,
    name_off: Option<WIPOffset<&'b str>>,
    actions_off: WIPOffset<flatbuffers::Vector<'b, flatbuffers::ForwardsUOffset<&'b str>>>,
) {
    table.add_index(e.index);
    table.add_id(e.id);
    if let Some(off) = name_off {
        table.add_name(off);
    }
    table.add_x(e.x);
    table.add_z(e.z);
    table.add_level(e.level);
    table.add_distance(e.distance);
    table.add_health(e.health);
    table.add_max_health(e.max_health);
    table.add_in_combat(e.in_combat);
    table.add_animating(e.animating);
    table.add_animation(e.animation);
    table.add_actions(actions_off);
    table.add_reachable(e.reachable);
    table.add_reachable_adj(e.reachable_adj);
    table.add_combat_level(e.combat_level);
    table.add_target_kind(e.target_kind);
    table.add_target_index(e.target_index);
}

fn scene_entity_add_tail_fields<'a: 'b, 'b, A: flatbuffers::Allocator + 'a>(
    table: &mut SceneEntityBuilder<'a, 'b, A>,
    e: &SceneEntityInput<'_>,
    ground_count: Option<i32>,
) {
    if e.size >= 1 {
        table.add_size(e.size);
        table.add_nx(e.nx);
        table.add_nz(e.nz);
    }
    if e.shape != 0 {
        table.add_shape(e.shape);
    }
    if e.angle != 0 {
        table.add_angle(e.angle);
    }
    if let Some(count) = ground_count {
        table.add_ground_count(count);
    }
}

pub(super) fn chat_option_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    o: &ChatOptionInput<'_>,
) -> WIPOffset<ChatOption<'b>> {
    let text_off = b.create_string(o.text);
    let mut table = ChatOptionBuilder::new(b);
    table.add_text(text_off);
    table.add_com_id(o.com_id);
    table.finish()
}

pub(super) fn chat_line_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    l: &ChatLineInput<'_>,
) -> WIPOffset<ChatLine<'b>> {
    let text_off = b.create_string(l.text);
    let username_off = l.username.map(|name| b.create_string(name));
    let mut table = ChatLineBuilder::new(b);
    table.add_seq(l.seq);
    table.add_text(text_off);
    table.add_type_(l.type_);
    if let Some(off) = username_off {
        table.add_username(off);
    }
    table.finish()
}

pub(super) fn widget_text_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    w: &WidgetTextInput<'_>,
) -> WIPOffset<WidgetText<'b>> {
    let text_off = b.create_string(w.text);
    let mut table = WidgetTextBuilder::new(b);
    table.add_component_id(w.component_id);
    table.add_text(text_off);
    table.add_item_count(w.item_count);
    table.finish()
}

pub(super) fn main_modal_texts_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    pair: &MainModalTextsInput<'_>,
) -> WIPOffset<MainModalTexts<'b>> {
    let text_offs = pair
        .texts
        .iter()
        .map(|line| b.create_string(line))
        .collect::<Vec<_>>();
    let texts_off = b.create_vector(&text_offs);
    let mut table = MainModalTextsBuilder::new(b);
    table.add_root(pair.root);
    table.add_texts(texts_off);
    table.finish()
}

/// The puzzle board table. All three inner slots are written unconditionally
/// (including a closed `{ -1, 0, [] }`): the table's presence is the
/// observation, and a half-written board would let the page read rows under
/// a stale identity.
pub(super) fn puzzle_board_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    board: &PuzzleBoardInput<'_>,
) -> WIPOffset<PuzzleBoard<'b>> {
    let item_offs = board
        .items
        .iter()
        .map(|row| row_off(b, row))
        .collect::<Vec<_>>();
    let items_off = b.create_vector(&item_offs);
    let mut table = PuzzleBoardBuilder::new(b);
    table.add_component_id(board.component_id);
    table.add_size(board.size);
    table.add_items(items_off);
    table.finish()
}

/// One navigator-named gate short. `id` and `count` are always written — the
/// row's identity is the id — and the name only when the host obj table
/// resolved one, so a nameless short is never dropped and never invented.
pub(super) fn carry_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    row: &CarryInput<'_>,
) -> WIPOffset<Carry<'b>> {
    let name_off = row.name.map(|name| b.create_string(name));
    let mut table = CarryBuilder::new(b);
    table.add_id(row.id);
    table.add_count(row.count);
    if let Some(off) = name_off {
        table.add_name(off);
    }
    table.finish()
}

pub(super) fn quest_status_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    q: &QuestStatusInput<'_>,
) -> WIPOffset<QuestStatus<'b>> {
    let name_off = b.create_string(q.name);
    let status_off = b.create_string(q.status);
    let mut table = QuestStatusBuilder::new(b);
    table.add_name(name_off);
    table.add_status(status_off);
    // Only a supplied id is written. An absent id omits the slot so the
    // page can tell "no click target" from a real component `0`; never
    // write a sentinel for it.
    if let Some(component_id) = q.component_id {
        table.add_component_id(component_id);
    }
    table.finish()
}

pub(super) fn npc_box_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    row: &NpcBoxInput,
) -> WIPOffset<NpcBox<'b>> {
    let points = row
        .points
        .iter()
        .flat_map(|&(x, y)| [x, y])
        .collect::<Vec<_>>();
    let points_off = b.create_vector(&points);
    let mut table = NpcBoxBuilder::new(b);
    table.add_index(row.index);
    table.add_points(points_off);
    table.finish()
}

pub(super) fn side_tab_iface_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    t: SideTabIfaceInput,
) -> WIPOffset<SideTabIface<'b>> {
    let mut table = SideTabIfaceBuilder::new(b);
    table.add_index(t.index);
    table.add_id(t.id);
    table.finish()
}

fn make_button_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    btn: &MakeButtonInput,
) -> WIPOffset<MakeButton<'b>> {
    let mut table = MakeButtonBuilder::new(b);
    table.add_qty(btn.qty);
    table.add_com_id(btn.com_id);
    table.finish()
}

pub(super) fn make_product_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    p: &MakeProductInput<'_>,
) -> WIPOffset<MakeProduct<'b>> {
    let name_off = b.create_string(p.name);
    let btn_offs = p
        .buttons
        .iter()
        .map(|btn| make_button_off(b, btn))
        .collect::<Vec<_>>();
    let buttons_off = b.create_vector(&btn_offs);
    let mut table = MakeProductBuilder::new(b);
    table.add_object_id(p.object_id);
    table.add_name(name_off);
    table.add_buttons(buttons_off);
    table.finish()
}

pub(super) fn combat_style_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    c: &CombatStyleInput<'_>,
) -> WIPOffset<CombatStyle<'b>> {
    let label_off = b.create_string(c.label);
    let mut table = CombatStyleBuilder::new(b);
    table.add_mode(c.mode);
    table.add_label(label_off);
    table.add_component_id(c.component_id);
    table.finish()
}

pub(super) fn varp_off<'b>(b: &mut FlatBufferBuilder<'b>, v: &VarpInput) -> WIPOffset<Varp<'b>> {
    let mut table = VarpBuilder::new(b);
    table.add_index(v.index);
    table.add_value(v.value);
    table.finish()
}

pub(super) fn bank_stand_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    s: &BankStandInput<'_>,
) -> WIPOffset<BankStand<'b>> {
    let name_off = b.create_string(s.name);
    let kind_off = b.create_string(s.kind);
    let choose_off = s.choose.map(|c| b.create_string(c));
    let mut table = BankStandBuilder::new(b);
    table.add_name(name_off);
    table.add_x(s.x);
    table.add_z(s.z);
    table.add_level(s.level);
    table.add_kind(kind_off);
    table.add_op(s.op);
    if let Some(off) = choose_off {
        table.add_choose(off);
    }
    table.finish()
}

pub(super) fn nearest_booth_table_off<'b>(
    b: &mut FlatBufferBuilder<'b>,
    s: &NearestBoothInput<'_>,
) -> WIPOffset<NearestBooth<'b>> {
    let name_off = b.create_string(s.name);
    let op_off = b.create_string(s.op);
    let mut table = NearestBoothBuilder::new(b);
    table.add_x(s.x);
    table.add_z(s.z);
    table.add_level(s.level);
    table.add_name(name_off);
    table.add_op(op_off);
    table.add_id(s.id);
    table.finish()
}
