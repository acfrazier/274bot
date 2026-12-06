use super::*;

/// staff_spells grid base: component 1830 + ssb. Autocast prefers the selected
/// cache's `AutocastControls.spell_grid_base`; inventory-target casts use posted buttons.
pub const STAFF_SPELLS_COM0: i32 = 1830;

/// Packed combat-tab autocast controls from the selected interface/varp archives.
#[derive(Debug, Deserialize, Clone, Copy)]
pub struct AutocastControls {
    pub staff_tab_root: i32,
    pub spell_text_component: i32,
    pub spell_panel_root: i32,
    pub choose_com: i32,
    pub toggle_com: i32,
    pub spell_grid_base: i32,
    pub magic_varp: i32,
    pub selected_value: i32,
    pub armed_value: i32,
}

impl AutocastControls {
    pub fn available(&self) -> bool {
        self.staff_tab_root >= 0
            && self.spell_text_component >= 0
            && self.spell_panel_root >= 0
            && self.choose_com >= 0
            && self.toggle_com >= 0
            && self.spell_grid_base >= 0
            && self.magic_varp >= 0
    }
}

/// Packed non-target spellbook teleport from selected cache metadata.
/// Distinguished from target combat/enchant spells by a `tele_coord` row.
#[derive(Debug, Deserialize, Clone)]
pub struct TeleportSpell {
    pub name: String,
    pub source_row: String,
    pub spell: String,
    pub component_id: i32,
    pub members: bool,
    pub level: i32,
    pub runes: Vec<SpellRune>,
    pub experience: i32,
    pub tele_coord: String,
    pub x: i32,
    pub z: i32,
    pub plane: i32,
}

impl TeleportSpell {
    pub fn available(&self) -> bool {
        self.component_id >= 0 && self.level > 0 && !self.name.is_empty()
    }

    /// The requirements [`crate::spell_requirements::check`] decides.
    pub fn need(&self) -> crate::spell_requirements::SpellNeed<'_> {
        crate::spell_requirements::SpellNeed {
            level: self.level,
            members: self.members,
            runes: &self.runes,
            worn: None,
        }
    }
}

/// What a spell is cast on: the `actiontarget=` word of its magic-tab button
/// (`scripts/skill_magic/interfaces/magic.if`; `ComActionTarget` in the
/// engine's `Component.ts`).
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum CastAim {
    /// `npc`.
    #[serde(rename = "npc")]
    Npc,
    /// `player`.
    #[serde(rename = "player")]
    Player,
    /// `obj`: an item lying on the ground.
    #[serde(rename = "obj")]
    GroundItem,
    /// `loc`.
    #[serde(rename = "loc")]
    Loc,
    /// `heldobj`: an item in the pack.
    #[serde(rename = "heldobj")]
    HeldItem,
}

/// A spellbook row that is neither a teleport nor a combat spell: enchant,
/// orb charging, alchemy, Superheat Item, Bones to Bananas, Telekinetic Grab
/// and Charge. `name` is the magic tab button's own `action=` label.
#[derive(Debug, Deserialize, Clone)]
pub struct UtilitySpell {
    /// Display name, the button's `action=` label.
    pub name: String,
    /// The `magic_spell_table` dbrow name.
    pub source_row: String,
    /// The row's `spell` constant without `^` (for example `water_orb`).
    pub spell: String,
    /// The `magic:<spell>` component in the interface pack.
    pub component_id: i32,
    /// Members only.
    pub members: bool,
    /// Magic level required.
    pub level: i32,
    /// Runes spent per cast.
    pub runes: Vec<SpellRune>,
    /// Magic experience per cast, times ten.
    pub experience: i32,
    /// What the spell is cast on; empty casts on the player.
    pub targets: Vec<CastAim>,
}

/// One spellbook entry a Quester `cast` step can cast, joined from the
/// teleport, utility and combat spell tables.
#[derive(Debug, Clone, Copy)]
pub struct CastSpell<'a> {
    /// Display name.
    pub name: &'a str,
    /// The `magic_spell_table` or combat dbrow name.
    pub source_row: &'a str,
    /// The magic tab component the cast starts from.
    pub component_id: i32,
    /// Magic level required.
    pub level: i32,
    /// Members only.
    pub members: bool,
    /// Runes spent per cast, before any staff substitution.
    pub runes: &'a [SpellRune],
    /// What the spell is cast on; empty casts on the player (teleports).
    pub aims: &'a [CastAim],
    /// The worn item the cast requires (`wornrequired`: the god staves, Iban's
    /// staff).
    pub worn: Option<crate::spell_requirements::WornNeed<'a>>,
}

impl<'a> CastSpell<'a> {
    /// The requirements [`crate::spell_requirements::check`] decides.
    pub fn need(&self) -> crate::spell_requirements::SpellNeed<'a> {
        crate::spell_requirements::SpellNeed {
            level: self.level,
            members: self.members,
            runes: self.runes,
            worn: self.worn,
        }
    }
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

/// Remaining rune cost after staff substitution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemainingRuneCost {
    pub rune: String,
    pub count: i32,
}
