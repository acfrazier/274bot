//! Supplement facts, error types, and selector resolution against selected game data.
use api::game_data::{NpcNameRow, SelectedGameData};
use script::combat::risk::KindRisk;
use script::combat::select::facts::npc_max_hit;
use script::combat::CombatTables;
use serde::Deserialize;
use thiserror::Error;

use super::query::{Selector, Style};

#[derive(Debug, Error)]
pub enum FightError {
    #[error("cannot read fight facts: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot decode fight facts: {0}")]
    Json(#[from] serde_json::Error),
    #[error("survival state graph exceeded {limit} states after reaching {states}")]
    StateLimit { limit: usize, states: usize },
    #[error("{0}")]
    Input(String),
    #[error("{0}")]
    NotModelled(String),
}

#[derive(Debug, Deserialize)]
pub struct Facts {
    pub revision: i32,
    pub npcs: Vec<NpcRoll>,
    pub weapons: Vec<Weapon>,
    #[serde(default)]
    pub items: Vec<ItemFact>,
    #[serde(default)]
    pub foods: Vec<FoodSource>,
}
#[derive(Debug, Deserialize)]
pub struct FoodSource {
    pub id: i32,
    pub alias: String,
    pub source: String,
}
#[derive(Debug, Deserialize)]
pub struct NpcRoll {
    pub id: i32,
    pub config: String,
    pub attack: u32,
    pub defence: u32,
    pub attack_bonus: i32,
    pub defence_bonus: [i32; 3],
    pub hitpoints: i32,
    pub strength: i32,
    pub strength_bonus: i32,
    pub attackrate: u8,
    pub source: String,
}
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WeaponKind {
    Melee,
    Ranged,
}
#[derive(Debug, Deserialize)]
pub struct WearRequirement {
    pub attack: u8,
    pub strength: u8,
    pub defence: u8,
    pub ranged: u8,
    pub magic: u8,
    pub quest_gated: bool,
}
#[derive(Debug, Deserialize)]
pub struct ItemFact {
    pub id: i32,
    pub config: String,
    pub attack_bonus: [i32; 5],
    pub defence_bonus: [i32; 5],
    pub strength_bonus: i32,
    pub range_bonus: i32,
    pub wear: WearRequirement,
    pub source: String,
    pub wear_source: String,
}
#[derive(Debug, Deserialize)]
pub struct Weapon {
    pub id: Option<i32>,
    pub config: String,
    pub kind: WeaponKind,
    pub attack_bonus: [i32; 5],
    pub defence_bonus: [i32; 5],
    pub strength_bonus: i32,
    pub range_bonus: i32,
    pub attackrate: u8,
    pub required_attack: u8,
    pub required_ranged: u8,
    /// One entry per supported semantic melee mode. Each value is stab=0, slash=1, crush=2.
    pub damage_types: [Option<usize>; 4],
    pub poisoned: bool,
    pub source: String,
    pub wear_source: String,
}
pub fn unarmed_weapon() -> Weapon {
    Weapon {
        id: None,
        config: "unarmed".into(),
        kind: WeaponKind::Melee,
        attack_bonus: [0; 5],
        defence_bonus: [0; 5],
        strength_bonus: 0,
        range_bonus: 0,
        attackrate: 4,
        required_attack: 1,
        required_ranged: 1,
        damage_types: [Some(2), Some(2), None, Some(2)],
        poisoned: false,
        source: "content/scripts/skill_combat/scripts/combat.rs2:14-39,63-71; content/scripts/skill_combat/configs/combat.dbrow:140-148; content/scripts/player/scripts/equip.rs2:244-285; content/scripts/skill_combat/scripts/player/player_melee.rs2:52-57".into(),
        wear_source: String::new(),
    }
}

/// Reasons the fight stays outside the modelled scope for this NPC and weapon.
pub fn unsupported(
    row: &NpcNameRow,
    tables: &CombatTables,
    count: u8,
    weapon: &Weapon,
    style: Style,
) -> Vec<String> {
    let mut reasons = Vec::new();
    let risk = KindRisk::from_npc(row, tables);
    if count != 1 {
        reasons.push("several NPCs in one fight need calibration".into());
    }
    if row.bespoke {
        reasons.push("NPC risk facts flag bespoke combat".into());
    }
    if npc_max_hit(row).is_none() {
        reasons.push("unknown NPC maximum hit".into());
    }
    if row.dragonfire.is_some() {
        reasons.push("dragonfire needs calibration".into());
    }
    if row.forced_max_hit.is_some() || row.counter_protect {
        reasons.push("special attack needs calibration".into());
    }
    if row.attack_kind.is_some() {
        reasons.push(
            "ranged projectile flight/posthumous hits or magic spell effects are not modelled"
                .into(),
        );
    }
    if style == Style::Ranged || weapon.kind == WeaponKind::Ranged {
        reasons.push("player ranged projectile flight and queued damage are not modelled".into());
    }
    if style == Style::Magic {
        reasons.push("player spell-dependent damage, effects, and timing are not modelled".into());
    }
    if row.poison_severity != Some(0) || weapon.poisoned {
        reasons.push("poison changes survival and timing; its probability is not modelled".into());
    }
    if let Some(unknown) = risk.unknown_for() {
        reasons.push(format!("product risk class: {unknown:?}"));
    }
    reasons
}

pub fn display_name(selected: &SelectedGameData, id: i32) -> Option<&str> {
    selected
        .items()
        .iter()
        .find(|item| item.id == id)
        .and_then(|item| item.name.as_deref())
}

pub fn resolve_item<'a>(
    selected: &SelectedGameData,
    facts: &'a [ItemFact],
    selector: &Selector,
) -> Result<&'a ItemFact, FightError> {
    let matches: Vec<_> = facts
        .iter()
        .filter(|item| selector.matches(item.id, &item.config, display_name(selected, item.id)))
        .collect();
    match matches.as_slice() {
        [item] => Ok(*item),
        [] => Err(FightError::Input(
            "worn item missing from source supplement".into(),
        )),
        _ => Err(FightError::Input(
            "worn item selector is ambiguous; use an id".into(),
        )),
    }
}
pub fn resolve_selected_ammunition<'a>(
    selected: &'a SelectedGameData,
    selector: &Selector,
) -> Result<&'a api::game_data::GameItem, FightError> {
    let mut matches = selected.items().iter().filter(|item| {
        selector.matches(
            item.id,
            item.alias.as_deref().unwrap_or(""),
            item.name.as_deref(),
        )
    });
    let Some(item) = matches.next() else {
        return Err(FightError::Input("ammunition item not found".into()));
    };
    if matches.next().is_some() {
        return Err(FightError::Input(
            "ammunition selector is ambiguous; use an id".into(),
        ));
    }
    Ok(item)
}
