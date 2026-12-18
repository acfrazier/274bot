use super::*;
use api::snapshot::GameSnapshot;

pub(super) fn resolve_op_target<'a>(
    snapshot: &'a GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    query: OpTargetQuery<'_>,
) -> Option<api::interact::OpTarget<'a>> {
    use api::interact::OpTarget;
    match query.kind {
        "npc" if query.target_id.is_some() => {
            resolve_npc_by_type(snapshot, &query).map(OpTarget::Npc)
        }
        "npc" => resolve_npc_by_name(snapshot, &query).map(OpTarget::Npc),
        "loc" => resolve_loc(snapshot, &query).map(OpTarget::Loc),
        "obj" => resolve_ground_item(snapshot, obj_names, &query).map(OpTarget::GroundItem),
        "player" => resolve_player(snapshot, &query).map(OpTarget::Player),
        "inv" | "held" => resolve_inventory_item(
            snapshot,
            obj_names,
            query.target_name,
            query.target_item_id,
            query.target_item_slot,
        )
        .map(OpTarget::Item),
        _ => None,
    }
}

/// The NPC of the queried type and index on the queried plane, whose name
/// matches the query when one is named. Exact x/z equality is omitted because
/// live NPCs can step between snapshot capture and dispatch while keeping the
/// same server index and type id (matching `npc_still_present`).
fn resolve_npc_by_type<'a>(
    snapshot: &'a GameSnapshot,
    query: &OpTargetQuery<'_>,
) -> Option<&'a api::snapshot::NpcView> {
    let wanted_type = usize::try_from(query.target_id?).ok()?;
    let wanted_index = usize::try_from(query.index?).ok()?;
    snapshot.npcs().iter().find(|npc| {
        npc.index == wanted_index
            && npc.r#type == Some(wanted_type)
            && npc.network.level == query.tile.level
            && name_matches(npc.name.as_deref(), query.target_name)
    })
}

/// The NPC at the queried index, or else the first NPC carrying the queried name.
fn resolve_npc_by_name<'a>(
    snapshot: &'a GameSnapshot,
    query: &OpTargetQuery<'_>,
) -> Option<&'a api::snapshot::NpcView> {
    let wanted = query.target_name.map(str::to_lowercase);
    snapshot.npcs().iter().find(|npc| match query.index {
        Some(i) => npc.index as i32 == i,
        None => npc_name_is(npc, wanted.as_deref()),
    })
}

/// The location on the queried tile whose id and name match the query.
fn resolve_loc<'a>(
    snapshot: &'a GameSnapshot,
    query: &OpTargetQuery<'_>,
) -> Option<&'a api::snapshot::LocView> {
    snapshot.locs().iter().find(|loc| {
        loc.tile.x == query.tile.x
            && loc.tile.z == query.tile.z
            && loc.tile.level == query.tile.level
            && optional_id_matches(query.target_item_id, loc.id)
            && name_matches(loc.name.as_deref(), query.target_name)
    })
}

/// The ground item on the queried tile whose id and name match the query.
fn resolve_ground_item<'a>(
    snapshot: &'a GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    query: &OpTargetQuery<'_>,
) -> Option<&'a api::snapshot::GroundItemView> {
    snapshot.ground_items().iter().find(|it| {
        it.tile.x == query.tile.x
            && it.tile.z == query.tile.z
            && it.tile.level == query.tile.level
            && optional_id_matches(query.target_item_id, it.def.id)
            && name_matches(obj_name(obj_names, it.def.id), query.target_name)
    })
}

/// The player whose name matches the queried name, compared case-insensitively.
fn resolve_player<'a>(
    snapshot: &'a GameSnapshot,
    query: &OpTargetQuery<'_>,
) -> Option<&'a api::snapshot::PlayerView> {
    let wanted = query.target_name.map(|n| n.to_lowercase());
    snapshot
        .players()
        .iter()
        .find(|p| player_name_is(p, wanted.as_deref()))
}

pub(super) fn resolve_inventory_item<'a>(
    snapshot: &'a GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    name: Option<&str>,
    item_id: Option<i32>,
    item_slot: Option<i32>,
) -> Option<&'a api::snapshot::ItemView> {
    match (item_id, item_slot) {
        (Some(id), Some(slot)) => snapshot
            .inventory()
            .iter()
            .find(|item| item.def.id == id && item.slot == slot),
        (None, None) => {
            let wanted = name?.to_lowercase();
            snapshot
                .inventory()
                .iter()
                .find(|item| name_is(obj_name(obj_names, item.def.id), &wanted))
        }
        _ => None,
    }
}

/// The item name an object id resolves to, when the name table knows it.
pub(super) fn obj_name(obj_names: Option<&api::obj_names::ObjNames>, id: i32) -> Option<&str> {
    obj_names.and_then(|names| names.name(id))
}

/// Whether an actual name equals the wanted name, ignoring ASCII case.
pub(super) fn name_is(actual: Option<&str>, wanted: &str) -> bool {
    actual.is_some_and(|name| name.eq_ignore_ascii_case(wanted))
}

/// Whether an optional actual name matches an optional wanted one: no wanted
/// name matches anything.
pub(super) fn name_matches(actual: Option<&str>, wanted: Option<&str>) -> bool {
    match wanted {
        None => true,
        Some(wanted) => name_is(actual, wanted),
    }
}

/// Whether an optional wanted id matches an actual id: no wanted id matches anything.
pub(super) fn optional_id_matches(wanted: Option<i32>, actual: i32) -> bool {
    match wanted {
        None => true,
        Some(wanted) => wanted == actual,
    }
}

/// Whether an NPC's name equals the wanted name; a query naming no name matches none.
fn npc_name_is(npc: &api::snapshot::NpcView, wanted: Option<&str>) -> bool {
    match wanted {
        Some(wanted) => name_is(npc.name.as_deref(), wanted),
        None => false,
    }
}

/// Whether a player's name equals the wanted name; a query naming no name matches none.
fn player_name_is(player: &api::snapshot::PlayerView, wanted: Option<&str>) -> bool {
    match wanted {
        Some(wanted) => name_is(player.actor.name.as_deref(), wanted),
        None => false,
    }
}
