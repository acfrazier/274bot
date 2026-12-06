use super::*;
use api::snapshot::GameSnapshot;

pub(super) fn resolve_op_target<'a>(
    snapshot: &'a GameSnapshot,
    obj_names: Option<&api::obj_names::ObjNames>,
    query: OpTargetQuery<'_>,
) -> Option<api::interact::OpTarget<'a>> {
    use api::interact::OpTarget;
    let OpTargetQuery {
        kind,
        target_name,
        target_item_id,
        target_item_slot,
        tile,
        index,
        target_id,
    } = query;
    match kind {
        "npc" if target_id.is_some() => {
            let wanted_type = usize::try_from(target_id?).ok()?;
            let wanted_index = usize::try_from(index?).ok()?;
            snapshot
                .npcs()
                .iter()
                .find(|npc| {
                    npc.index == wanted_index
                        && npc.r#type == Some(wanted_type)
                        && npc.network.x == tile.x
                        && npc.network.z == tile.z
                        && npc.network.level == tile.level
                        && target_name.is_none_or(|wanted| {
                            npc.name
                                .as_deref()
                                .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
                        })
                })
                .map(OpTarget::Npc)
        }
        "npc" => {
            let wanted = target_name.map(str::to_lowercase);
            snapshot
                .npcs()
                .iter()
                .find(|n| {
                    if let Some(i) = index {
                        n.index as i32 == i
                    } else {
                        wanted.as_ref().is_some_and(|w| {
                            n.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(w))
                        })
                    }
                })
                .map(OpTarget::Npc)
        }
        "loc" => snapshot
            .locs()
            .iter()
            .find(|loc| {
                loc.tile.x == tile.x
                    && loc.tile.z == tile.z
                    && loc.tile.level == tile.level
                    && target_item_id.is_none_or(|id| loc.id == id)
                    && target_name.is_none_or(|wanted| {
                        loc.name
                            .as_deref()
                            .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
                    })
            })
            .map(OpTarget::Loc),
        "obj" => snapshot
            .ground_items()
            .iter()
            .find(|it| {
                it.tile.x == tile.x
                    && it.tile.z == tile.z
                    && it.tile.level == tile.level
                    && target_item_id.is_none_or(|id| it.def.id == id)
                    && target_name.is_none_or(|wanted| {
                        obj_names
                            .and_then(|n| n.name(it.def.id))
                            .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
                    })
            })
            .map(OpTarget::GroundItem),
        "player" => {
            let wanted = target_name.map(|n| n.to_lowercase());
            snapshot
                .players()
                .iter()
                .find(|p| {
                    wanted.as_ref().is_some_and(|w| {
                        p.actor
                            .name
                            .as_deref()
                            .is_some_and(|n| n.eq_ignore_ascii_case(w))
                    })
                })
                .map(OpTarget::Player)
        }
        "inv" | "held" => resolve_inventory_item(
            snapshot,
            obj_names,
            target_name,
            target_item_id,
            target_item_slot,
        )
        .map(OpTarget::Item),
        _ => None,
    }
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
            snapshot.inventory().iter().find(|item| {
                obj_names
                    .and_then(|names| names.name(item.def.id))
                    .is_some_and(|actual| actual.eq_ignore_ascii_case(&wanted))
            })
        }
        _ => None,
    }
}
