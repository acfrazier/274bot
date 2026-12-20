use super::wire::{OpTarget, SendReason};
use crate::snapshot::{
    GameSnapshot, GroundItemView, ItemContainer, ItemView, LocView, NpcView, PlayerView, SceneView,
    WidgetView, WorldTile,
};

/// Whether two optional names match after trimming, case-insensitively.
/// `None` matches only `None`. The ASCII fast path covers ordinary
/// names; the fallback compares expanded `to_lowercase` iterators, so
/// neither path allocates.
fn names_equal(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            let (a, b) = (a.trim(), b.trim());
            if a.is_ascii() && b.is_ascii() {
                a.eq_ignore_ascii_case(b)
            } else {
                a.chars()
                    .flat_map(char::to_lowercase)
                    .eq(b.chars().flat_map(char::to_lowercase))
            }
        }
        _ => false,
    }
}

/// Whether two contained items are the same slot (id + slot + component).
fn same_item_slot(a: &ItemView, b: &ItemView) -> bool {
    a.def.id == b.def.id && a.slot == b.slot && a.component_id == b.component_id
}

/// Whether a held row matches an obj id, with `slot` selecting one row when
/// several hold the same obj and `None` keeping the first.
pub(crate) fn held_row_matches(item: &ItemView, id: i32, slot: Option<i32>) -> bool {
    item.def.id == id && slot.is_none_or(|want| item.slot == want)
}

/// The container slice an item target's identity is re-checked against.
/// The widget container flattens every widget's item slots (the m8aq
/// `containerOf`; the slice variant avoids allocating).
fn container_items(container: ItemContainer, snapshot: &GameSnapshot) -> &[ItemView] {
    match container {
        ItemContainer::Inventory => snapshot.inventory(),
        ItemContainer::Equipment => snapshot.equipment(),
        ItemContainer::Bank => snapshot.bank(),
        ItemContainer::BankSide => snapshot.bank_side(),
        ItemContainer::MainMake => snapshot.main_make(),
        ItemContainer::Widget => &[],
        group => group_items(group, snapshot),
    }
}

/// The trade-window and shop container slices.
fn group_items(container: ItemContainer, snapshot: &GameSnapshot) -> &[ItemView] {
    match container {
        ItemContainer::TradeMyOffer => &snapshot.trade().my_offer,
        ItemContainer::TradeTheirOffer => &snapshot.trade().their_offer,
        ItemContainer::TradeSidePack => &snapshot.trade().side_pack,
        ItemContainer::ShopStock => &snapshot.shop().stock,
        ItemContainer::ShopPlayer => &snapshot.shop().player,
        _ => &[],
    }
}

/// Re-check the target's identity against the snapshot per kind (the
/// m8aq `TargetIdentity.stillPresent`): npc slot + type id, remote
/// player slot + canonical name (never the self slot), loc
/// typecode/layer/tile, ground-item id/tile, item id/slot/component.
pub fn still_present(target: &OpTarget<'_>, snapshot: &GameSnapshot) -> bool {
    match target {
        OpTarget::Npc(npc) => npc_still_present(npc, snapshot),
        OpTarget::Player(player) => player_still_present(player, snapshot),
        OpTarget::Loc(loc) => loc_still_present(loc, snapshot),
        OpTarget::GroundItem(ground) => ground_still_present(ground, snapshot),
        OpTarget::Item(item) => item_still_present(item, snapshot),
    }
}

fn npc_still_present(npc: &NpcView, snapshot: &GameSnapshot) -> bool {
    snapshot
        .npcs()
        .iter()
        .any(|v| v.index == npc.index && v.r#type == npc.r#type)
}

fn player_still_present(player: &PlayerView, snapshot: &GameSnapshot) -> bool {
    if player.index as i32 == snapshot.self_slot() {
        return false;
    }
    snapshot.players().iter().any(|v| {
        v.index == player.index
            && names_equal(v.actor.name.as_deref(), player.actor.name.as_deref())
    })
}

fn loc_still_present(loc: &LocView, snapshot: &GameSnapshot) -> bool {
    snapshot.locs().iter().any(|v| {
        v.typecode == loc.typecode
            && v.layer == loc.layer
            && v.tile.x == loc.tile.x
            && v.tile.z == loc.tile.z
            && v.tile.level == loc.tile.level
    })
}

fn ground_still_present(ground: &GroundItemView, snapshot: &GameSnapshot) -> bool {
    snapshot.ground_items().iter().any(|v| {
        v.def.id == ground.def.id
            && v.tile.x == ground.tile.x
            && v.tile.z == ground.tile.z
            && v.tile.level == ground.tile.level
    })
}

fn item_still_present(item: &ItemView, snapshot: &GameSnapshot) -> bool {
    match item.container {
        ItemContainer::Widget => snapshot
            .widgets()
            .iter()
            .flat_map(|w| w.items.iter())
            .any(|v| same_item_slot(v, item)),
        container => container_items(container, snapshot)
            .iter()
            .any(|v| same_item_slot(v, item)),
    }
}

/// Whether `tile` falls outside the built scene (the m8aq
/// `outsideScene`).
fn outside_scene(scene: &SceneView, tile: WorldTile) -> bool {
    let lx = tile.x - scene.base_x;
    let lz = tile.z - scene.base_z;
    lx < 0 || lz < 0 || lx >= scene.width || lz >= scene.height
}

/// The scene guard for tile-addressed targets: wrong plane first, then
/// outside the built scene.
pub(crate) fn tile_scene_gate(snapshot: &GameSnapshot, tile: WorldTile) -> Option<SendReason> {
    if tile.level != snapshot.scene().level {
        return Some(SendReason::LevelMismatch);
    }
    if outside_scene(snapshot.scene(), tile) {
        return Some(SendReason::OffScene);
    }
    None
}

/// Whether the widget's layer is an open modal root or an available side
/// tab's interface (the m8aq `componentVisible`).
pub(crate) fn component_visible(widget: &WidgetView, snapshot: &GameSnapshot) -> bool {
    let modals = snapshot.modals();
    if widget.layer_id == modals.main
        || widget.layer_id == modals.side
        || widget.layer_id == modals.chat
        || widget.layer_id == modals.tutorial
    {
        return true;
    }
    snapshot
        .side_tabs()
        .iter()
        .any(|tab| tab.available && tab.root_component_id == widget.layer_id)
}
