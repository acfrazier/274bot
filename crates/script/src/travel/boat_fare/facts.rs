//! Boat-fare facts, the Karamja recovery predicates and the shared loc search.

use super::*;
use crate::hunt::scene::Scene;
use api::game_data::SelectedGameData;

/// Holds [`RECOVERING`] for one recovery's life, however it ends.
pub(super) struct Guard;

impl Guard {
    pub(super) fn take() -> Option<Self> {
        RECOVERING.with(|flag| (!flag.replace(true)).then_some(Self))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        RECOVERING.with(|flag| flag.set(false));
    }
}

/// Frozen `onIsland` (`karamjaRecovery.ts:12–14`).
pub(super) fn on_island(tile: WorldTile) -> bool {
    tile.level == 0 && (2700..3000).contains(&tile.x) && (2880..=3255).contains(&tile.z)
}
/// The frozen grove center is a free tile; anchor on its nearest content tree.
pub(super) const FROZEN_GROVE_ANCHOR: WorldTile = WorldTile {
    x: 2926,
    z: 3160,
    level: 0,
};

pub(super) fn grove_anchor(spawns: &[api::game_data::KaramjaSpawn]) -> Option<WorldTile> {
    spawns
        .iter()
        .min_by_key(|spawn| {
            let dx = (i64::from(spawn.x) - i64::from(FROZEN_GROVE_ANCHOR.x)).abs();
            let dz = (i64::from(spawn.z) - i64::from(FROZEN_GROVE_ANCHOR.z)).abs();
            (
                dx.max(dz),
                (spawn.plane - FROZEN_GROVE_ANCHOR.level).abs(),
                spawn.plane,
                spawn.z,
                spawn.x,
            )
        })
        .map(|spawn| WorldTile {
            x: spawn.x,
            z: spawn.z,
            level: spawn.plane,
        })
}

pub(super) struct TreeAction {
    pub(super) id: i32,
    pub(super) action: String,
}

pub(super) struct BoatFacts {
    pub(super) coins: i32,
    pub(super) banana: i32,
    pub(super) crate_loc: i32,
    pub(super) tree_actions: Vec<TreeAction>,
    pub(super) luthas_name: String,
    pub(super) luthas_anchor: WorldTile,
    pub(super) crate_tile: WorldTile,
    pub(super) grove_tile: WorldTile,
    pub(super) crate_capacity: i32,
    pub(super) coin_payout: i32,
    pub(super) crate_search: String,
    pub(super) preferences: [String; 3],
}

impl BoatFacts {
    pub(super) fn selected(host: &dyn Host) -> Result<Rc<Self>, String> {
        let data = host.selected_data().map_err(str::to_string)?;
        let facts = data.karamja().ok_or_else(|| {
            "Karamja recovery facts are unavailable for selected content".to_string()
        })?;
        let coins = data
            .item_by_alias("coins")
            .ok_or_else(|| "selected content has no coins item".to_string())?
            .id;
        let banana = data
            .item_by_alias("banana")
            .ok_or_else(|| "selected content has no banana item".to_string())?
            .id;
        let luthas_name = luthas_name(&data, facts)?;
        let crate_loc = data
            .loc_by_config(&facts.crate_spawn.config)
            .ok_or_else(|| "selected content has no Karamja crate loc".to_string())?;
        let crate_search = crate_loc
            .ops
            .first()
            .cloned()
            .ok_or_else(|| "selected Karamja crate has no operation".to_string())?;
        let tree_actions = tree_actions(&data, facts)?;
        let grove_tile = grove_anchor(&facts.banana_tree_spawns)
            .ok_or_else(|| "selected content has no banana tree placement".to_string())?;
        Ok(Rc::new(Self {
            coins,
            banana,
            crate_loc: crate_loc.id,
            tree_actions,
            luthas_name,
            luthas_anchor: tile(&facts.luthas_spawn),
            crate_tile: tile(&facts.crate_spawn),
            grove_tile,
            crate_capacity: facts.crate_capacity,
            coin_payout: facts.coin_payout,
            crate_search,
            preferences: [
                facts.dialogue.employment.clone(),
                facts.dialogue.paid.clone(),
                facts.dialogue.incomplete.clone(),
            ],
        }))
    }

    pub(super) fn is_fruiting_tree(&self, row: &LocRef<'_>) -> bool {
        self.tree_actions
            .iter()
            .any(|tree| row.id == tree.id && has_op(row, &tree.action))
    }

    pub(super) fn tree_action(&self, id: i32) -> Option<&str> {
        self.tree_actions
            .iter()
            .find(|tree| tree.id == id)
            .map(|tree| tree.action.as_str())
    }
}

/// The selected Luthas NPC's display name, after checking it can be talked to.
fn luthas_name(
    data: &SelectedGameData,
    facts: &api::game_data::KaramjaFacts,
) -> Result<String, String> {
    let luthas = data
        .npc_by_config(&facts.luthas_spawn.config)
        .ok_or_else(|| "selected content has no Karamja plantation NPC".to_string())?;
    if !luthas
        .ops
        .iter()
        .any(|action| action.eq_ignore_ascii_case("Talk-to"))
    {
        return Err("selected Luthas has no Talk-to operation".to_string());
    }
    Ok(luthas
        .display
        .as_deref()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "selected Luthas has no display name".to_string())?
        .to_string())
}

/// The banana trees' operations, one per loc id; configs that disagree on an operation fail.
fn tree_actions(
    data: &SelectedGameData,
    facts: &api::game_data::KaramjaFacts,
) -> Result<Vec<TreeAction>, String> {
    let mut tree_actions: Vec<TreeAction> = Vec::with_capacity(facts.banana_tree_configs.len());
    for config in &facts.banana_tree_configs {
        let loc = data
            .loc_by_config(config)
            .ok_or_else(|| format!("selected content has no banana tree loc {config}"))?;
        let action = loc
            .ops
            .first()
            .cloned()
            .ok_or_else(|| format!("selected banana tree {config} has no operation"))?;
        if let Some(existing) = tree_actions.iter().find(|tree| tree.id == loc.id) {
            if existing.action != action {
                return Err("selected banana tree states disagree on their operation".to_string());
            }
        } else {
            tree_actions.push(TreeAction { id: loc.id, action });
        }
    }
    Ok(tree_actions)
}

fn tile(spawn: &api::game_data::KaramjaSpawn) -> WorldTile {
    WorldTile {
        x: spawn.x,
        z: spawn.z,
        level: spawn.plane,
    }
}

/// Frozen `Inventory.countById(id)` from the posted backpack.
pub(super) fn held(id: i32) -> i32 {
    with_scene(|scene| count_held(scene, id))
}

fn count_held(scene: &dyn Scene, id: i32) -> i32 {
    let mut count = 0;
    scene.since_login().for_each_inv(&mut |row| {
        if row.id == id {
            count += row.count;
        }
        ControlFlow::Continue(())
    });
    count
}

/// Frozen `Inventory.isFull()`.
pub(super) fn inventory_full() -> bool {
    with_scene(inventory_is_full)
}

fn inventory_is_full(scene: &dyn Scene) -> bool {
    let session = scene.since_login();
    let size = session.inv_size().unwrap_or(0);
    let mut used = 0usize;
    session.for_each_inv(&mut |row| {
        if matches!(row.name, Some(name) if !name.is_empty()) {
            used += 1;
        }
        ControlFlow::Continue(())
    });
    size > 0 && used >= usize::try_from(size).unwrap_or(usize::MAX)
}

/// Whether the current failed walk reports the exact selected boat fare.
pub(super) fn missing_boat_fare(facts: &BoatFacts) -> bool {
    let coins_held = held(facts.coins);
    with_scene(|scene| only_missing_boat_fare(scene, facts, coins_held))
}

fn only_missing_boat_fare(scene: &dyn Scene, facts: &BoatFacts, coins_held: i32) -> bool {
    let mut rows = 0usize;
    let mut only = None;
    scene.since_login().for_each_walk_missing_carry(&mut |row| {
        rows += 1;
        only = Some(row);
        if rows > 1 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    rows == 1
        && only.is_some_and(|row| {
            row.id == facts.coins && row.count == facts.coin_payout && row.count > coins_held
        })
}

/// Cheap frozen island gate, checked before resolving selected game facts.
pub(super) fn is_island_exit(dest: WorldTile) -> bool {
    here().is_some_and(|from| on_island(from) && !on_island(dest))
}
pub(super) fn recovery_facts(
    dest: WorldTile,
    host: &dyn Host,
    logs: &mut VecDeque<String>,
) -> Result<Option<Rc<BoatFacts>>, bool> {
    if !is_island_exit(dest) {
        return Ok(None);
    }
    let facts = BoatFacts::selected(host).map_err(|error| {
        logs.push_back(format!("boat fare recovery facts unavailable: {error}"));
        false
    })?;
    Ok(missing_boat_fare(&facts).then_some(facts))
}

/// One posted loc the frozen query picked: its op target.
pub(super) struct LocHit {
    pub(super) id: i32,
    pub(super) name: String,
    pub(super) x: i32,
    pub(super) z: i32,
    pub(super) level: i32,
}

/// Frozen `Locs.query()...within(within).nearest()` over the posted locs.
pub(super) fn nearest_loc(within: i32, keep: impl Fn(&LocRef<'_>) -> bool) -> Option<LocHit> {
    with_scene(|scene| nearest_hit(scene, within, &keep))
}

/// Whether `distance` beats the nearest hit so far (a first hit always wins).
fn closer(nearest: &Option<(i32, LocHit)>, distance: i32) -> bool {
    match nearest {
        None => true,
        Some((best, _)) => distance < *best,
    }
}

fn nearest_hit(
    scene: &dyn Scene,
    within: i32,
    keep: &impl Fn(&LocRef<'_>) -> bool,
) -> Option<LocHit> {
    let mut nearest: Option<(i32, LocHit)> = None;
    scene.since_login().for_each_loc(&mut |row| {
        if row.distance <= within && keep(&row) && closer(&nearest, row.distance) {
            nearest = Some((
                row.distance,
                LocHit {
                    id: row.id,
                    name: row.name_or_empty().to_string(),
                    x: row.x,
                    z: row.z,
                    level: row.level,
                },
            ));
        }
        ControlFlow::Continue(())
    });
    nearest.map(|(_, hit)| hit)
}

pub(super) fn has_op(row: &LocRef<'_>, op: &str) -> bool {
    row.actions.iter().any(|have| have.eq_ignore_ascii_case(op))
}

/// Frozen `loc.interact` against the operation exposed by selected loc data.
pub(super) fn search(loc: &LocHit, action: &str, host: &mut dyn Host) {
    host.emit(InteractReq::Loc {
        x: loc.x,
        z: loc.z,
        level: loc.level,
        action: action.into(),
        id: Some(loc.id),
    });
}
