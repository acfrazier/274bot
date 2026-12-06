use super::*;

/// Inventory counts by item name and by item id.
pub(crate) fn inventory_counts(
    snapshot: &GameSnapshot,
    names: &ObjNames,
) -> (BTreeMap<String, i32>, BTreeMap<i32, i32>) {
    let mut items = BTreeMap::new();
    for (id, count) in snapshot.inv() {
        let name = names
            .name(*id)
            .map(str::to_string)
            .unwrap_or_else(|| format!("obj#{id}"));
        *items.entry(name).or_insert(0) += *count;
    }
    let mut item_ids = BTreeMap::new();
    for (id, count) in snapshot.inv() {
        *item_ids.entry(*id).or_insert(0) += *count;
    }
    (items, item_ids)
}

/// Bank counts by item name and by item id.
pub(crate) fn bank_counts(
    snapshot: &GameSnapshot,
    names: &ObjNames,
) -> (BTreeMap<String, i32>, BTreeMap<i32, i32>) {
    let mut bank = BTreeMap::new();
    for row in snapshot.bank() {
        let name = names
            .name(row.def.id)
            .map(str::to_string)
            .unwrap_or_else(|| format!("obj#{}", row.def.id));
        *bank.entry(name).or_insert(0) += row.count;
    }
    let mut bank_ids = BTreeMap::new();
    for row in snapshot.bank() {
        *bank_ids.entry(row.def.id).or_insert(0) += row.count;
    }
    (bank, bank_ids)
}

/// The nearby named locs that are worth recording, bounded.
/// Whether a loc has an action that starts with "open".
fn loc_is_open(loc: &LocView) -> bool {
    loc.actions
        .iter()
        .flatten()
        .any(|op| op.trim().to_ascii_lowercase().starts_with("open"))
}

pub(crate) fn bounded_locs(snapshot: &GameSnapshot) -> Vec<BoundedLoc> {
    snapshot
        .locs()
        .iter()
        .filter(|loc| loc.distance <= 8 && keep_bounded_loc(loc.id, loc.name.as_deref()))
        .take(16)
        .map(|loc| BoundedLoc {
            id: loc.id,
            x: loc.tile.x,
            z: loc.tile.z,
            level: loc.tile.level,
            name: loc.name.clone(),
            open: loc_is_open(loc),
        })
        .collect()
}

/// Whether the magic tree in its fixed spot can be chopped.
/// Whether a loc has a "Chop down" action.
fn has_chop_down(loc: &LocView) -> bool {
    loc.actions
        .iter()
        .flatten()
        .any(|action| action.trim().eq_ignore_ascii_case("Chop down"))
}

pub(crate) fn magic_tree_chop_ready(snapshot: &GameSnapshot) -> bool {
    snapshot.locs().iter().any(|loc| {
        loc.id == MAGIC_TREE_ID
            && (loc.tile.x, loc.tile.z, loc.tile.level) == GNOME_SOUTH_BANK_MAGIC_TREE
            && has_chop_down(loc)
    })
}

/// Equipped item counts by item id, skipping empty and negative ids.
pub(crate) fn equipment_counts(snapshot: &GameSnapshot) -> BTreeMap<i32, i32> {
    let mut equipment_ids = BTreeMap::new();
    for item in snapshot.equipment() {
        if item.count > 0 && item.def.id >= 0 {
            *equipment_ids.entry(item.def.id).or_insert(0) += item.count;
        }
    }
    equipment_ids
}

/// The nearby combat NPCs and the dormant rocks, bounded, and whether any dormant rock is in the field.
pub(crate) fn npc_facts(
    snapshot: &GameSnapshot,
    self_slot: i32,
    local_target_npc: Option<usize>,
) -> (Vec<BoundedNpc>, bool) {
    let nearby_npc_facts = snapshot
        .npcs()
        .iter()
        .filter(|npc| {
            npc.distance <= 8
                && (npc.in_combat
                    || combat_npc_name(npc.name.as_deref())
                    || matches!(npc.target, Some(target) if target.kind == ActorKind::Player && self_slot >= 0 && target.index == self_slot as usize)
                    || local_target_npc == Some(npc.index))
        })
        .take(8)
        .map(|npc| bounded_combat_npc(npc, self_slot));
    // Dormant RockCrab `Rocks` are outside that combat window by
    // construction (no target, not in combat, parked far from the player),
    // yet their real index/tile identity is what the activation witness
    // matches: a `Rock Crab` on one of those witnesses is the source's own
    // Rocks->crab transition, not a separately spawned crab. Project the
    // nearest dormant Rocks inside the supported field, bounded, so the
    // cycle can see that identity without the world copy.
    let mut dormant_rocks = snapshot
        .npcs()
        .iter()
        .filter(|npc| dormant_rock_in_field(npc))
        .collect::<Vec<_>>();
    dormant_rocks.sort_by_key(|npc| (npc.distance, npc.index));
    dormant_rocks.truncate(DORMANT_ROCK_FACTS_MAX);
    // The field boolean is this projection, not a second sweep.
    let dormant_rocks_seen = !dormant_rocks.is_empty();
    let npc_facts = nearby_npc_facts
        .chain(
            dormant_rocks
                .into_iter()
                .map(|npc| bounded_combat_npc(npc, self_slot)),
        )
        .collect();
    (npc_facts, dormant_rocks_seen)
}

/// The nearby combat ground items, bounded.
pub(crate) fn bounded_ground(snapshot: &GameSnapshot) -> Vec<BoundedGround> {
    snapshot
        .ground_items()
        .iter()
        .filter(|item| item.distance <= 8 && combat_ground_id(item.def.id))
        .take(8)
        .map(|item| BoundedGround {
            id: item.def.id,
            count: item.count,
            tile: (item.tile.x, item.tile.z, item.tile.level),
            distance: item.distance,
        })
        .collect()
}
