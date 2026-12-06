use super::*;

/// One generated drop-table item, preserving alias/id evidence.
#[derive(Debug, Deserialize, Clone)]
pub struct DropItem {
    pub alias: String,
    pub id: i32,
    pub name: String,
}

/// One selected-revision monster drop row for the four enabled combat cards.
#[derive(Debug, Deserialize, Clone)]
pub struct DropTable {
    pub npc_alias: String,
    pub npc_id: i32,
    pub name: String,
    pub source_block: String,
    pub items: Vec<DropItem>,
    pub display_names: Vec<String>,
}

/// One identified/unidentified herb pair from selected herblore content.
#[derive(Debug, Deserialize, Clone)]
pub struct HerbFact {
    pub key: String,
    pub name: String,
    pub id: i32,
    #[serde(rename = "unidId")]
    pub unid_id: i32,
    pub level: i32,
}

/// One prayer row from selected dbrow/interface/varp joins.
#[derive(Debug, Deserialize, Clone)]
pub struct PrayerFact {
    pub name: String,
    pub level: i32,
    pub source_row: String,
    pub prayer_constant: String,
    pub button_com: i32,
    pub com_alias: String,
    pub varp: i32,
    pub varp_alias: String,
}

/// One pickaxe row from `[pickaxeshop]` stock joined to ObjType base cost.
#[derive(Debug, Deserialize, Clone)]
pub struct PickaxeShopFact {
    pub alias: String,
    pub id: i32,
    pub name: String,
    pub base_cost: i32,
    pub shop_baseline_qty: i32,
}

/// Mapsquare predicate for the enclosed Rune Essence mine (m45_75).
#[derive(Debug, Deserialize, Clone)]
pub struct EssenceRegionFact {
    pub mapsquare_mx: i32,
    pub mapsquare_mz: i32,
    pub predicate: String,
    pub mine_portal_loc_alias: String,
    pub mine_portal_loc_id: i32,
    pub mine_portal_loc_placements: i32,
    pub example_inside: EssenceExampleTile,
}

#[derive(Debug, Deserialize, Clone)]
pub struct EssenceExampleTile {
    pub x: i32,
    pub z: i32,
    pub plane: i32,
}

/// Hand-curated shop-approach tiles, not derived from engine content.
#[derive(Debug, Deserialize, Clone)]
pub struct CuratedVendorTactics {
    pub label: String,
    pub keeper: String,
    pub stand: TileFact,
    pub bank_stand: TileFact,
    pub hop_from: TileFact,
    pub hop_loc: String,
    pub hop_action: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct TileFact {
    pub x: i32,
    pub z: i32,
    pub plane: i32,
}

#[derive(Debug, Deserialize, Clone)]
pub struct AuburyTravelNote {
    pub note: String,
    pub npc_alias: String,
    pub npc_id: i32,
    pub npc_name: String,
    pub already_packed: bool,
    pub return_anchor_constant: String,
    pub return_anchor_coord: String,
    pub return_anchor_role: String,
}

/// Nurmof pickaxe shop + essence region facts (no acquire routing).
#[derive(Debug, Deserialize, Clone)]
pub struct NurmofEssenceFacts {
    pub npc_alias: String,
    pub npc_id: i32,
    pub npc_name: String,
    pub shop_inv: String,
    pub pickaxes: Vec<PickaxeShopFact>,
    pub essence_region: EssenceRegionFact,
    pub aubury_travel: AuburyTravelNote,
    pub curated_vendor_tactics: CuratedVendorTactics,
}

#[derive(Debug, Deserialize, Clone)]
pub struct FlourItemFact {
    pub alias: String,
    pub id: i32,
    pub name: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct FlourLocFact {
    pub alias: String,
    pub id: i32,
    pub name: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct FlourTileFact {
    pub x: i32,
    pub z: i32,
    pub plane: i32,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub mapsquare: Option<String>,
    #[serde(default)]
    pub local: Option<FlourLocalTile>,
    #[serde(default)]
    pub loc_shape: Option<i32>,
    #[serde(default)]
    pub loc_angle: Option<i32>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct FlourLocalTile {
    pub lx: i32,
    pub lz: i32,
}

/// Six Murder Mystery flour facts: quest name, pots, barrel, and three tiles.
#[derive(Debug, Deserialize, Clone)]
pub struct FlourSixFacts {
    pub quest_name: String,
    pub pot: FlourItemFact,
    pub pot_flour: FlourItemFact,
    pub flour_barrel: FlourLocFact,
    pub flour_barrel_object_tile: FlourTileFact,
    pub flour_barrel_approach_tile: FlourTileFact,
    pub bank_tile: FlourTileFact,
}

/// One content-defined delta-sign branch of a held-item seek.
#[derive(Debug, Deserialize, Clone)]
pub struct SeekDirection {
    /// The exact message emitted for this delta sign.
    pub message: String,
    /// The signed direction on the world x axis (`-1`, `0`, or `1`).
    pub dx: i32,
    /// The signed direction on the world z axis (`-1`, `0`, or `1`).
    pub dz: i32,
}

/// Content-derived direction-seeking facts for one held item.
#[derive(Debug, Deserialize, Clone)]
pub struct DirectionSeekFacts {
    /// The held-item object config alias whose handler locates the target.
    pub held: String,
    /// The selected content's operation label for the held item.
    pub op: String,
    /// The NPC config alias spawned when the player is within reveal distance.
    pub npc: String,
    /// The eight exact messages and their delta-sign vectors.
    pub directions: Vec<SeekDirection>,
    /// The exact message emitted when the target is found nearby.
    pub found_message: String,
    /// World-space `[x, z, plane]` centres selected by the random spawn cases.
    pub spawn_centres: Vec<[i32; 3]>,
    /// Maximum radius passed to the spawn procedure's `map_findsquare`.
    pub placement_radius: u16,
    /// Strict NPC appearance threshold from `distance(coord, npc_coord) < N`.
    pub reveal_distance: u16,
    /// Target lifetime passed to the near-branch `npc_add`, in game ticks.
    pub lifetime_ticks: u32,
}

/// A content state that refuses a gather method while it holds. Wire names
/// are the extractor's `forbidden_states` strings.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum GatherForbiddenState {
    /// The memberfish guard `~mm_wearing_greegree = true`: refused while the
    /// player wears a greegree (`mm_greegree` category).
    MonkeyForm,
}

/// One generated `gather_resources` row. `key` is the selectable setting value;
/// `aliases` keeps pre-group fishing ids resolvable; `selectable == false` rows carry a `gap` code.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GatherResourceOption {
    pub skill: String,
    /// First method id, retained as the representative method for consumers
    /// that need one (e.g. resource-level rows).
    pub method: String,
    pub methods: Vec<String>,
    pub aliases: Vec<String>,
    pub key: String,
    pub resources: Vec<String>,
    pub label: String,
    #[serde(default)]
    pub level: u16,
    pub selectable: bool,
    #[serde(default)]
    pub gap: Option<String>,
    /// Content states that refuse this row's methods while they hold.
    #[serde(default)]
    pub forbidden_states: Vec<GatherForbiddenState>,
}

/// A build-time named gathering camp. Its box selects a resource anchor;
/// runtime gathering still uses the operator's radius around that anchor.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct GatherSiteOption {
    pub id: String,
    pub skill: String,
    pub label: String,
    pub region: crate::gather_methods::SceneRegionInput,
    pub keys: Vec<GatherSiteKey>,
    /// Walk requirements the Gatherer already enforces through nav. The label
    /// names them; no gate reads this list. Empty when nothing gates the site.
    #[serde(default)]
    pub requires: Vec<GatherSiteRequirement>,
    /// User-facing reason that Bank mode cannot use this site. Other dispositions remain available.
    #[serde(default)]
    pub banking_unavailable: Option<String>,
}

/// One requirement a published gather site names. `kind` selects the variant.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GatherSiteRequirement {
    /// A skill at or above `level` (`stat(skill) >= level`).
    Skill { skill: String, level: u16 },
    /// A quest that must be complete.
    Quest { name: String },
    /// An item that must be worn (`inv_total(worn, item) > 0`), named for the label.
    Worn { item: i32, name: String },
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GatherSiteKey {
    pub key: String,
    pub count: usize,
}
