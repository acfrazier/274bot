#[cfg(feature = "js")]
use super::super::{script_slot, ScriptSlot, ScriptWall};
use api::snapshot::GameSnapshot;
#[cfg(feature = "js")]
use client::client::Client;
use nav_planner::WorldState;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
#[cfg(test)]
use std::sync::LazyLock;

/// The generations that feed a slot's cached gating facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WorldStateCacheKey {
    inventory: (u64, u64, Option<u64>),
    equipment: (u64, u64, Option<u64>),
    stats: u64,
    varps: u64,
    completed_quests: u64,
    map_members: bool,
    session: (u64, u64, u64),
}

impl WorldStateCacheKey {
    fn for_snapshot(snapshot: &GameSnapshot, map_members: bool, session_epoch: u64) -> Self {
        let gens = snapshot.gens();
        Self {
            inventory: (gens.inv, gens.iface, snapshot.inventory_packet_generation()),
            equipment: (gens.inv, gens.iface, snapshot.equipment_packet_generation()),
            stats: gens.stat,
            varps: gens.varp,
            completed_quests: gens.iface,
            map_members,
            session: (gens.session, gens.invalidations, session_epoch),
        }
    }
}

fn try_copy_map<K, V>(
    source: &HashMap<K, V>,
) -> Result<HashMap<K, V>, std::collections::TryReserveError>
where
    K: Copy + Eq + std::hash::Hash,
    V: Copy,
{
    let mut copied = HashMap::new();
    copied.try_reserve(source.len())?;
    copied.extend(source.iter().map(|(&key, &value)| (key, value)));
    Ok(copied)
}

fn try_copy_set<T>(source: &HashSet<T>) -> Result<HashSet<T>, std::collections::TryReserveError>
where
    T: Copy + Eq + std::hash::Hash,
{
    let mut copied = HashSet::new();
    copied.try_reserve(source.len())?;
    copied.extend(source.iter().copied());
    Ok(copied)
}

pub(crate) fn try_clone_world_state(
    state: &WorldState,
) -> Result<WorldState, std::collections::TryReserveError> {
    let mut quests = HashSet::new();
    quests.try_reserve(state.quests.len())?;
    for quest in &state.quests {
        let mut copied = String::new();
        copied.try_reserve_exact(quest.len())?;
        copied.push_str(quest);
        quests.insert(copied);
    }
    Ok(WorldState {
        inv: try_copy_map(&state.inv)?,
        inventory_ready: state.inventory_ready,
        worn: try_copy_set(&state.worn)?,
        equipment_ready: state.equipment_ready,
        allow_fetchable_worn: state.allow_fetchable_worn,
        stats: try_copy_map(&state.stats)?,
        combat_level: state.combat_level,
        varps: try_copy_map(&state.varps)?,
        quests,
        map_members: state.map_members,
        establishable: state.establishable.clone(),
        quest_evidence: state.quest_evidence.clone(),
        loc_state: state.loc_state.clone(),
    })
}

/// Per-slot cache of snapshot-derived facts. It never stores quest evidence.
/// Route captures attach evidence from the current context at queue time.
#[derive(Default)]
pub(crate) struct NavWorldStateCache {
    pub(super) key: Option<WorldStateCacheKey>,
    pub(super) state: Option<Arc<WorldState>>,
}

impl NavWorldStateCache {
    pub(crate) fn clear(&mut self) {
        self.key = None;
        self.state = None;
    }

    pub(super) fn get_or_build(
        &mut self,
        key: WorldStateCacheKey,
        snapshot: &GameSnapshot,
        map_members: bool,
    ) -> Arc<WorldState> {
        if self.key != Some(key) {
            self.state = Some(Arc::new(
                WorldState::from_snapshot(snapshot).with_map_members(map_members),
            ));
            self.key = Some(key);
        }
        Arc::clone(
            self.state
                .as_ref()
                .expect("a WorldState cache key always has a backing state"),
        )
    }
}

// The cost probe's baseline arm forces a fresh backing on every active observe.
#[cfg(feature = "observe-cost-profile")]
fn world_state_cache_bypassed() -> bool {
    static BYPASS: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(read_world_state_cache_bypass);
    *BYPASS
}

#[cfg(feature = "observe-cost-profile")]
fn read_world_state_cache_bypass() -> bool {
    std::env::var("BOT_WORLD_STATE_CACHE_BYPASS").is_ok_and(|value| value == "1")
}

/// What one observe pass needs from the world state beyond its position.
pub(crate) struct WorldStateNeeds {
    pub(crate) script_running: bool,
    pub(crate) nav_armed: bool,
    pub(crate) map_members: bool,
}

/// Whether this observe pass needs a [`WorldState`] from the slot snapshot.
/// The cache belongs to one slot and only retains facts while navigation is
/// active. Family generations catch changes within a game tick.
pub(crate) fn nav_world_state_for_observe(
    cache: &mut NavWorldStateCache,
    here: Option<(i32, i32, i32)>,
    snapshot: &GameSnapshot,
    needs: WorldStateNeeds,
    session_epoch: u64,
) -> Option<Arc<WorldState>> {
    let WorldStateNeeds {
        script_running,
        nav_armed,
        map_members,
    } = needs;
    #[cfg(feature = "observe-cost-profile")]
    if world_state_cache_bypassed() {
        cache.clear();
    }

    if here.is_none() || !(script_running || nav_armed) {
        cache.clear();
        return None;
    }
    let key = WorldStateCacheKey::for_snapshot(snapshot, map_members, session_epoch);
    Some(cache.get_or_build(key, snapshot, map_members))
}

/// The script run state an inventory observe is gated on.
pub(crate) struct ScriptInvGate {
    pub(crate) running: bool,
    pub(crate) tick_edge: bool,
}

/// Borrow the current session's inventory only on running tick edges.
pub(crate) fn observe_script_inv(
    gate: ScriptInvGate,
    snapshot: &GameSnapshot,
) -> Option<&[(i32, i32)]> {
    (gate.running && gate.tick_edge).then(|| snapshot.inv())
}

#[cfg(feature = "js")]
/// Project only the client's bounded active-NPC list. A ready scene with no
/// projectable NPCs is an available empty update; a non-ready scene is
/// unavailable so isolates clear any prior geometry.
pub(crate) fn projected_npc_boxes(
    client: &Client,
) -> Option<Vec<script::native::snapshot_source::NpcBoxInput>> {
    if !client.ingame || client.scene_state != 2 {
        return None;
    }
    Some(
        client
            .npc_ids
            .iter()
            .take(usize::try_from(client.npc_count).unwrap_or(0))
            .filter_map(|&index| npc_box_input(client, index))
            .collect(),
    )
}

#[cfg(feature = "js")]
/// One active NPC's overlay box, or `None` when it has no projectable geometry.
fn npc_box_input(
    client: &Client,
    index: i32,
) -> Option<script::native::snapshot_source::NpcBoxInput> {
    let slot = usize::try_from(index).ok()?;
    client::render::npc_overlay_box(client, slot)
        .map(|points| script::native::snapshot_source::NpcBoxInput { index, points })
}

/// Evaluate native NPC projection only for a frame that can post an isolate
/// snapshot. Held running isolates still satisfy this gate because they post
/// the snapshot before dispatching their paint-only tick; idle, paused,
/// compiled-only, and non-tick frames do not consume one.
#[cfg(feature = "js")]
pub(crate) fn project_npc_boxes_for_isolate_snapshot<F>(
    scripts: &ScriptWall,
    name: &str,
    tick_edge: bool,
    project: F,
) -> Option<Vec<script::native::snapshot_source::NpcBoxInput>>
where
    F: FnOnce() -> Option<Vec<script::native::snapshot_source::NpcBoxInput>>,
{
    if !tick_edge {
        return None;
    }
    let consumes_snapshot =
        script_slot(scripts, name).is_some_and(|slot| slot_running_with_surface(&slot));
    if consumes_snapshot {
        project()
    } else {
        None
    }
}

#[cfg(feature = "js")]
fn slot_running_with_surface(slot: &ScriptSlot) -> bool {
    slot.lock()
        .ok()
        .is_some_and(|slot| slot.state() == script::RunState::Running && slot.surface_active())
}
