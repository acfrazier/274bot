//! The live-frame snapshot posting short circuit: packs the frame's
//! `SnapshotInput` and `NativeFactsInput` borrows and hands them to a
//! continuation. Split from the snapshot root; every item here is JS/Luau
//! snapshot-posting infrastructure. The row groups are built first and held
//! in [`SnapshotRows`] so the posted structs can borrow them for the frame.

#[cfg(any(feature = "js", feature = "luau"))]
use api::snapshot::GameSnapshot;
#[cfg(any(feature = "js", feature = "luau"))]
use nav_planner::world::NavWorld;
#[cfg(any(feature = "js", feature = "luau"))]
use script::native::snapshot_source::{
    BankStandInput, ChatLineInput, ChatOptionInput, CombatStyleInput, GroundItemInput,
    ItemRowInput, MainModalTextsInput, MakeProductInput, NativeFactsInput, NearestBoothInput,
    QuestStatusInput, ReachViewInput, SceneEntityInput, SideTabIfaceInput, SnapshotInput,
    StatInput, TileInput, VarpInput, WidgetFactInput, WidgetTextInput,
};

#[cfg(any(feature = "js", feature = "luau"))]
use super::inventory::{actor_target_wire, build_inv_rows, build_item_rows, ComponentIdMode};
#[cfg(any(feature = "js", feature = "luau"))]
use super::reach::{compute_owned_flood, pack_owned_reach, to_reach_view_input};
#[cfg(any(feature = "js", feature = "luau"))]
use super::route_inspect;
#[cfg(any(feature = "js", feature = "luau"))]
use super::stores::{
    build_banks, build_booths, build_client_adapter, build_collision_view, build_ground_items,
    build_locs, build_npcs, build_players, build_route_inspect, build_varps, build_widget_facts,
    build_widget_items_store, SnapshotOwnedStores,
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
struct ItemGroup<'a> {
    inv: Vec<ItemRowInput<'a>>,
    bank: Vec<ItemRowInput<'a>>,
    bank_side: Vec<ItemRowInput<'a>>,
    equipment: Vec<ItemRowInput<'a>>,
    trade_mine: Vec<ItemRowInput<'a>>,
    trade_theirs: Vec<ItemRowInput<'a>>,
    trade_side: Vec<ItemRowInput<'a>>,
    shop_player_rows: Vec<ItemRowInput<'a>>,
    main_make_rows: Vec<ItemRowInput<'a>>,
    shop_stock: Vec<ItemRowInput<'a>>,
    puzzle_board_items_store: Vec<ItemRowInput<'a>>,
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
struct MiscGroup<'a> {
    stats: Option<Vec<StatInput<'a>>>,
    chat_options: Option<Vec<ChatOptionInput<'a>>>,
    varps: Option<Vec<VarpInput>>,
    booths: Option<Vec<TileInput>>,
    banks: Option<Vec<BankStandInput<'a>>>,
    chat_lines: Vec<ChatLineInput<'a>>,
    quest_statuses: Vec<QuestStatusInput<'a>>,
    main_modal_texts: Option<MainModalTextsInput<'a>>,
    menu_entries: Vec<&'a str>,
}

/// Every row group and derived scalar one frame's `SnapshotInput` and
/// `NativeFactsInput` borrow. Held in the caller's frame so the borrows
/// outlive the posted structs.
#[cfg(any(feature = "js", feature = "luau"))]
struct SnapshotRows<'a> {
    items: ItemGroup<'a>,
    entities: EntityGroup<'a>,
    widgets: WidgetGroup<'a>,
    misc: MiscGroup<'a>,
    scalars: SnapshotScalars<'a>,
    my_name: Option<&'a str>,
    in_combat: bool,
    attacked_by_player: bool,
    self_target_kind: i32,
    self_target_index: i32,
    animating: bool,
    here_tile: Option<TileInput>,
    reach: ReachViewInput<'a>,
    modals: Option<&'a api::snapshot::ModalView>,
    local: Option<&'a api::snapshot::LocalPlayerView>,
    latest_hops: Vec<script::native::snapshot_source::InspectHopInput<'a>>,
    prev_hops: Vec<script::native::snapshot_source::InspectHopInput<'a>>,
}

/// The frame's item-pack rows.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_item_group<'a>(
    input: &SnapshotShortsInput<'a>,
    stores: &'a SnapshotOwnedStores,
) -> ItemGroup<'a> {
    let snapshot = input.snapshot;
    let obj_names = input.obj_names;
    let shop_player_rows = snapshot
        .map(|s| {
            build_item_rows(
                &s.shop().player,
                &stores.shop_player_ops,
                obj_names,
                ComponentIdMode::Keep,
            )
        })
        .unwrap_or_default();
    let main_make_rows = snapshot
        .map(|s| {
            build_item_rows(
                s.main_make(),
                &stores.main_make_ops,
                obj_names,
                ComponentIdMode::Keep,
            )
        })
        .unwrap_or_default();
    ItemGroup {
        inv: build_inv_rows(snapshot, &stores.inv_ops, input.inv, obj_names),
        bank: snapshot
            .map(|s| build_item_rows(s.bank(), &stores.bank_ops, obj_names, ComponentIdMode::Keep))
            .unwrap_or_default(),
        bank_side: snapshot
            .map(|s| {
                build_item_rows(
                    s.bank_side(),
                    &stores.bank_side_ops,
                    obj_names,
                    ComponentIdMode::Keep,
                )
            })
            .unwrap_or_default(),
        equipment: snapshot
            .map(|s| {
                build_item_rows(
                    s.equipment(),
                    &stores.equip_ops,
                    obj_names,
                    ComponentIdMode::Omit,
                )
            })
            .unwrap_or_default(),
        trade_mine: snapshot
            .map(|s| {
                build_item_rows(
                    &s.trade().my_offer,
                    &stores.trade_mine_ops,
                    obj_names,
                    ComponentIdMode::Keep,
                )
            })
            .unwrap_or_default(),
        trade_theirs: snapshot
            .map(|s| {
                build_item_rows(
                    &s.trade().their_offer,
                    &stores.trade_theirs_ops,
                    obj_names,
                    ComponentIdMode::Keep,
                )
            })
            .unwrap_or_default(),
        trade_side: snapshot
            .map(|s| {
                build_item_rows(
                    &s.trade().side_pack,
                    &stores.trade_side_ops,
                    obj_names,
                    ComponentIdMode::Keep,
                )
            })
            .unwrap_or_default(),
        shop_player_rows,
        main_make_rows,
        shop_stock: snapshot
            .map(|s| {
                build_item_rows(
                    &s.shop().stock,
                    &stores.shop_stock_ops,
                    obj_names,
                    ComponentIdMode::Keep,
                )
            })
            .unwrap_or_default(),
        puzzle_board_items_store: snapshot
            .map(|s| {
                build_item_rows(
                    s.puzzle_board().items,
                    &stores.puzzle_board_ops,
                    obj_names,
                    ComponentIdMode::Keep,
                )
            })
            .unwrap_or_default(),
    }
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
        widgets: stores
            .widgets
            .iter()
            .map(|(component_id, text, item_count)| WidgetTextInput {
                component_id: *component_id,
                text,
                item_count: *item_count,
            })
            .collect(),
        side_tab_ifaces: snapshot
            .map(|s| {
                s.side_tabs()
                    .iter()
                    .map(|t| SideTabIfaceInput {
                        index: t.index,
                        id: t.root_component_id,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        spell_buttons: stores
            .spells
            .as_ref()
            .map(|rows| {
                rows.iter()
                    .map(|(label, component_id)| CombatStyleInput {
                        mode: 0,
                        label,
                        component_id: *component_id,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        combat_styles: stores
            .combat_styles
            .as_ref()
            .map(|labels| {
                labels
                    .iter()
                    .map(|l| CombatStyleInput {
                        mode: l.mode,
                        label: &l.label,
                        component_id: l.component_id,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        make_products: snapshot
            .map(|s| {
                s.make_products()
                    .iter()
                    .enumerate()
                    .map(|(i, p)| MakeProductInput {
                        object_id: p.object_id,
                        name: p.name.as_str(),
                        buttons: &stores.make_buttons[i],
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// The frame's remaining fact rows.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_misc_group<'a>(
    input: &SnapshotShortsInput<'a>,
    world: Option<&'a NavWorld>,
) -> MiscGroup<'a> {
    let snapshot = input.snapshot;
    let quest_statuses = snapshot
        .map(|s| {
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
        })
        .unwrap_or_default();
    let modals = snapshot.map(|s| s.modals());
    // The main modal's paired TYPE_TEXT walk, copied from the same rebuild
    // that set `modals.main`: this root is the integer `main_modal_id`
    // already posts, and the lines are that root's walk. `None` (no
    // snapshot) is "not supplied" — not a closed modal. A closed modal is
    // `Some` with root -1 and no lines.
    let main_modal_texts = modals.map(|m| MainModalTextsInput {
        root: m.main,
        texts: snapshot.map(|s| s.main_modal_texts()).unwrap_or(&[]),
    });
    let menu_entries: Vec<&str> = snapshot
        .map(|s| s.menu_entries().iter().map(String::as_str).collect())
        .unwrap_or_default();
    MiscGroup {
        stats: snapshot.map(|s| {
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
        }),
        chat_options: snapshot.map(|s| {
            s.chat_options()
                .iter()
                .map(|o| ChatOptionInput {
                    text: &o.text,
                    com_id: o.component_id,
                })
                .collect::<Vec<_>>()
        }),
        varps: snapshot.map(build_varps),
        booths: snapshot.map(build_booths),
        banks: world.map(build_banks),
        chat_lines: snapshot
            .map(|s| {
                s.chat_lines()
                    .iter()
                    .map(|l| ChatLineInput {
                        seq: l.sequence,
                        text: l.text.as_str(),
                        type_: l.type_,
                        username: l.username.as_deref(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        quest_statuses,
        main_modal_texts,
        menu_entries,
    }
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

/// Inventory/bank/scene scalar facts, precomputed from the snapshot so the
/// posted `SnapshotInput` only reads them.
#[cfg(any(feature = "js", feature = "luau"))]
struct InvBankScalars {
    inv_size: i32,
    bank_open: bool,
    bank_loaded: bool,
    bank_generation: u64,
    count_dialog_open: bool,
    bank_note_on: i32,
    bank_note_off: i32,
    scene_state: i32,
}

/// Chat/run/modal scalar facts, precomputed from the snapshot.
#[cfg(any(feature = "js", feature = "luau"))]
struct ChatRunScalars<'a> {
    chat_open: bool,
    chat_continue: bool,
    chat_text: Option<&'a str>,
    side_tab: i32,
    run_energy: i32,
    run_enabled: bool,
    retaliate_enabled: bool,
    main_modal_id: i32,
    chat_modal_id: i32,
}

/// Trade/camera/misc scalar facts, precomputed from the snapshot.
#[cfg(any(feature = "js", feature = "luau"))]
struct TradeMiscScalars<'a> {
    weight: i32,
    combat_level: i32,
    camera_yaw: i32,
    camera_pitch: i32,
    self_slot: i32,
    trade_offer_open: bool,
    trade_confirm_open: bool,
    trade_partner: Option<&'a str>,
    trade_accept_id: i32,
    trade_decline_id: i32,
    shop_open: bool,
}

/// The frame's precomputed snapshot scalar facts.
#[cfg(any(feature = "js", feature = "luau"))]
struct SnapshotScalars<'a> {
    inv_bank: InvBankScalars,
    chat_run: ChatRunScalars<'a>,
    trade_misc: TradeMiscScalars<'a>,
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
    let nearest_booth = input.snapshot.and_then(|s| {
        s.nearest_use_quickly_booth().map(|loc| NearestBoothInput {
            x: loc.tile.x,
            z: loc.tile.z,
            level: loc.tile.level,
            id: loc.id,
            name: loc.name.as_deref().unwrap_or("Bank booth"),
            op: "Use-quickly",
        })
    });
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

/// Precompute the frame's snapshot scalar facts.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_scalars<'a>(
    snapshot: Option<&'a GameSnapshot>,
    modals: Option<&'a api::snapshot::ModalView>,
    local: Option<&'a api::snapshot::LocalPlayerView>,
) -> SnapshotScalars<'a> {
    SnapshotScalars {
        inv_bank: build_inv_bank_scalars(snapshot),
        chat_run: build_chat_run_scalars(snapshot, modals),
        trade_misc: build_trade_misc_scalars(snapshot, local),
    }
}

/// Inventory/bank/scene scalars from the snapshot.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_inv_bank_scalars(snapshot: Option<&GameSnapshot>) -> InvBankScalars {
    InvBankScalars {
        inv_size: snapshot.map_or(0, |s| s.inventory_size()),
        bank_open: snapshot.is_some_and(|s| s.bank_component_id() != -1),
        bank_loaded: snapshot.is_some_and(GameSnapshot::bank_loaded),
        bank_generation: snapshot.map_or(0, GameSnapshot::bank_session_generation),
        count_dialog_open: snapshot.is_some_and(GameSnapshot::count_dialog_open),
        bank_note_on: snapshot
            .and_then(|s| s.bank_note_controls())
            .map(|c| c.on_component_id)
            .unwrap_or(-1),
        bank_note_off: snapshot
            .and_then(|s| s.bank_note_controls())
            .map(|c| c.off_component_id)
            .unwrap_or(-1),
        scene_state: snapshot.map_or(0, |s| s.scene_state()),
    }
}

/// Chat/run/modal scalars from the snapshot and its modal view.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_chat_run_scalars<'a>(
    snapshot: Option<&'a GameSnapshot>,
    modals: Option<&'a api::snapshot::ModalView>,
) -> ChatRunScalars<'a> {
    ChatRunScalars {
        chat_open: modals.is_some_and(|m| m.chat != -1),
        chat_continue: snapshot.is_some_and(|s| s.chat_continue_component_id() != -1),
        chat_text: snapshot.and_then(|s| s.chat()),
        side_tab: snapshot.map(|s| s.active_side_tab()).unwrap_or(-1),
        run_energy: snapshot.map(|s| s.runenergy()).unwrap_or(0),
        run_enabled: snapshot.is_some_and(|s| api::snapshot::ReadContext::new(s).varp(173) != 0),
        retaliate_enabled: snapshot
            .is_some_and(|s| api::snapshot::ReadContext::new(s).varp(172) == 0),
        main_modal_id: modals.map(|m| m.main).unwrap_or(-1),
        chat_modal_id: modals.map(|m| m.chat).unwrap_or(-1),
    }
}

/// Trade/camera/misc scalars from the snapshot and the local player.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_trade_misc_scalars<'a>(
    snapshot: Option<&'a GameSnapshot>,
    local: Option<&'a api::snapshot::LocalPlayerView>,
) -> TradeMiscScalars<'a> {
    TradeMiscScalars {
        weight: local.map(|lp| lp.weight).unwrap_or(0),
        combat_level: local.map(|lp| lp.player.combat_level).unwrap_or(0),
        camera_yaw: snapshot.map(|s| s.camera().orbit_yaw).unwrap_or(0),
        camera_pitch: snapshot.map(|s| s.camera().orbit_pitch).unwrap_or(0),
        self_slot: snapshot.map(|s| s.self_slot()).unwrap_or(-1),
        trade_offer_open: snapshot.is_some_and(|s| s.trade().offer_open),
        trade_confirm_open: snapshot.is_some_and(|s| s.trade().confirm_open),
        trade_partner: snapshot.and_then(|s| s.trade().partner.as_deref()),
        trade_accept_id: snapshot
            .map(|s| s.trade().accept_component_id)
            .unwrap_or(-1),
        trade_decline_id: snapshot
            .map(|s| s.trade().decline_component_id)
            .unwrap_or(-1),
        shop_open: snapshot.is_some_and(|s| s.shop().open),
    }
}

/// Assemble the frame's `NativeFactsInput` from the precomputed rows and
/// the owned stores.
#[cfg(any(feature = "js", feature = "luau"))]
fn build_native_facts<'a>(
    input: &'a SnapshotShortsInput<'a>,
    rows: &'a SnapshotRows<'a>,
    stores: &'a SnapshotOwnedStores,
    widget_facts: &'a [WidgetFactInput<'a>],
) -> NativeFactsInput<'a> {
    let snapshot = input.snapshot;
    let puzzle_board = snapshot.map(|s| {
        let board = s.puzzle_board();
        script::native::snapshot_source::PuzzleBoardInput {
            component_id: board.component_id,
            size: board.size,
            items: &rows.items.puzzle_board_items_store,
            generation: board.generation,
        }
    });
    NativeFactsInput {
        stats_ready: snapshot.is_some_and(GameSnapshot::stats_ready),
        inv_ready: snapshot.is_some_and(GameSnapshot::inventory_ready),
        bank_side_ready: snapshot.is_some_and(|s| {
            s.bank_component_id() != -1 && s.modals().side >= 0 && s.bank_side_ready()
        }),
        self_chat: snapshot.and_then(GameSnapshot::local_overhead_text),
        hint_tile: snapshot
            .and_then(GameSnapshot::hint_tile)
            .map(|tile| (tile.x, tile.z)),
        retaliate_controls: snapshot
            .and_then(GameSnapshot::retaliate_controls)
            .map(|controls| (controls.on_component_id, controls.off_component_id)),
        quest_statuses: snapshot
            .filter(|s| s.quest_statuses_available())
            .map(|_| rows.misc.quest_statuses.as_slice()),
        main_modal_texts: rows.misc.main_modal_texts,
        puzzle_board,
        npc_boxes: input.npc_boxes,
        // `None` = the shop side interface's player pack was not decoded: the
        // Sell path fails closed rather than acting on an empty stand-in.
        shop_player: snapshot
            .filter(|s| s.shop().player_available)
            .map(|_| rows.items.shop_player_rows.as_slice()),
        // Always decoded when a snapshot exists: empty means no Make TYPE_INV
        // on the open main modal, not an unpublished field.
        main_make: snapshot.map(|_| rows.items.main_make_rows.as_slice()),
        bank_approaches: Some(&stores.bank_approaches),
        walk_outcome_seq: input.walk_outcome.seq,
        walk_outcome_generation: input.walk_outcome.generation,
        walk_outcome_failed: input.walk_outcome.failed,
        walk_outcome_x: input.walk_outcome.x,
        walk_outcome_z: input.walk_outcome.z,
        walk_outcome_level: input.walk_outcome.level,
        walk_outcome_radius: input.walk_outcome.radius,
        walk_outcome_allow_teleports: input.walk_outcome.allow_teleports,
        walk_outcome_request_id: input.walk_outcome.request_id,
        walk_outcome_blocked: input.walk_outcome.blocked,
        walk_outcome_no_path: input.walk_outcome.no_path,
        walk_remaining_request_id: input.walk_outcome.remaining_request_id,
        walk_remaining: input.walk_outcome.remaining,
        door_crossing: input.door_crossing,
        walk_missing_carry: input.walk_missing_carry,
        route_inspect: build_route_inspect(&input.inspect, &rows.latest_hops, &rows.prev_hops),
        collision: Some(build_collision_view(snapshot)),
        bank_selection: input.bank_selection,
        self_anim: Some(rows.local.map_or(-1, |lp| lp.player.actor.animation)),
        local_player_moving: rows.local.map(|lp| lp.player.actor.moving),
        api_gather: None,
        api_gather_outcome: None,
        api_combat: None,
        api_combat_outcome: None,
        api_progress: None,
        bank_snapshot_generation: Some(
            snapshot
                .and_then(GameSnapshot::bank_snapshot_generation)
                .map_or(-1, |generation| generation as i64),
        ),
        projectiles: snapshot.map(|s| s.projectiles()),
        chat_page_fingerprint: snapshot.map_or(0, |s| {
            api::snapshot::chat_page_fingerprint(
                s.chat_modal_texts(),
                s.chat_options()
                    .iter()
                    .map(|option| (option.component_id, option.text.as_str())),
            )
        }),
        local_attack_marks: snapshot
            .and_then(GameSnapshot::local_attack_marks)
            .map_or(0, api::snapshot::AttackMarks::to_wire),
        side_modal_id: Some(rows.modals.map_or(-1, |m| m.side)),
        client_adapter: snapshot
            .map(|s| build_client_adapter(s, widget_facts, &rows.misc.menu_entries)),
        seat_page: None,
        taking_damage: snapshot.map(GameSnapshot::taking_damage),
        guardian_active_event: input.guardian_active_event,
    }
}
