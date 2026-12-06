//! The live-frame snapshot posting short circuit: packs the frame's
//! `SnapshotInput` and `NativeFactsInput` borrows and hands them to a
//! continuation. Split from the snapshot root; every item here is JS/Luau
//! snapshot-posting infrastructure. The row groups are built first and held
//! in [`SnapshotRows`] so the posted structs can borrow them for the frame;
//! the precomputed scalar and native facts live in the `facts` module.

#[cfg(any(feature = "js", feature = "luau"))]
use api::snapshot::{GameSnapshot, ItemView};
#[cfg(any(feature = "js", feature = "luau"))]
use nav_planner::world::NavWorld;
#[cfg(any(feature = "js", feature = "luau"))]
use script::native::snapshot_source::{
    BankStandInput, ChatLineInput, ChatOptionInput, CombatStyleInput, GroundItemInput,
    ItemRowInput, MainModalTextsInput, MakeButtonInput, MakeProductInput, NearestBoothInput,
    QuestStatusInput, ReachViewInput, SceneEntityInput, SideTabIfaceInput, SnapshotInput,
    StatInput, TileInput, VarpInput, WidgetTextInput,
};

#[cfg(any(feature = "js", feature = "luau"))]
use super::facts::{build_native_facts, build_scalars, SnapshotScalars};
#[cfg(any(feature = "js", feature = "luau"))]
use super::inventory::{actor_target_wire, build_inv_rows, build_item_rows, ComponentIdMode};
#[cfg(any(feature = "js", feature = "luau"))]
use super::reach::{compute_owned_flood, pack_owned_reach, to_reach_view_input};
#[cfg(any(feature = "js", feature = "luau"))]
use super::route_inspect;
#[cfg(any(feature = "js", feature = "luau"))]
use super::stores::{
    build_banks, build_booths, build_ground_items, build_locs, build_npcs, build_players,
    build_varps, build_widget_facts, build_widget_items_store, SnapshotOwnedStores,
};
use super::PostedWalkOutcome;

/// One frame's snapshot short circuit: the borrowed frame facts plus the
/// navigator-named gate shorts handed to the posting continuation.
#[cfg(any(feature = "js", feature = "luau"))]
pub(crate) struct SnapshotShortsInput<'a> {
    pub(crate) tick: u64,
    pub(crate) here: Option<(i32, i32, i32)>,
    pub(crate) ingame: bool,
    pub(crate) inv: Option<&'a [(i32, i32)]>,
    pub(crate) snapshot: Option<&'a GameSnapshot>,
    pub(crate) obj_names: Option<&'a api::obj_names::ObjNames>,
    pub(crate) world: Option<&'a NavWorld>,
    pub(crate) npc_boxes: Option<&'a [script::native::snapshot_source::NpcBoxInput]>,
    pub(crate) hold: bool,
    pub(crate) ours: bool,
    pub(crate) teleports_enabled: bool,
    pub(crate) withdraw_x_result_seq: u64,
    pub(crate) withdraw_x_result: bool,
    pub(crate) bank_op_result_seq: u64,
    pub(crate) bank_op_result: bool,
    pub(crate) canlight: Option<&'a [u64]>,
    pub(crate) walk_outcome: PostedWalkOutcome,
    pub(crate) door_crossing: Option<script::native::snapshot_source::DoorCrossingInput<'a>>,
    pub(crate) walk_missing_carry: &'a [script::native::snapshot_source::CarryInput<'a>],
    pub(crate) inspect: route_inspect::PostedInspect,
    pub(crate) bank_selection: script::native::snapshot_source::BankSelectionInput,
    pub(crate) precomputed_reach: Option<&'a api::query::ReachQueryView>,
    pub(crate) precomputed_flood: Option<&'a api::query::ReachFlood>,
    pub(crate) reach_stamp: u64,
    pub(crate) guardian_active_event: Option<&'a str>,
}

/// The frame's item-pack rows: inventory, bank, equipment, trade, shop, main
/// make and puzzle-board packs, each with its op rows.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) struct ItemGroup<'a> {
    inv: Vec<ItemRowInput<'a>>,
    bank: Vec<ItemRowInput<'a>>,
    bank_side: Vec<ItemRowInput<'a>>,
    equipment: Vec<ItemRowInput<'a>>,
    trade_mine: Vec<ItemRowInput<'a>>,
    trade_theirs: Vec<ItemRowInput<'a>>,
    trade_side: Vec<ItemRowInput<'a>>,
    pub(super) shop_player_rows: Vec<ItemRowInput<'a>>,
    pub(super) main_make_rows: Vec<ItemRowInput<'a>>,
    shop_stock: Vec<ItemRowInput<'a>>,
    pub(super) puzzle_board_items_store: Vec<ItemRowInput<'a>>,
}

/// The frame's scene-entity rows: npcs, locs, players and ground items.
#[cfg(any(feature = "js", feature = "luau"))]
struct EntityGroup<'a> {
    npcs: Vec<SceneEntityInput<'a>>,
    locs: Vec<SceneEntityInput<'a>>,
    players: Vec<SceneEntityInput<'a>>,
    ground: Vec<GroundItemInput<'a>>,
}

/// The frame's widget rows plus the owned-store-backed interface rows: widget
/// text/items/facts, side-tab ifaces, spell buttons, combat styles and make
/// products.
#[cfg(any(feature = "js", feature = "luau"))]
struct WidgetGroup<'a> {
    widgets: Vec<WidgetTextInput<'a>>,
    side_tab_ifaces: Vec<SideTabIfaceInput>,
    spell_buttons: Vec<CombatStyleInput<'a>>,
    combat_styles: Vec<CombatStyleInput<'a>>,
    make_products: Vec<MakeProductInput<'a>>,
}

/// The frame's remaining fact rows: stats, chat, varps, booths, banks, quest
/// statuses, modal texts, menu entries and the client adapter.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) struct MiscGroup<'a> {
    stats: Option<Vec<StatInput<'a>>>,
    chat_options: Option<Vec<ChatOptionInput<'a>>>,
    varps: Option<Vec<VarpInput>>,
    booths: Option<Vec<TileInput>>,
    banks: Option<Vec<BankStandInput<'a>>>,
    chat_lines: Vec<ChatLineInput<'a>>,
    pub(super) quest_statuses: Vec<QuestStatusInput<'a>>,
    pub(super) main_modal_texts: Option<MainModalTextsInput<'a>>,
    pub(super) menu_entries: Vec<&'a str>,
}

/// Every row group and derived scalar one frame's `SnapshotInput` and
/// `NativeFactsInput` borrow. Held in the caller's frame so the borrows
/// outlive the posted structs.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) struct SnapshotRows<'a> {
    pub(super) items: ItemGroup<'a>,
    entities: EntityGroup<'a>,
    widgets: WidgetGroup<'a>,
    pub(super) misc: MiscGroup<'a>,
    scalars: SnapshotScalars<'a>,
    my_name: Option<&'a str>,
    in_combat: bool,
    attacked_by_player: bool,
    self_target_kind: i32,
    self_target_index: i32,
    animating: bool,
    here_tile: Option<TileInput>,
    reach: ReachViewInput<'a>,
    pub(super) modals: Option<&'a api::snapshot::ModalView>,
    pub(super) local: Option<&'a api::snapshot::LocalPlayerView>,
    pub(super) latest_hops: Vec<script::native::snapshot_source::InspectHopInput<'a>>,
    pub(super) prev_hops: Vec<script::native::snapshot_source::InspectHopInput<'a>>,
}

/// The frame's item-pack rows.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_item_group<'a>(
    input: &SnapshotShortsInput<'a>,
    stores: &'a SnapshotOwnedStores,
) -> ItemGroup<'a> {
    let snapshot = input.snapshot;
    let obj_names = input.obj_names;
    ItemGroup {
        inv: build_inv_rows(snapshot, &stores.inv_ops, input.inv, obj_names),
        bank: item_rows_from(
            snapshot,
            &stores.bank_ops,
            obj_names,
            ComponentIdMode::Keep,
            |s| s.bank(),
        ),
        bank_side: item_rows_from(
            snapshot,
            &stores.bank_side_ops,
            obj_names,
            ComponentIdMode::Keep,
            |s| s.bank_side(),
        ),
        equipment: item_rows_from(
            snapshot,
            &stores.equip_ops,
            obj_names,
            ComponentIdMode::Omit,
            |s| s.equipment(),
        ),
        trade_mine: item_rows_from(
            snapshot,
            &stores.trade_mine_ops,
            obj_names,
            ComponentIdMode::Keep,
            |s| s.trade().my_offer.as_slice(),
        ),
        trade_theirs: item_rows_from(
            snapshot,
            &stores.trade_theirs_ops,
            obj_names,
            ComponentIdMode::Keep,
            |s| s.trade().their_offer.as_slice(),
        ),
        trade_side: item_rows_from(
            snapshot,
            &stores.trade_side_ops,
            obj_names,
            ComponentIdMode::Keep,
            |s| s.trade().side_pack.as_slice(),
        ),
        shop_player_rows: item_rows_from(
            snapshot,
            &stores.shop_player_ops,
            obj_names,
            ComponentIdMode::Keep,
            |s| s.shop().player.as_slice(),
        ),
        main_make_rows: item_rows_from(
            snapshot,
            &stores.main_make_ops,
            obj_names,
            ComponentIdMode::Keep,
            |s| s.main_make(),
        ),
        shop_stock: item_rows_from(
            snapshot,
            &stores.shop_stock_ops,
            obj_names,
            ComponentIdMode::Keep,
            |s| s.shop().stock.as_slice(),
        ),
        puzzle_board_items_store: item_rows_from(
            snapshot,
            &stores.puzzle_board_ops,
            obj_names,
            ComponentIdMode::Keep,
            |s| s.puzzle_board().items,
        ),
    }
}

/// One item-pack row group: the snapshot field's rows paired with the matching
/// owned op rows, or empty when the frame carries no snapshot.
#[cfg(any(feature = "js", feature = "luau"))]
fn item_rows_from<'a, F>(
    snapshot: Option<&'a GameSnapshot>,
    ops: &'a [Vec<String>],
    obj_names: Option<&'a api::obj_names::ObjNames>,
    mode: ComponentIdMode,
    field: F,
) -> Vec<ItemRowInput<'a>>
where
    F: FnOnce(&'a GameSnapshot) -> &'a [ItemView],
{
    snapshot
        .map(|s| build_item_rows(field(s), ops, obj_names, mode))
        .unwrap_or_default()
}

/// The frame's scene-entity rows.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_entity_group<'a>(
    input: &SnapshotShortsInput<'a>,
    stores: &'a SnapshotOwnedStores,
    reach_pack: &api::query::ReachQueryView,
) -> EntityGroup<'a> {
    let snapshot = input.snapshot;
    EntityGroup {
        npcs: snapshot
            .map(|s| build_npcs(s, &stores.npc_actions, reach_pack))
            .unwrap_or_default(),
        locs: snapshot
            .map(|s| build_locs(s, &stores.loc_actions, reach_pack))
            .unwrap_or_default(),
        players: snapshot
            .map(|s| build_players(s, &stores.player_actions, reach_pack))
            .unwrap_or_default(),
        ground: snapshot
            .map(|s| build_ground_items(s, &stores.ground_actions, reach_pack, input.obj_names))
            .unwrap_or_default(),
    }
}

/// The frame's widget rows and the owned-store-backed interface rows.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_widget_group<'a>(
    input: &SnapshotShortsInput<'a>,
    stores: &'a SnapshotOwnedStores,
) -> WidgetGroup<'a> {
    let snapshot = input.snapshot;
    WidgetGroup {
        widgets: stores.widgets.iter().map(widget_text_input).collect(),
        side_tab_ifaces: snapshot.map(side_tab_iface_inputs).unwrap_or_default(),
        spell_buttons: stores
            .spells
            .as_ref()
            .map(|rows| spell_button_inputs(rows))
            .unwrap_or_default(),
        combat_styles: stores
            .combat_styles
            .as_ref()
            .map(|labels| combat_style_inputs(labels))
            .unwrap_or_default(),
        make_products: snapshot
            .map(|s| make_product_inputs(s, &stores.make_buttons))
            .unwrap_or_default(),
    }
}

/// One widget-text row from the owned widget store.
#[cfg(any(feature = "js", feature = "luau"))]
fn widget_text_input((component_id, text, item_count): &(i32, String, i32)) -> WidgetTextInput<'_> {
    WidgetTextInput {
        component_id: *component_id,
        text,
        item_count: *item_count,
    }
}

/// The side-tab iface rows: each tab's index and root component id.
#[cfg(any(feature = "js", feature = "luau"))]
fn side_tab_iface_inputs(s: &GameSnapshot) -> Vec<SideTabIfaceInput> {
    s.side_tabs()
        .iter()
        .map(|t| SideTabIfaceInput {
            index: t.index,
            id: t.root_component_id,
        })
        .collect()
}

/// The spell-button rows from the owned spell store.
#[cfg(any(feature = "js", feature = "luau"))]
fn spell_button_inputs(rows: &[(String, i32)]) -> Vec<CombatStyleInput<'_>> {
    rows.iter()
        .map(|(label, component_id)| CombatStyleInput {
            mode: 0,
            label,
            component_id: *component_id,
        })
        .collect()
}

/// The combat-style rows from the owned style store.
#[cfg(any(feature = "js", feature = "luau"))]
fn combat_style_inputs(
    labels: &[api::query::widget_search::CombatStyleLabel],
) -> Vec<CombatStyleInput<'_>> {
    labels
        .iter()
        .map(|l| CombatStyleInput {
            mode: l.mode,
            label: &l.label,
            component_id: l.component_id,
        })
        .collect()
}

/// The make-product rows, pairing each decoded product with its owned buttons.
#[cfg(any(feature = "js", feature = "luau"))]
fn make_product_inputs<'a>(
    s: &'a GameSnapshot,
    make_buttons: &'a [Vec<MakeButtonInput>],
) -> Vec<MakeProductInput<'a>> {
    s.make_products()
        .iter()
        .enumerate()
        .map(|(i, p)| MakeProductInput {
            object_id: p.object_id,
            name: p.name.as_str(),
            buttons: &make_buttons[i],
        })
        .collect()
}

/// The frame's remaining fact rows.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_misc_group<'a>(
    input: &SnapshotShortsInput<'a>,
    world: Option<&'a NavWorld>,
) -> MiscGroup<'a> {
    let snapshot = input.snapshot;
    let quest_statuses = snapshot.map(quest_status_inputs).unwrap_or_default();
    let modals = snapshot.map(|s| s.modals());
    // The main modal's paired TYPE_TEXT walk, copied from the same rebuild
    // that set `modals.main`: this root is the integer `main_modal_id`
    // already posts, and the lines are that root's walk. `None` (no
    // snapshot) is "not supplied" — not a closed modal. A closed modal is
    // `Some` with root -1 and no lines.
    let main_modal_texts = modals.map(|m| MainModalTextsInput {
        root: m.main,
        texts: main_modal_texts_for(snapshot),
    });
    let menu_entries: Vec<&str> = snapshot.map(menu_entry_inputs).unwrap_or_default();
    MiscGroup {
        stats: snapshot.map(stat_inputs),
        chat_options: snapshot.map(chat_option_inputs),
        varps: snapshot.map(build_varps),
        booths: snapshot.map(build_booths),
        banks: world.map(build_banks),
        chat_lines: snapshot.map(chat_line_inputs).unwrap_or_default(),
        quest_statuses,
        main_modal_texts,
        menu_entries,
    }
}

/// The main modal's TYPE_TEXT lines: the snapshot's texts, or empty when no
/// snapshot is present.
#[cfg(any(feature = "js", feature = "luau"))]
fn main_modal_texts_for(snapshot: Option<&GameSnapshot>) -> &[String] {
    snapshot.map(|s| s.main_modal_texts()).unwrap_or(&[])
}

/// The quest-status rows: name, status and the walked TYPE_TEXT id that is the
/// row's click target.
#[cfg(any(feature = "js", feature = "luau"))]
fn quest_status_inputs(s: &GameSnapshot) -> Vec<QuestStatusInput<'_>> {
    s.quest_statuses()
        .iter()
        .map(|quest| QuestStatusInput {
            name: quest.name.as_str(),
            status: quest.status().as_str(),
            // The walked TYPE_TEXT id: the row's click target. The
            // host walk always has one on a posted row.
            component_id: Some(quest.component_id),
        })
        .collect()
}

/// The skill-stat rows, one per stat the snapshot decoded.
#[cfg(any(feature = "js", feature = "luau"))]
fn stat_inputs(s: &GameSnapshot) -> Vec<StatInput<'_>> {
    s.stats()
        .iter()
        .map(|st| StatInput {
            index: st.index,
            name: &st.name,
            xp: st.xp,
            base: st.base,
            effective: st.effective,
        })
        .collect::<Vec<_>>()
}

/// The open chat-option rows: display text and component id.
#[cfg(any(feature = "js", feature = "luau"))]
fn chat_option_inputs(s: &GameSnapshot) -> Vec<ChatOptionInput<'_>> {
    s.chat_options()
        .iter()
        .map(|o| ChatOptionInput {
            text: &o.text,
            com_id: o.component_id,
        })
        .collect::<Vec<_>>()
}

/// The decoded chat lines, in snapshot order.
#[cfg(any(feature = "js", feature = "luau"))]
fn chat_line_inputs(s: &GameSnapshot) -> Vec<ChatLineInput<'_>> {
    s.chat_lines()
        .iter()
        .map(|l| ChatLineInput {
            seq: l.sequence,
            text: l.text.as_str(),
            type_: l.type_,
            username: l.username.as_deref(),
        })
        .collect()
}

/// The menu entries as borrowed string slices.
#[cfg(any(feature = "js", feature = "luau"))]
fn menu_entry_inputs(s: &GameSnapshot) -> Vec<&'_ str> {
    s.menu_entries().iter().map(String::as_str).collect()
}

/// Build every row group and derived scalar for one frame.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_snapshot_rows<'a>(
    input: &'a SnapshotShortsInput<'a>,
    stores: &'a SnapshotOwnedStores,
    reach_pack: &api::query::ReachQueryView,
    reach: ReachViewInput<'a>,
    here: Option<(i32, i32, i32)>,
    world: Option<&'a NavWorld>,
) -> SnapshotRows<'a> {
    let items = build_item_group(input, stores);
    let entities = build_entity_group(input, stores, reach_pack);
    let widgets = build_widget_group(input, stores);
    let misc = build_misc_group(input, world);
    let local = input.snapshot.and_then(|s| s.local_player());
    let modals = input.snapshot.map(|s| s.modals());
    let scalars = build_scalars(input.snapshot, modals, local);
    let latest_hops = input
        .inspect
        .latest
        .as_ref()
        .map(|t| route_inspect::hop_inputs(&t.hops))
        .unwrap_or_default();
    let prev_hops = input
        .inspect
        .prev
        .as_ref()
        .map(|t| route_inspect::hop_inputs(&t.hops))
        .unwrap_or_default();
    SnapshotRows {
        items,
        entities,
        widgets,
        misc,
        scalars,
        my_name: local.and_then(|lp| lp.player.actor.name.as_deref()),
        in_combat: local.is_some_and(|lp| lp.player.actor.in_combat),
        attacked_by_player: local
            .is_some_and(|lp| api::snapshot::attacked_by_player(lp.player.actor.face_entity)),
        self_target_kind: {
            actor_target_wire(local.and_then(|lp| lp.player.actor.target.as_ref())).0
        },
        self_target_index: {
            actor_target_wire(local.and_then(|lp| lp.player.actor.target.as_ref())).1
        },
        animating: local
            .is_some_and(|lp| lp.player.actor.moving || lp.player.actor.animation != -1),
        here_tile: here.map(|(x, z, level)| TileInput { x, z, level }),
        reach,
        modals,
        local,
        latest_hops,
        prev_hops,
    }
}

/// Packs the live frame's snapshot input and navigator-named gate shorts.
/// The rows are a borrow of THIS frame and are handed to `f`
/// inside the facts it already receives, because a caller cannot attach them
/// through the closure itself: that parameter is higher-ranked, so a borrow of
/// the caller's frame could never satisfy it.
#[cfg(any(feature = "js", feature = "luau"))]
pub(crate) fn with_script_snapshot_input_shorts<R>(
    input: SnapshotShortsInput<'_>,
    f: impl FnOnce(
        &script::native::snapshot_source::SnapshotInput<'_>,
        script::native::snapshot_source::NativeFactsInput<'_>,
    ) -> R,
) -> R {
    let owned_flood = if input.precomputed_reach.is_none() {
        compute_owned_flood(input.snapshot, input.here)
    } else {
        None
    };
    let flood = if input.precomputed_reach.is_some() {
        input.precomputed_flood
    } else {
        owned_flood.as_ref()
    };
    let owned_reach = match input.precomputed_reach {
        Some(_) => None,
        None => Some(pack_owned_reach(
            input.snapshot,
            flood,
            input.world,
            input.canlight,
        )),
    };
    let reach_pack: &api::query::ReachQueryView = match input.precomputed_reach {
        Some(view) => view,
        None => owned_reach
            .as_ref()
            .expect("owned reach packed when precomputed_reach is None"),
    };
    let reach = to_reach_view_input(reach_pack, input.reach_stamp);
    let stores = SnapshotOwnedStores::build(input.snapshot, input.here, flood);
    let widget_items_store =
        build_widget_items_store(input.snapshot, &stores.widget_item_ops, input.obj_names);
    let widget_facts = build_widget_facts(input.snapshot, &widget_items_store);
    let rows = build_snapshot_rows(&input, &stores, reach_pack, reach, input.here, input.world);
    let native = build_native_facts(&input, &rows, &stores, &widget_facts);
    let snapshot_input = build_snapshot_input(&input, &rows);
    f(&snapshot_input, native)
}

/// Assemble the frame's `SnapshotInput` from the precomputed rows and scalars.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_snapshot_input<'a>(
    input: &SnapshotShortsInput<'a>,
    rows: &'a SnapshotRows<'a>,
) -> SnapshotInput<'a> {
    let nearest_booth = input.snapshot.and_then(nearest_booth_input);
    SnapshotInput {
        tick: input.tick,
        here: rows.here_tile,
        ingame: input.ingame,
        walk_outcome_cancel_reason: input.walk_outcome.cancel_reason,
        user_move_intent_seq: input.walk_outcome.user_move_intent_seq,
        inv: &rows.items.inv,
        inv_size: rows.scalars.inv_bank.inv_size,
        stats: rows.misc.stats.as_deref().unwrap_or(&[]),
        booths: rows.misc.booths.as_deref().unwrap_or(&[]),
        nearest_booth,
        banks: rows.misc.banks.as_deref().unwrap_or(&[]),
        bank: &rows.items.bank,
        bank_side: &rows.items.bank_side,
        bank_open: rows.scalars.inv_bank.bank_open,
        bank_loaded: rows.scalars.inv_bank.bank_loaded,
        bank_generation: rows.scalars.inv_bank.bank_generation,
        count_dialog_open: rows.scalars.inv_bank.count_dialog_open,
        withdraw_x_result_seq: input.withdraw_x_result_seq,
        withdraw_x_result: input.withdraw_x_result,
        hold: input.hold,
        ours: input.ours,
        npcs: &rows.entities.npcs,
        bank_op_result_seq: input.bank_op_result_seq,
        bank_op_result: input.bank_op_result,
        locs: &rows.entities.locs,
        players: &rows.entities.players,
        ground: &rows.entities.ground,
        equipment: &rows.items.equipment,
        chat_open: rows.scalars.chat_run.chat_open,
        chat_continue: rows.scalars.chat_run.chat_continue,
        chat_text: rows.scalars.chat_run.chat_text,
        chat_options: rows.misc.chat_options.as_deref().unwrap_or(&[]),
        side_tab: rows.scalars.chat_run.side_tab,
        varps: rows.misc.varps.as_deref().unwrap_or(&[]),
        combat_styles: &rows.widgets.combat_styles,
        run_energy: rows.scalars.chat_run.run_energy,
        run_enabled: rows.scalars.chat_run.run_enabled,
        retaliate_enabled: rows.scalars.chat_run.retaliate_enabled,
        my_name: rows.my_name,
        in_combat: rows.in_combat,
        animating: rows.animating,
        main_modal_id: rows.scalars.chat_run.main_modal_id,
        chat_modal_id: rows.scalars.chat_run.chat_modal_id,
        make_products: &rows.widgets.make_products,
        side_tab_ifaces: &rows.widgets.side_tab_ifaces,
        spell_buttons: &rows.widgets.spell_buttons,
        chat_lines: &rows.misc.chat_lines,
        bank_note_on: rows.scalars.inv_bank.bank_note_on,
        bank_note_off: rows.scalars.inv_bank.bank_note_off,
        scene_state: rows.scalars.inv_bank.scene_state,
        weight: rows.scalars.trade_misc.weight,
        combat_level: rows.scalars.trade_misc.combat_level,
        camera_yaw: rows.scalars.trade_misc.camera_yaw,
        camera_pitch: rows.scalars.trade_misc.camera_pitch,
        teleports_enabled: input.teleports_enabled,
        self_slot: rows.scalars.trade_misc.self_slot,
        trade_offer_open: rows.scalars.trade_misc.trade_offer_open,
        trade_confirm_open: rows.scalars.trade_misc.trade_confirm_open,
        trade_partner: rows.scalars.trade_misc.trade_partner,
        trade_mine: &rows.items.trade_mine,
        trade_theirs: &rows.items.trade_theirs,
        trade_side: &rows.items.trade_side,
        trade_accept_id: rows.scalars.trade_misc.trade_accept_id,
        trade_decline_id: rows.scalars.trade_misc.trade_decline_id,
        shop_open: rows.scalars.trade_misc.shop_open,
        shop_stock: &rows.items.shop_stock,
        reach: rows.reach,
        attacked_by_player: rows.attacked_by_player,
        self_target_kind: rows.self_target_kind,
        self_target_index: rows.self_target_index,
        widgets: &rows.widgets.widgets,
    }
}

/// The nearest "Use-quickly" bank booth, when the snapshot decoded one.
#[cfg(any(feature = "js", feature = "luau"))]
fn nearest_booth_input(s: &GameSnapshot) -> Option<NearestBoothInput<'_>> {
    s.nearest_use_quickly_booth().map(|loc| NearestBoothInput {
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        id: loc.id,
        name: loc.name.as_deref().unwrap_or("Bank booth"),
        op: "Use-quickly",
    })
}
