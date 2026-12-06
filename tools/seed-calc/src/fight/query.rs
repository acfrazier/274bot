//! Query-facing types: selectors, combat styles, stats and the fight query itself.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Selector {
    Id(i32),
    Name(String),
}
impl Selector {
    pub fn matches(&self, id: i32, alias: &str, display: Option<&str>) -> bool {
        match self {
            Self::Id(wanted) => *wanted == id,
            Self::Name(wanted) => {
                wanted.eq_ignore_ascii_case(alias)
                    || display.is_some_and(|name| wanted.eq_ignore_ascii_case(name))
            }
        }
    }
}
pub fn default_weapon() -> Option<Selector> {
    Some(Selector::Name("bronze_scimitar".into()))
}
pub fn one() -> u8 {
    1
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    #[default]
    Accurate,
    Aggressive,
    Defensive,
    Controlled,
    Ranged,
    Magic,
}
impl Style {
    pub fn bonuses(self) -> [u32; 3] {
        match self {
            Self::Accurate => [3, 0, 0],
            Self::Aggressive => [0, 3, 0],
            Self::Defensive => [0, 0, 3],
            Self::Controlled => [1, 1, 1],
            Self::Ranged | Self::Magic => [0; 3],
        }
    }
    pub fn code(self) -> u8 {
        match self {
            Self::Accurate => 0,
            Self::Aggressive => 1,
            Self::Controlled => 2,
            Self::Defensive => 3,
            Self::Ranged | Self::Magic => 0,
        }
    }
    pub fn melee(self) -> bool {
        !matches!(self, Self::Ranged | Self::Magic)
    }
}
pub fn base40() -> u8 {
    40
}
pub fn default_free_slots() -> u8 {
    28
}
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stats {
    pub attack: u8,
    pub strength: u8,
    pub defence: u8,
    pub hitpoints: u8,
    #[serde(default = "base40")]
    pub magic: u8,
    #[serde(default = "base40")]
    pub ranged: u8,
}
impl Stats {
    pub fn policy(level: u8, style: Style) -> Self {
        Self {
            attack: level,
            strength: level,
            defence: level,
            hitpoints: level.max(10),
            magic: 40,
            ranged: if style == Style::Ranged { 50 } else { 40 },
        }
    }
    pub fn with_raise(mut self, stat: CombatStat, level: u8) -> Self {
        match stat {
            CombatStat::Attack => self.attack = level,
            CombatStat::Strength => self.strength = level,
            CombatStat::Defence => self.defence = level,
            CombatStat::Hitpoints => self.hitpoints = level,
        }
        self
    }
    pub fn valid(self) -> bool {
        [
            self.attack,
            self.strength,
            self.defence,
            self.hitpoints,
            self.magic,
            self.ranged,
        ]
        .iter()
        .all(|v| (1..=99).contains(v))
    }
}

#[derive(Clone, Copy)]
pub enum CombatStat {
    Attack,
    Strength,
    Defence,
    Hitpoints,
}

impl CombatStat {
    pub const POLICY_ORDER: [Self; 4] =
        [Self::Attack, Self::Strength, Self::Defence, Self::Hitpoints];

    pub fn name(self) -> &'static str {
        match self {
            Self::Attack => "Attack",
            Self::Strength => "Strength",
            Self::Defence => "Defence",
            Self::Hitpoints => "Hitpoints",
        }
    }
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FightQuery {
    #[serde(default)]
    pub label: Option<String>,
    pub npc: Selector,
    pub facts: std::path::PathBuf,
    #[serde(default = "default_weapon")]
    pub weapon: Option<Selector>,
    #[serde(default)]
    pub style: Style,
    #[serde(default)]
    pub worn_items: Vec<Selector>,
    #[serde(default)]
    pub food: Option<Selector>,
    #[serde(default)]
    pub ammunition: Option<Selector>,
    #[serde(default)]
    pub spell: Option<String>,
    /// Maximum available count to search; each food occupies one free slot.
    #[serde(default)]
    pub food_count: u8,
    #[serde(default = "default_free_slots", alias = "free_inventory_slots")]
    pub free_slots: u8,
    /// Omit candidate to request only the minimum-policy search.
    #[serde(default)]
    pub candidate: Option<Stats>,
    /// One NPC only. Larger counts are explicitly not modelled.
    #[serde(default = "one")]
    pub npc_count: u8,
    /// Consecutive single-NPC fights, carrying HP, food and regeneration.
    #[serde(default = "one")]
    pub sequential_kills: u8,
    /// Default assumes an aggressive NPC ready at tick zero. Player damage lands at tick one.
    #[serde(default)]
    pub player_initiates: bool,
}
