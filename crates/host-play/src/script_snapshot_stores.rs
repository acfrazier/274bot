//! Owned backing stores and the scene/widget/facts builders for the script
//! snapshot. Split from the snapshot root; every item here is JS/Luau
//! snapshot-posting infrastructure. The shorts module borrows the stores'
//! owned vectors while building one frame's `SnapshotInput`.

#[cfg(any(feature = "js", feature = "luau"))]
use api::snapshot::{GameSnapshot, MakeProductView, WidgetView};
#[cfg(any(feature = "js", feature = "luau"))]
use nav_planner::world::NavWorld;
#[cfg(any(feature = "js", feature = "luau"))]
use script::native::snapshot_source::{
    BankApproachInput, BankStandInput, ChatModalTextsInput, ClientAdapterFactsInput,
    CollisionViewInput, GroundItemInput, InspectHopInput, ItemRowInput, MakeButtonInput,
    ProjectionSceneInput, RouteInspectFactsInput, SceneEntityInput, TileInput, VarpInput,
    WidgetFactInput,
};

#[cfg(any(feature = "js", feature = "luau"))]
use super::inventory::{
    actor_target_wire, collect_entity_actions, collect_item_ops, resolve_item_name,
    widget_items_relevant, EntityActionsMode, ItemOpsMode,
};
#[cfg(any(feature = "js", feature = "luau"))]
use super::reach::entity_reach_flags;
#[cfg(any(feature = "js", feature = "luau"))]
use super::route_inspect;

/// Owned backing vectors for borrowed snapshot input slices.
#[cfg(any(feature = "js", feature = "luau"))]
pub(super) struct SnapshotOwnedStores {
    pub(super) inv_ops: Vec<Vec<String>>,
    pub(super) bank_ops: Vec<Vec<String>>,
    pub(super) bank_side_ops: Vec<Vec<String>>,
    pub(super) npc_actions: Vec<Vec<String>>,
    pub(super) loc_actions: Vec<Vec<String>>,
    pub(super) player_actions: Vec<Vec<String>>,
    pub(super) ground_actions: Vec<Vec<String>>,
    pub(super) equip_ops: Vec<Vec<String>>,
    pub(super) trade_mine_ops: Vec<Vec<String>>,
    pub(super) trade_theirs_ops: Vec<Vec<String>>,
    pub(super) trade_side_ops: Vec<Vec<String>>,
    pub(super) shop_player_ops: Vec<Vec<String>>,
    pub(super) main_make_ops: Vec<Vec<String>>,
    pub(super) shop_stock_ops: Vec<Vec<String>>,
    pub(super) puzzle_board_ops: Vec<Vec<String>>,
    pub(super) combat_styles: Option<Vec<api::query::widget_search::CombatStyleLabel>>,
    pub(super) make_buttons: Vec<Vec<MakeButtonInput>>,
    pub(super) spells: Option<Vec<(String, i32)>>,
    pub(super) widgets: Vec<(i32, String, i32)>,
    pub(super) widget_item_ops: Vec<Vec<Vec<String>>>,
    pub(super) bank_approaches: Vec<BankApproachInput>,
}

/// Empty stores for a frame with no snapshot at all.
#[cfg(any(feature = "js", feature = "luau"))]
fn empty_stores() -> SnapshotOwnedStores {
    SnapshotOwnedStores {
        inv_ops: Vec::new(),
        bank_ops: Vec::new(),
        bank_side_ops: Vec::new(),
        npc_actions: Vec::new(),
        loc_actions: Vec::new(),
        player_actions: Vec::new(),
        ground_actions: Vec::new(),
        equip_ops: Vec::new(),
        trade_mine_ops: Vec::new(),
        trade_theirs_ops: Vec::new(),
        trade_side_ops: Vec::new(),
        shop_player_ops: Vec::new(),
        main_make_ops: Vec::new(),
        shop_stock_ops: Vec::new(),
        puzzle_board_ops: Vec::new(),
        combat_styles: None,
        make_buttons: Vec::new(),
        spells: None,
        widgets: Vec::new(),
        widget_item_ops: Vec::new(),
        bank_approaches: Vec::new(),
    }
}

/// Collect the owned action/op vectors for one present snapshot.
#[cfg(any(feature = "js", feature = "luau"))]
fn owned_action_stores(s: &GameSnapshot) -> SnapshotOwnedStores {
    let (npc_actions, loc_actions, player_actions, ground_actions) = owned_entity_actions(s);
    SnapshotOwnedStores {
        inv_ops: if s.inventory().is_empty() {
            Vec::new()
        } else {
            collect_item_ops(s.inventory(), ItemOpsMode::Filtered)
        },
        bank_ops: collect_item_ops(s.bank(), ItemOpsMode::Positional),
        bank_side_ops: collect_item_ops(s.bank_side(), ItemOpsMode::Positional),
        npc_actions,
        loc_actions,
        player_actions,
        ground_actions,
        equip_ops: collect_item_ops(s.equipment(), ItemOpsMode::Filtered),
        trade_mine_ops: collect_item_ops(&s.trade().my_offer, ItemOpsMode::Filtered),
        trade_theirs_ops: collect_item_ops(&s.trade().their_offer, ItemOpsMode::Filtered),
        trade_side_ops: collect_item_ops(&s.trade().side_pack, ItemOpsMode::Filtered),
        shop_player_ops: collect_item_ops(&s.shop().player, ItemOpsMode::Filtered),
        main_make_ops: collect_item_ops(s.main_make(), ItemOpsMode::Filtered),
        shop_stock_ops: collect_item_ops(&s.shop().stock, ItemOpsMode::Filtered),
        puzzle_board_ops: collect_item_ops(s.puzzle_board().items, ItemOpsMode::Filtered),
        combat_styles: None,
        make_buttons: Vec::new(),
        spells: None,
        widgets: Vec::new(),
        widget_item_ops: Vec::new(),
        bank_approaches: Vec::new(),
    }
}

/// The four owned scene-entity action vectors returned by
/// [`owned_entity_actions`]: npcs, locs, players and ground items.
#[cfg(any(feature = "js", feature = "luau"))]
type EntityActionPacks = (
    Vec<Vec<String>>,
    Vec<Vec<String>>,
    Vec<Vec<String>>,
    Vec<Vec<String>>,
);

/// The four owned scene-entity action vectors: npcs, locs, players and ground
/// items, each collected with the same mode the inline builder used.
#[cfg(any(feature = "js", feature = "luau"))]
fn owned_entity_actions(s: &GameSnapshot) -> EntityActionPacks {
    (
        collect_entity_actions(s.npcs(), |npc| &npc.actions, EntityActionsMode::Filtered),
        collect_entity_actions(s.locs(), |loc| &loc.actions, EntityActionsMode::Filtered),
        collect_entity_actions(
            s.players(),
            |player| &player.actor.actions,
            EntityActionsMode::KeepHoles,
        ),
        collect_entity_actions(
            s.ground_items(),
            |item| &item.actions,
            EntityActionsMode::Filtered,
        ),
    )
}

#[cfg(any(feature = "js", feature = "luau"))]
impl SnapshotOwnedStores {
    pub(super) fn build(
        snapshot: Option<&GameSnapshot>,
        here: Option<(i32, i32, i32)>,
        flood: Option<&api::query::ReachFlood>,
    ) -> Self {
        let Some(s) = snapshot else {
            return empty_stores();
        };
        let mut stores = owned_action_stores(s);
        stores.combat_styles = Some(build_combat_style_store(s));
        stores.make_buttons = build_make_button_store(s);
        stores.spells = Some(build_spell_store(s));
        stores.widgets = build_widget_store(s);
        stores.widget_item_ops = build_widget_item_ops_store(s);
        stores.bank_approaches = build_bank_approaches(s, here, flood);
        stores
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
fn build_combat_style_store(s: &GameSnapshot) -> Vec<api::query::widget_search::CombatStyleLabel> {
    let root = s
        .side_tabs()
        .iter()
        .find(|t| t.index == 0)
        .map(|t| t.root_component_id)
        .unwrap_or(-1);
    if root == -1 {
        Vec::new()
    } else {
        api::query::widget_search::combat_style_labels(s, root, 43)
    }
}

/// One make product's button rows, each keeping its quantity and component.
#[cfg(any(feature = "js", feature = "luau"))]
fn make_button_rows(p: &MakeProductView) -> Vec<MakeButtonInput> {
    p.buttons
        .iter()
        .map(|b| MakeButtonInput {
            qty: b.quantity,
            com_id: b.component_id,
        })
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
fn build_make_button_store(s: &GameSnapshot) -> Vec<Vec<MakeButtonInput>> {
    s.make_products().iter().map(make_button_rows).collect()
}

/// Whether a widget button is a spell target on `root`: a type-2 button with
/// a non-empty `target_base`.
#[cfg(any(feature = "js", feature = "luau"))]
fn spell_widget_matches(w: &WidgetView, root: i32) -> bool {
    w.root_component_id == root
        && w.button_type == 2
        && w.target_base.as_deref().is_some_and(|t| !t.is_empty())
}

#[cfg(any(feature = "js", feature = "luau"))]
fn build_spell_store(s: &GameSnapshot) -> Vec<(String, i32)> {
    let root = s
        .side_tabs()
        .iter()
        .find(|t| t.index == 6)
        .map(|t| t.root_component_id)
        .unwrap_or(-1);
    if root == -1 {
        Vec::new()
    } else {
        s.widgets()
            .iter()
            .chain(s.side_tabs().iter().flat_map(|t| t.widgets.iter()))
            .filter(|w| spell_widget_matches(w, root))
            .map(|w| (w.target_base.clone().unwrap_or_default(), w.component_id))
            .collect()
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
fn build_widget_store(s: &GameSnapshot) -> Vec<(i32, String, i32)> {
    s.widgets()
        .iter()
        .filter(|w| w.text.is_some() || w.type_ == 2)
        .map(|w| {
            (
                w.component_id,
                w.text.clone().unwrap_or_default(),
                if w.type_ == 2 {
                    w.items.len() as i32
                } else {
                    -1
                },
            )
        })
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
fn build_widget_item_ops_store(s: &GameSnapshot) -> Vec<Vec<Vec<String>>> {
    let relevant = widget_items_relevant(s);
    s.widgets()
        .iter()
        .map(|w| {
            if relevant && w.type_ == 2 {
                collect_item_ops(&w.items, ItemOpsMode::Filtered)
            } else {
                Vec::new()
            }
        })
        .collect()
}

/// One bank loc's approach row, when the loc is a bank and an approach exists.
#[cfg(any(feature = "js", feature = "luau"))]
fn bank_approach_for(
    loc: &api::snapshot::LocView,
    s: &GameSnapshot,
    origin: api::snapshot::WorldTile,
    flood: &api::query::ReachFlood,
) -> Option<BankApproachInput> {
    let name = loc.name.as_deref()?;
    if !name
        .as_bytes()
        .windows(4)
        .any(|word| word.eq_ignore_ascii_case(b"bank"))
    {
        return None;
    }
    let approach = api::query::loc_approach::booth_approach(loc, s.scene(), origin, flood)?;
    Some(BankApproachInput {
        loc_id: loc.id,
        x: loc.tile.x,
        z: loc.tile.z,
        level: loc.tile.level,
        can_operate: approach.can_operate,
        dest_ok: approach.dest.is_some(),
        dest_x: approach.dest.map(|t| t.x).unwrap_or(0),
        dest_z: approach.dest.map(|t| t.z).unwrap_or(0),
        dest_level: approach.dest.map(|t| t.level).unwrap_or(0),
    })
}

#[cfg(any(feature = "js", feature = "luau"))]
fn build_bank_approaches(
    s: &GameSnapshot,
    here: Option<(i32, i32, i32)>,
    flood: Option<&api::query::ReachFlood>,
) -> Vec<BankApproachInput> {
    let (Some((hx, hz, hlevel)), Some(flood)) = (here, flood) else {
        return Vec::new();
    };
    let origin = api::snapshot::WorldTile {
        x: hx,
        z: hz,
        level: hlevel,
    };
    s.locs()
        .iter()
        .filter_map(|loc| bank_approach_for(loc, s, origin, flood))
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_npcs<'a>(
    s: &'a GameSnapshot,
    actions: &'a [Vec<String>],
    reach_pack: &api::query::ReachQueryView,
) -> Vec<SceneEntityInput<'a>> {
    s.npcs()
        .iter()
        .enumerate()
        .map(|(i, npc)| {
            let (reachable, reachable_adj) =
                entity_reach_flags(reach_pack, npc.network.x, npc.network.z, npc.network.level);
            let (target_kind, target_index) = actor_target_wire(npc.target.as_ref());
            SceneEntityInput {
                index: npc.index as i32,
                id: npc_type_wire(npc.r#type),
                name: npc.name.as_deref(),
                x: npc.tile.x,
                z: npc.tile.z,
                level: npc.tile.level,
                distance: npc.distance,
                health: npc.health,
                max_health: npc.total_health,
                in_combat: npc.in_combat,
                animating: npc.moving || npc.animation != -1,
                animation: npc.animation,
                actions: &actions[i],
                reachable,
                reachable_adj,
                combat_level: npc.level,
                target_kind,
                target_index,
                size: npc.size,
                nx: npc.network.x,
                nz: npc.network.z,
                shape: 0,
                angle: 0,
            }
        })
        .collect()
}

/// The npc type id on the wire: `-1` when the snapshot carries none.
#[cfg(any(feature = "js", feature = "luau"))]
fn npc_type_wire(t: Option<usize>) -> i32 {
    match t {
        Some(t) => t as i32,
        None => -1,
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_locs<'a>(
    s: &'a GameSnapshot,
    actions: &'a [Vec<String>],
    reach_pack: &api::query::ReachQueryView,
) -> Vec<SceneEntityInput<'a>> {
    s.locs()
        .iter()
        .enumerate()
        .map(|(i, loc)| {
            let (reachable, reachable_adj) =
                entity_reach_flags(reach_pack, loc.tile.x, loc.tile.z, loc.tile.level);
            SceneEntityInput {
                index: loc.id,
                id: loc.id,
                name: loc.name.as_deref(),
                x: loc.tile.x,
                z: loc.tile.z,
                level: loc.tile.level,
                distance: loc.distance,
                health: -1,
                max_health: -1,
                in_combat: false,
                animating: loc.animation != -1,
                animation: loc.animation,
                actions: &actions[i],
                reachable,
                reachable_adj,
                combat_level: 0,
                target_kind: 0,
                target_index: -1,
                size: 0,
                nx: 0,
                nz: 0,
                shape: loc.shape,
                angle: loc.angle,
            }
        })
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_players<'a>(
    s: &'a GameSnapshot,
    actions: &'a [Vec<String>],
    reach_pack: &api::query::ReachQueryView,
) -> Vec<SceneEntityInput<'a>> {
    s.players()
        .iter()
        .enumerate()
        .map(|(i, player)| {
            let (reachable, reachable_adj) = entity_reach_flags(
                reach_pack,
                player.network.x,
                player.network.z,
                player.network.level,
            );
            let (target_kind, target_index) = actor_target_wire(player.actor.target.as_ref());
            SceneEntityInput {
                index: player.index as i32,
                id: player.index as i32,
                name: player.actor.name.as_deref(),
                x: player.actor.tile.x,
                z: player.actor.tile.z,
                level: player.actor.tile.level,
                distance: player.actor.distance,
                health: player.actor.health,
                max_health: player.actor.total_health,
                in_combat: player.actor.in_combat,
                animating: player.actor.moving || player.actor.animation != -1,
                animation: player.actor.animation,
                actions: &actions[i],
                reachable,
                reachable_adj,
                combat_level: player.combat_level,
                target_kind,
                target_index,
                size: 1,
                nx: player.network.x,
                nz: player.network.z,
                shape: 0,
                angle: 0,
            }
        })
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_ground_items<'a>(
    s: &'a GameSnapshot,
    actions: &'a [Vec<String>],
    reach_pack: &api::query::ReachQueryView,
    obj_names: Option<&'a api::obj_names::ObjNames>,
) -> Vec<GroundItemInput<'a>> {
    s.ground_items()
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let (reachable, reachable_adj) =
                entity_reach_flags(reach_pack, item.tile.x, item.tile.z, item.tile.level);
            GroundItemInput::new(
                SceneEntityInput {
                    index: item.def.id,
                    id: item.def.id,
                    name: resolve_item_name(obj_names, item.def.id, None),
                    x: item.tile.x,
                    z: item.tile.z,
                    level: item.tile.level,
                    distance: item.distance,
                    health: -1,
                    max_health: -1,
                    in_combat: false,
                    animating: false,
                    animation: -1,
                    actions: &actions[i],
                    reachable,
                    reachable_adj,
                    combat_level: 0,
                    target_kind: 0,
                    target_index: -1,
                    size: 0,
                    nx: 0,
                    nz: 0,
                    shape: 0,
                    angle: 0,
                },
                item.count,
            )
        })
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_varps(s: &GameSnapshot) -> Vec<VarpInput> {
    let magic = api::snapshot::ReadContext::new(s).varp(108);
    let energy = api::snapshot::ReadContext::new(s).varp(300);
    let armed = api::snapshot::ReadContext::new(s).varp(301);
    // attackstyle_magic is packed as varp 108 on both selected caches.
    // sa_energy/sa_attack are packed as 300/301. Always post them,
    // including 0, so Special.energy/armed and Autocast.armed/selected
    // observe real state instead of a missing-row default.
    let mut rows: Vec<VarpInput> = vec![
        VarpInput {
            index: 108,
            value: magic,
        },
        VarpInput {
            index: 300,
            value: energy,
        },
        VarpInput {
            index: 301,
            value: armed,
        },
    ];
    // Selected prayer overlays ride the same vector, including 0.
    // Present snapshot rows only — do not invent 0 for an unobserved key.
    rows.extend(
        s.varps()
            .iter()
            .filter(|v| crate::catalog_core::is_prayer_varp(v.index))
            .map(|v| VarpInput {
                index: v.index,
                value: v.value,
            }),
    );
    // Every other nonzero varp, so `reader.varp(i)` reads the client's
    // real value for any index (quest points 101, quest progress). A
    // missing row reads 0, which is the client's own unset value.
    rows.extend(
        s.varps()
            .iter()
            .filter(|v| {
                v.value != 0
                    && v.index != 108
                    && v.index != 300
                    && v.index != 301
                    && !crate::catalog_core::is_prayer_varp(v.index)
            })
            .map(|v| VarpInput {
                index: v.index,
                value: v.value,
            }),
    );
    rows
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_booths(s: &GameSnapshot) -> Vec<TileInput> {
    // The scene bank booths: the openable locs (`Use-quickly` is the
    // bankbooth op the pack bakes from `scripts/interface_bank/configs/
    // bank_booth.loc`). Only the tile is posted — the shim never reads a
    // loc definition.
    s.locs()
        .iter()
        .filter(|l| {
            script::bank::ops::op_slot(*l, "Use-quickly", script::bank::ops::LabelMatch::Folded)
                .is_some()
        })
        .map(|l| TileInput {
            x: l.tile.x,
            z: l.tile.z,
            level: l.tile.level,
        })
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_banks(world: &NavWorld) -> Vec<BankStandInput<'_>> {
    use nav_planner::pack::BankAccess;
    world
        .banks()
        .iter()
        .filter_map(|b| match &b.access {
            BankAccess::Booth { op } => Some(BankStandInput {
                name: &b.name,
                x: b.tile.x,
                z: b.tile.z,
                level: b.tile.level,
                kind: "booth",
                op: *op,
                choose: None,
            }),
            BankAccess::Npc { .. } => None,
        })
        .collect()
}

/// One widget's item rows when the items interface is relevant and the widget
/// is a type-2 item container; otherwise empty.
#[cfg(any(feature = "js", feature = "luau"))]
fn widget_item_rows<'a>(
    w: &'a api::snapshot::WidgetView,
    ops_row: &'a [Vec<String>],
    obj_names: Option<&'a api::obj_names::ObjNames>,
    relevant: bool,
) -> Vec<ItemRowInput<'a>> {
    if !relevant || w.type_ != 2 {
        return Vec::new();
    }
    w.items
        .iter()
        .enumerate()
        .map(|(ii, item)| ItemRowInput {
            name: resolve_item_name(obj_names, item.def.id, item.def.name.as_deref()),
            count: item.count,
            id: item.def.id,
            ops: &ops_row[ii],
            noted: item.def.noted,
            cert: item.def.certificate_link,
            component_id: item.component_id,
            slot: item.slot,
        })
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_widget_items_store<'a>(
    snapshot: Option<&'a GameSnapshot>,
    ops_store: &'a [Vec<Vec<String>>],
    obj_names: Option<&'a api::obj_names::ObjNames>,
) -> Vec<Vec<ItemRowInput<'a>>> {
    let Some(s) = snapshot else {
        return Vec::new();
    };
    let relevant = widget_items_relevant(s);
    s.widgets()
        .iter()
        .enumerate()
        .map(|(wi, w)| widget_item_rows(w, &ops_store[wi], obj_names, relevant))
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
fn widget_fact<'a>(
    w: &'a api::snapshot::WidgetView,
    index: usize,
    widget_items: &'a [Vec<ItemRowInput<'a>>],
) -> WidgetFactInput<'a> {
    let script = w
        .scripts
        .as_ref()
        .and_then(|scripts| scripts.first())
        .and_then(Option::as_ref);
    WidgetFactInput {
        component_id: w.component_id,
        root_component_id: w.root_component_id,
        parent_id: w.parent_id,
        type_: w.type_,
        button_type: w.button_type,
        client_code: w.client_code,
        x: w.x,
        y: w.y,
        width: w.width,
        height: w.height,
        hidden: w.hidden,
        text: w.text.as_deref(),
        alternate_text: w.alternate_text.as_deref(),
        button_text: w.button_text.as_deref(),
        target_base: w.target_base.as_deref(),
        model_type: w.model_type,
        model_id: w.model_id,
        script_opcode: script
            .and_then(|script| script.first())
            .copied()
            .unwrap_or(-1),
        script_varp: script
            .and_then(|script| script.get(1))
            .copied()
            .unwrap_or(-1),
        script_value: w
            .script_operands
            .as_ref()
            .and_then(|operands| operands.first())
            .copied()
            .unwrap_or(-1),
        colour: w.colour,
        inventory_ready: w.inventory_ready,
        items: &widget_items[index],
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_widget_facts<'a>(
    snapshot: Option<&'a GameSnapshot>,
    widget_items: &'a [Vec<ItemRowInput<'a>>],
) -> Vec<WidgetFactInput<'a>> {
    let widget_views = snapshot.map(|s| s.widgets()).unwrap_or_default();
    widget_views
        .iter()
        .enumerate()
        .map(|(index, w)| widget_fact(w, index, widget_items))
        .collect()
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_client_adapter<'a>(
    s: &'a GameSnapshot,
    widget_facts: &'a [WidgetFactInput<'a>],
    menu_entries: &'a [&'a str],
) -> ClientAdapterFactsInput<'a> {
    let world = s.world();
    ClientAdapterFactsInput {
        attached: s.attached(),
        map_build_base: (world.map_base_x, world.map_base_z),
        server_tile: s.local_player().map(|player| TileInput {
            x: player.player.network.x,
            z: player.player.network.z,
            level: player.player.network.level,
        }),
        hint_tile_level: s.hint_tile().map(|tile| tile.level),
        bank_com_id: s.bank_component_id(),
        chat_continue_component_id: s.chat_continue_component_id(),
        chat_modal_texts: ChatModalTextsInput {
            root: s.modals().chat,
            texts: s.chat_modal_texts(),
        },
        widget_facts,
        player_count: world.player_count,
        npc_count: world.npc_count,
        run_controls: s
            .run_controls()
            .map(|controls| (controls.on_component_id, controls.off_component_id)),
        login_message: s.login_message(),
        menu_entries,
        last_walk_path_local: s.last_walk_path_local(),
        session_generation: s.trade().session_generation,
        modal_close_generation: s.shop().server_closes,
        projection_scene: {
            let view = s.projection_scene();
            view.available.then_some(ProjectionSceneInput { view })
        },
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_collision_view(snapshot: Option<&GameSnapshot>) -> CollisionViewInput<'_> {
    match snapshot {
        Some(s) if s.ingame() && s.scene_state() == 2 && s.scene().available => {
            let sc = s.scene();
            CollisionViewInput {
                available: true,
                base_x: sc.base_x,
                base_z: sc.base_z,
                level: sc.level,
                width: sc.width,
                height: sc.height,
                flags: &sc.collision_flags,
            }
        }
        _ => CollisionViewInput::UNAVAILABLE,
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
pub(super) fn build_route_inspect<'a>(
    inspect: &'a route_inspect::PostedInspect,
    latest: &'a [InspectHopInput<'a>],
    prev: &'a [InspectHopInput<'a>],
) -> RouteInspectFactsInput<'a> {
    let latest_in = inspect
        .latest
        .as_ref()
        .map(|t| route_inspect::terminal_to_input(t, latest))
        .unwrap_or_default();
    let prev_in = inspect
        .prev
        .as_ref()
        .map(|t| route_inspect::terminal_to_input(t, prev))
        .unwrap_or_default();
    RouteInspectFactsInput {
        latest: latest_in,
        prev: prev_in,
        running_id: inspect.running_id,
        pending_id: inspect.pending_id,
        accepted_id: inspect.accepted_id,
        replaced_id: inspect.replaced_id,
        replaced_prev_id: inspect.replaced_prev_id,
        refused_id: inspect.refused_id,
        refused_id_2: inspect.refused_id_2,
        refused_id_3: inspect.refused_id_3,
        unobserved: inspect.unobserved,
    }
}
