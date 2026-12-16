use super::*;
#[derive(Debug, Clone, Default, Serialize)]
pub struct Observation {
    pub ingame: bool,
    pub scene_state: i32,
    pub player: Option<String>,
    pub tile: Option<(i32, i32, i32)>,
    pub combat_level: i32,
    pub tick: u32,
    pub items: BTreeMap<String, i32>,
    pub item_ids: BTreeMap<i32, i32>,
    pub bank: BTreeMap<String, i32>,
    pub bank_ids: BTreeMap<i32, i32>,
    pub bank_open: bool,
    pub bank_loaded: bool,
    pub bank_generation: u64,
    /// Bounded native receipt for ScriptRunner.stop from this Start. The
    /// panel log queue is not consumed to populate it.
    pub script_lifecycle: Option<script::ScriptLifecycleReceipt>,
    /// Native base skill levels from the snapshot stat table.
    pub levels: BTreeMap<String, i32>,
    /// Native effective skill levels, retained separately for fixture gates.
    pub effective_levels: BTreeMap<String, i32>,
    pub xp: BTreeMap<String, i32>,
    /// Only varps explicitly used by a core witness; do not clone the full table.
    pub varps: BTreeMap<i32, i32>,
    pub chat: Vec<(i32, String)>,
    pub loc_facts: Vec<BoundedLoc>,
    pub npc_facts: Vec<BoundedNpc>,
    pub magic_tree_ready: bool,
    pub dormant_rocks_seen: bool,
    pub ground_loot: Vec<BoundedGround>,
    pub local_in_combat: bool,
    /// Frozen snapshot positive-hit predicate. Zero/blocked/expired hits do not qualify.
    pub taking_damage: bool,
    pub local_target_npc: Option<usize>,
    pub local_health: i32,
    pub local_animation: i32,
    /// Current-frame guardian publication, produced before snapshot observe.
    pub guardian: BoundedGuardian,
    pub equipment_ids: BTreeMap<i32, i32>,
    pub main_modal: i32,
    pub widget_ids: BTreeSet<i32>,
    /// Compact open-shop stock (empty while the shop is down). Not a full
    /// shop clone.
    pub shop_open: bool,
    pub shop_stock: Vec<BoundedShopItem>,
    /// Posted anvil/main-skill-multi row ids this frame (empty if the panel
    /// was not decoded). Chat `make_products` does not fill this.
    pub main_make_ids: BTreeSet<i32>,
    /// Already-published inspect terminal, attached only for inspect Core
    /// cases. Default empty; `from_snapshot` does not copy hops.
    pub route_inspect_seq: u64,
    pub route_inspect_generation: u64,
    pub route_inspect_request_id: u64,
    pub route_inspect_ok: bool,
    pub route_inspect_reason: String,
    #[serde(rename = "route_inspect_hops")]
    pub route_inspect_hops: Vec<RouteInspectHopFact>,
    /// `InspectNav.generation` even when no terminal is published.
    /// Missing-terminal Observation defaults are 0 and are not this value.
    pub route_inspect_live_generation: u64,
    pub route_inspect_has_terminal: bool,
}

/// Compact hop projection for Core JSON. Only `locName` is copied from the
/// already-published host terminal.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RouteInspectHopFact {
    pub loc_name: String,
}

/// Identity/freshness/ok/hop names already published by the host inspect
/// terminal. Copied only when the active Core case asks for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteInspectPublished {
    pub live_generation: u64,
    pub has_terminal: bool,
    pub seq: u64,
    pub generation: u64,
    pub request_id: u64,
    pub ok: bool,
    pub reason: String,
    pub hop_loc_names: Vec<String>,
}
/// One loc retained for these named cases. The live loc sweep is not copied.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BoundedLoc {
    pub id: i32,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub name: Option<String>,
    pub open: bool,
}

/// Compact prior-frame guardian fact. Not a history buffer and not the chrome row.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct BoundedGuardian {
    pub kind: Option<String>,
    pub name: Option<String>,
    pub ours: bool,
    pub hold: bool,
}

/// Compact NPC identity used by combat cores. The live NPC sweep is not copied.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BoundedNpc {
    pub index: usize,
    pub name: Option<String>,
    pub health: i32,
    pub total_health: i32,
    pub animation: i32,
    pub in_combat: bool,
    pub targeting_local: bool,
    pub tile: (i32, i32, i32),
    pub distance: i32,
}

/// Compact ground loot of combat-core item ids. The live ground sweep is not copied.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BoundedGround {
    pub id: i32,
    pub count: i32,
    pub tile: (i32, i32, i32),
    pub distance: i32,
}

/// One posted shop-stock row retained for shop-buyout cores.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BoundedShopItem {
    pub id: i32,
    pub count: i32,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FlaxLocFailureFact {
    pub id: i32,
    pub tile: (i32, i32, i32),
    pub name: Option<String>,
    pub actions: Vec<String>,
    pub field_distance: i32,
    pub player_distance: i32,
    pub reachable: bool,
    pub reachable_adj: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FlaxAioPickFailureFacts {
    pub player_tile: Option<(i32, i32, i32)>,
    pub field_center: (i32, i32, i32),
    pub field_scope: i32,
    pub at_field: bool,
    pub bank_open: bool,
    pub bank_loaded: bool,
    pub bank_generation: u64,
    pub reachability_source: &'static str,
    pub adapter_query: &'static str,
    pub reachability_available: bool,
    pub relevant_locs: Vec<FlaxLocFailureFact>,
    pub nearest_reachable: Option<(i32, i32, i32)>,
}

pub fn failure_diagnostic(case: CoreCase, snapshot: &GameSnapshot, names: &ObjNames) -> Value {
    let observation = Observation::from_snapshot(snapshot, names);
    json!({
        "observation": &observation,
        "flax_aio_pick": flax_aio_pick_failure_facts(
            case,
            &observation,
            snapshot.scene(),
            snapshot.locs(),
        ),
    })
}

impl Observation {
    pub fn from_snapshot(snapshot: &GameSnapshot, names: &ObjNames) -> Self {
        let mut observation = Self::from_inventory(snapshot, names);
        observation.fill_identity(snapshot);
        observation.fill_stats(snapshot);
        observation.fill_local_and_world(snapshot);
        observation
    }

    /// Inventory, bank and equipment counts; every other field is defaulted.
    fn from_inventory(snapshot: &GameSnapshot, names: &ObjNames) -> Self {
        let (items, item_ids) = inventory_counts(snapshot, names);
        let (bank, bank_ids) = bank_counts(snapshot, names);
        Self {
            items,
            item_ids,
            bank,
            bank_ids,
            equipment_ids: equipment_counts(snapshot),
            ..Self::default()
        }
    }

    /// Scene, player, bank session, combat, damage, modal, widget and shop state.
    fn fill_identity(&mut self, snapshot: &GameSnapshot) {
        self.ingame = snapshot.ingame() && snapshot.attached();
        self.scene_state = snapshot.scene_state();
        self.player = snapshot
            .local_player()
            .and_then(|local| local.player.actor.name.clone());
        self.tile = snapshot.tile();
        self.combat_level = snapshot
            .local_player()
            .map(|local| local.player.combat_level)
            .unwrap_or(0);
        self.tick = snapshot.tick();
        self.bank_open = snapshot.bank_component_id() >= 0;
        self.bank_loaded = snapshot.bank_loaded();
        self.bank_generation = snapshot.bank_session_generation();
        self.taking_damage = snapshot.taking_damage();
        self.main_modal = snapshot.modals().main;
        self.fill_shop_and_widgets(snapshot);
    }

    /// Open widgets, the shop stock, and the items the main modal can make.
    fn fill_shop_and_widgets(&mut self, snapshot: &GameSnapshot) {
        self.widget_ids = snapshot
            .widgets()
            .iter()
            .map(|widget| widget.component_id)
            .collect();
        self.shop_open = snapshot.shop().open;
        self.shop_stock = snapshot
            .shop()
            .stock
            .iter()
            .filter(|item| item.count > 0 && item.def.id >= 0)
            .take(16)
            .map(|item| BoundedShopItem {
                id: item.def.id,
                count: item.count,
            })
            .collect();
        self.main_make_ids = snapshot
            .main_make()
            .iter()
            .filter(|item| item.def.id >= 0)
            .take(16)
            .map(|item| item.def.id)
            .collect();
    }

    /// Skill levels and experience, varps and chat lines.
    fn fill_stats(&mut self, snapshot: &GameSnapshot) {
        self.xp = snapshot
            .stats()
            .iter()
            .map(|stat| (stat.name.to_ascii_lowercase(), stat.xp))
            .collect();
        self.levels = snapshot
            .stats()
            .iter()
            .map(|stat| (stat.name.to_ascii_lowercase(), stat.base))
            .collect();
        self.effective_levels = snapshot
            .stats()
            .iter()
            .map(|stat| (stat.name.to_ascii_lowercase(), stat.effective))
            .collect();
        self.varps = snapshot
            .varps()
            .iter()
            .filter(|varp| {
                matches!(
                    varp.index,
                    BRIMHAVEN_ARENA_VARP
                        | AUTOCAST_MAGIC_VARP
                        | COMBAT_MODE_VARP
                        | SA_ENERGY_VARP
                        | SA_ARMED_VARP
                        | VARP_TARGET_COUNT
                        | VARP_TARGET_SCORE
                        | VARP_TARGET_HIT
                )
            })
            .map(|varp| (varp.index, varp.value))
            .collect();
        self.chat = snapshot
            .chat_lines()
            .iter()
            .map(|line| (line.sequence, line.text.clone()))
            .collect();
    }

    /// The local player's combat state, then the nearby locs, NPCs and ground items.
    fn fill_local_and_world(&mut self, snapshot: &GameSnapshot) {
        let local = snapshot.local_player();
        self.local_in_combat = local.is_some_and(|player| player.player.actor.in_combat);
        self.local_target_npc = local
            .and_then(|player| player.player.actor.target)
            .and_then(|target| (target.kind == ActorKind::Npc).then_some(target.index));
        self.local_health = local.map(|player| player.player.actor.health).unwrap_or(0);
        self.local_animation = local
            .map(|player| player.player.actor.animation)
            .unwrap_or(0);
        self.loc_facts = bounded_locs(snapshot);
        self.magic_tree_ready = magic_tree_chop_ready(snapshot);
        let (npc_facts, dormant_rocks_seen) =
            npc_facts(snapshot, snapshot.self_slot(), self.local_target_npc);
        self.npc_facts = npc_facts;
        self.dormant_rocks_seen = dormant_rocks_seen;
        self.ground_loot = bounded_ground(snapshot);
    }

    pub fn attach_route_inspect(&mut self, published: RouteInspectPublished) {
        self.route_inspect_live_generation = published.live_generation;
        self.route_inspect_has_terminal = published.has_terminal;
        self.route_inspect_seq = published.seq;
        self.route_inspect_generation = published.generation;
        self.route_inspect_request_id = published.request_id;
        self.route_inspect_ok = published.ok;
        self.route_inspect_reason = published.reason;
        self.route_inspect_hops = published
            .hop_loc_names
            .into_iter()
            .map(|loc_name| RouteInspectHopFact { loc_name })
            .collect();
    }

    pub fn item(&self, name: &str) -> i32 {
        self.items.get(name).copied().unwrap_or(0)
    }

    pub fn skill_xp(&self, name: &str) -> i32 {
        self.xp.get(name).copied().unwrap_or(0)
    }

    /// The inventory count of a catalog item alias.
    pub fn inventory_count(&self, alias: &'static str) -> i32 {
        self.item_id(catalog_item_id(alias))
    }

    /// The bank count of a catalog item alias.
    pub fn bank_count(&self, alias: &'static str) -> i32 {
        self.bank_item_id(catalog_item_id(alias))
    }

    pub fn item_id(&self, id: i32) -> i32 {
        self.item_ids.get(&id).copied().unwrap_or(0)
    }

    pub fn bank_item(&self, name: &str) -> i32 {
        self.bank.get(name).copied().unwrap_or(0)
    }

    pub fn bank_item_id(&self, id: i32) -> i32 {
        self.bank_ids.get(&id).copied().unwrap_or(0)
    }

    pub fn level(&self, name: &str) -> i32 {
        self.levels.get(name).copied().unwrap_or(0)
    }

    pub fn effective_level(&self, name: &str) -> i32 {
        self.effective_levels.get(name).copied().unwrap_or(0)
    }

    pub fn varp(&self, index: i32) -> i32 {
        self.varps.get(&index).copied().unwrap_or(0)
    }

    pub fn equipment_id(&self, id: i32) -> i32 {
        self.equipment_ids.get(&id).copied().unwrap_or(0)
    }

    pub fn has_widget(&self, id: i32) -> bool {
        self.widget_ids.contains(&id)
    }

    pub fn shop_item_id(&self, id: i32) -> i32 {
        self.shop_stock
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.count)
            .unwrap_or(0)
    }

    pub fn has_main_make(&self, id: i32) -> bool {
        self.main_make_ids.contains(&id)
    }
}

pub fn combat_npc_name(name: Option<&str>) -> bool {
    matches!(
        name.map(str::trim),
        Some("Chaos druid" | "Moss giant" | "Giant" | "Guard")
    )
}

/// One compact combat/fact record from the published npc family. The
/// `targeting_local` flag is recomputed here rather than copied, so a decoded
/// face target is the only source of that claim.
pub(crate) fn bounded_combat_npc(npc: &NpcView, self_slot: i32) -> BoundedNpc {
    BoundedNpc {
        index: npc.index,
        name: npc.name.clone(),
        health: npc.health,
        total_health: npc.total_health,
        animation: npc.animation,
        in_combat: npc.in_combat,
        targeting_local: npc.target.is_some_and(|target| {
            target.kind == ActorKind::Player && self_slot >= 0 && target.index == self_slot as usize
        }),
        tile: (npc.tile.x, npc.tile.z, npc.tile.level),
        distance: npc.distance,
    }
}

/// A dormant RockCrab `Rocks` parked inside the supported field. This is the
/// field predicate the scoped stand is audited against; it is identity
/// evidence for the activation witness, never combat evidence on its own.
pub(crate) fn dormant_rock_in_field(npc: &NpcView) -> bool {
    npc.name.as_deref() == Some(ROCK_CRAB_DORMANT_NAME)
        && npc.tile.level == ROCK_CRAB_SPOT.2
        && (npc.tile.x - ROCK_CRAB_SPOT.0)
            .abs()
            .max((npc.tile.z - ROCK_CRAB_SPOT.1).abs())
            <= ROCK_CRAB_FIELD_RADIUS
}

pub fn unidentified_herb_id(id: i32) -> bool {
    id == catalog_item_id("unidentified_lantadyme")
        || matches!(
            id,
            199 | 201 | 203 | 205 | 207 | 209 | 211 | 213 | 215 | 217 | 219
        )
}

pub fn noted_herb_id(id: i32) -> bool {
    id == catalog_item_id("cert_unidentified_lantadyme")
        || matches!(
            id,
            200 | 202 | 204 | 206 | 208 | 210 | 212 | 214 | 216 | 218 | 220
        )
}

pub fn combat_ground_id(id: i32) -> bool {
    unidentified_herb_id(id)
        || noted_herb_id(id)
        || id == catalog_item_id("naturerune")
        || id == catalog_item_id("lawrune")
        || id == catalog_item_id("big_bones")
        || id == catalog_item_id("cert_big_bones")
        || id == catalog_item_id("limpwurt_root")
        || id == catalog_item_id("cert_limpwurt_root")
        || id == catalog_item_id("bones")
        || id == catalog_item_id("cert_bones")
}

pub fn keep_bounded_loc(id: i32, name: Option<&str>) -> bool {
    matches!(
        id,
        WOODEN_DOOR_CLOSED_ID | WOODEN_DOOR_OPEN_ID | WOODEN_GATE_CLOSED_ID | WOODEN_GATE_OPEN_ID
    ) || name.is_some_and(|name| {
        let n = name.trim().to_ascii_lowercase();
        n == "door" || n.ends_with(" door") || n.contains("gate") || n == "fire"
    })
}

pub fn loc_name_matches(name: Option<&str>, gate: bool) -> bool {
    let n = name.unwrap_or("").trim().to_ascii_lowercase();
    if n.is_empty() {
        return false;
    }
    if gate {
        n.contains("gate")
    } else {
        n == "door" || n.ends_with(" door") || n.contains("gate")
    }
}

pub fn loc_at(
    observation: &Observation,
    id: i32,
    tile: (i32, i32, i32),
    radius: i32,
) -> Option<&BoundedLoc> {
    observation.loc_facts.iter().find(|loc| {
        loc.id == id
            && loc.level == tile.2
            && (loc.x - tile.0).abs().max((loc.z - tile.1).abs()) <= radius
    })
}

pub fn near(tile: Option<(i32, i32, i32)>, target: (i32, i32, i32), radius: i32) -> bool {
    let Some((x, z, level)) = tile else {
        return false;
    };
    level == target.2 && (x - target.0).abs().max((z - target.1).abs()) <= radius
}

pub fn empty_pack(observation: &Observation) -> bool {
    observation.item_ids.values().copied().sum::<i32>() == 0
}
pub(super) fn empty_worn(observation: &Observation) -> bool {
    observation.equipment_ids.values().copied().sum::<i32>() == 0
}
pub fn held_id(observation: &Observation, id: i32) -> i32 {
    observation.item_id(id) + observation.equipment_id(id)
}
