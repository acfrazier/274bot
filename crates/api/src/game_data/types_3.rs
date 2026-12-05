use super::*;

/// Duel zone rectangles from `minigames/game_duelarena/configs/duelarena.dbrow:1-15`,
/// plus the lobby telejump target in `duel_arena_finish.rs2:75`.
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct DuelZoneFacts {
    /// Six pens in dbrow order (fights first, then obstacles).
    pub pens: Vec<DuelPenFact>,
    /// Challenge area (not a pen).
    pub challenge: DuelAreaRect,
    /// Lobby area (post-fight telejump target).
    pub lobby: DuelAreaRect,
}

/// One generated per-cast rune cost.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
pub struct SpellRune {
    pub alias: String,
    pub id: i32,
    pub name: String,
    pub count: i32,
}

/// Named combat spell from the standard spellbook: the 16 autocast-selectable staff
/// spells plus manual-only damage spells (Crumble Undead, Iban Blast, god strikes).
/// `ssb` is the staff_spells grid index for selectable spells, -1 otherwise.
/// `component_id` is the manual spellbook widget for UseWidgetOn.
/// `impact_spotanim` is the spell's `spotanim_target` id, -1 when unknown.
/// The shared miss splash is the separate `failed_spell_impact` scalar, never per-spell.
#[derive(Debug, Deserialize)]
pub struct SpellFact {
    pub name: String,
    pub source_row: String,
    pub ssb: i32,
    pub component_id: i32,
    pub autocast_selectable: bool,
    pub level: i32,
    pub continue_by_autocast: bool,
    #[serde(default)]
    pub spellcom: String,
    #[serde(default)]
    pub maxhit: i32,
    #[serde(default)]
    pub members: bool,
    #[serde(default)]
    pub wornrequired: Option<String>,
    #[serde(default)]
    pub worn_reqmessage: Option<String>,
    pub impact_spotanim: i32,
    pub runes: Vec<SpellRune>,
}

/// Rune provided by a staff while wielded.
#[derive(Debug, Deserialize, Clone)]
pub struct StaffRune {
    pub alias: String,
    pub id: i32,
    pub name: String,
}

/// Staff that substitutes one or more runes.
#[derive(Debug, Deserialize)]
pub struct StaffFact {
    pub alias: String,
    pub id: i32,
    pub name: String,
    pub runes: Vec<StaffRune>,
}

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

/// Remaining rune cost after staff substitution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemainingRuneCost {
    pub rune: String,
    pub count: i32,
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
