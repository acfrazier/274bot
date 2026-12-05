use super::*;

/// One selected-cache object row. Aliases come from generated server data;
/// no runtime normalization or alias invention is applied.
#[derive(Debug, Deserialize)]
pub struct GameItem {
    pub alias: Option<String>,
    pub id: i32,
    pub name: Option<String>,
    pub cost: i32,
    pub stackable: bool,
    pub members: bool,
    pub certificate_link: i32,
    pub certificate_template: i32,
    pub wear_position: i32,
    pub wear_position_2: i32,
    pub wear_position_3: i32,
    /// Whether the object has a male worn model (`manwear != -1`).
    pub worn_model: bool,
    /// Selected content category assigned to this item; absent when the object is uncategorized.
    #[serde(default)]
    pub category: Option<String>,
    /// The engine's decoded trade flag: `tradeable=no`, a nonzero
    /// `dummyitem`, or the note of an untradeable item clears it.
    pub tradeable: bool,
    /// A pile-size model another obj names in `countobj`: it repeats the
    /// base item's name and is not a separate item.
    pub stack_variant: bool,
    /// True when the obj carries `param=destroy_death,^true`; read by the death keep
    /// (`player/scripts/death.rs2:198,211`).
    #[serde(default)]
    pub destroy_death: bool,
}

/// One selected object referenced by a combat fact.
#[derive(Debug, Deserialize, Clone)]
pub struct NamedFact {
    pub alias: String,
    pub id: i32,
    pub name: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct StatChange {
    pub stat: String,
    pub base: i32,
    pub percent: i32,
}

#[derive(Debug, Deserialize, Clone)]
pub struct StatHeal {
    pub stat: String,
    pub base: i32,
    pub percent: i32,
}

#[derive(Debug, Deserialize, Clone)]
pub struct ConsumptionFact {
    pub item: NamedFact,
    pub source_row: String,
    pub source_file: String,
    #[serde(default)]
    pub effect: String,
    /// Nullable eat-delay argument passed by the selected consume.rs2 handler.
    #[serde(default)]
    pub eat_delay_arg: Option<i32>,
    /// Nullable skill/action-delay argument passed by the selected consume.rs2 handler.
    #[serde(default)]
    pub skill_delay_arg: Option<i32>,
    /// Optional consume-message `p_delay` argument; absent source data means no delay call.
    #[serde(default)]
    pub message_delay: Option<i32>,
    #[serde(default)]
    pub stat_change: Vec<StatChange>,
    #[serde(default)]
    pub stat_heal: Vec<StatHeal>,
    #[serde(default)]
    pub heal_energy: Vec<i32>,
    pub qualification: String,
    #[serde(default)]
    pub next_stage: Option<String>,
    #[serde(default)]
    pub dose_family: Option<String>,
    #[serde(default)]
    pub dose_count: Option<u8>,
}

impl ConsumptionFact {
    /// Returns this row's fixed hitpoint heal when its canonical qualification is valid.
    pub fn fixed_hp_heal(&self) -> Option<i32> {
        let heal = self.stat_heal.as_slice();
        (self.qualification == "fixed_hp_heal"
            && heal.len() == 1
            && heal[0].stat == "hitpoints"
            && heal[0].percent == 0
            && heal[0].base > 0)
            .then(|| heal[0].base)
    }
}

pub(super) fn ascii_fold_hash(value: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in value.bytes() {
        hash ^= u64::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// One selected pickpocket spawn target, with the NPC's own respawn window.
#[derive(Debug, Deserialize)]
pub(super) struct PickpocketNpc {
    pub(super) id: i32,
    pub(super) name: String,
    /// `NpcType.respawnrate` in game ticks. The generator writes the engine
    /// default 100 when the config declares none (`NpcType.ts:105`).
    pub(super) respawn_ticks: u32,
}

#[derive(Debug, Deserialize)]
pub(super) struct PickpocketFact {
    pub(super) npcs: Vec<PickpocketNpc>,
    pub(super) level: i32,
}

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

/// Packed Duel Arena modal roots, offer containers, rule toggle and controls.
///
/// `rule_buttons` holds the 14 rule-toggle components from
/// `minigames/game_duelarena/scripts/duel_arena_settings.rs2:1-85`, indexed by
/// the `duelarena.constant:1-14` bit values (`NoForfeit = 0` .. `NoSpecs = 13`).
#[derive(Debug, Deserialize, Clone, Copy)]
pub struct DuelControls {
    pub select_modal: i32,
    pub confirm_modal: i32,
    pub win_modal: i32,
    pub select_accept: i32,
    pub confirm_accept: i32,
    pub select_partner: i32,
    pub select_status: i32,
    pub confirm_status: i32,
    pub select_mine: i32,
    pub select_theirs: i32,
    pub confirm_mine: i32,
    pub confirm_theirs: i32,
    pub obstacles: i32,
    pub options_varp: i32,
    /// Rule-toggle component per duel-option bit; 0 when the generated data predates it.
    #[serde(default)]
    pub rule_buttons: [i32; 14],
}

impl DuelControls {
    pub fn available(&self) -> bool {
        self.select_modal >= 0
            && self.confirm_modal >= 0
            && self.win_modal >= 0
            && self.select_accept >= 0
            && self.confirm_accept >= 0
            && self.select_partner >= 0
            && self.select_status >= 0
            && self.confirm_status >= 0
            && self.select_mine >= 0
            && self.select_theirs >= 0
            && self.confirm_mine >= 0
            && self.confirm_theirs >= 0
            && self.obstacles >= 0
            && self.options_varp >= 0
    }

    /// Rule-toggle component for duel-option bit `bit` (0–13), or `None` when absent.
    pub fn rule_button(self, bit: u8) -> Option<i32> {
        self.rule_buttons
            .get(usize::from(bit))
            .copied()
            .filter(|id| *id > 0)
    }
}

/// Packed combat-tab spec bar for one weapon interface root.
#[derive(Debug, Deserialize, Clone)]
pub struct SpecialBar {
    pub root: String,
    pub root_id: i32,
    pub bar: i32,
}

/// Weapon that carries both `specwep` and a positive `sa_energy` cost.
#[derive(Debug, Deserialize, Clone)]
pub struct SpecialWeapon {
    pub alias: String,
    pub id: i32,
    pub name: String,
    pub cost: i32,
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
