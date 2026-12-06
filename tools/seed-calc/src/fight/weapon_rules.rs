//! Weapon and worn-item validation against selected game facts.
use api::game_data::SelectedGameData;

use super::facts::{FightError, ItemFact, Weapon, WeaponKind};
use super::query::{Stats, Style};

pub fn validate_weapon(
    selected: &SelectedGameData,
    weapon: &Weapon,
    style: Style,
) -> Result<(), FightError> {
    let Some(id) = weapon.id else {
        if !style.melee()
            || style == Style::Controlled
            || weapon.damage_types[usize::from(style.code())].is_none()
        {
            return Err(FightError::Input(
                "unarmed attacks support accurate, aggressive, and defensive styles only".into(),
            ));
        }
        return Ok(());
    };
    validate_item_identity(selected, weapon, id)?;
    match weapon.kind {
        WeaponKind::Melee => validate_melee(selected, weapon, style, id)?,
        WeaponKind::Ranged => validate_ranged(selected, weapon, style, id)?,
    }
    Ok(())
}

fn validate_item_identity(
    selected: &SelectedGameData,
    weapon: &Weapon,
    id: i32,
) -> Result<(), FightError> {
    if !selected
        .items()
        .iter()
        .any(|item| item.id == id && item.alias.as_deref() == Some(&weapon.config))
    {
        return Err(FightError::Input(
            "weapon supplement disagrees with selected item identity".into(),
        ));
    }
    if let Some(bonus) = selected.item_combat_bonus(id) {
        if bonus.strengthbonus != weapon.strength_bonus || bonus.rangebonus != weapon.range_bonus {
            return Err(FightError::Input(
                "weapon strength or ranged bonus disagrees with selected facts".into(),
            ));
        }
    }
    Ok(())
}

fn validate_melee(
    selected: &SelectedGameData,
    weapon: &Weapon,
    style: Style,
    id: i32,
) -> Result<(), FightError> {
    if !style.melee() {
        return Err(FightError::Input(
            "melee weapon does not match requested combat style".into(),
        ));
    }
    let tier = selected
        .melee_weapon_tier(id)
        .ok_or_else(|| FightError::Input("selected weapon requirement missing".into()))?;
    if tier.quest_gated
        || tier.strength > 0
        || weapon.required_attack != tier.tier.max(1)
        || weapon
            .damage_types
            .iter()
            .flatten()
            .any(|damage_type| *damage_type > 2)
    {
        return Err(FightError::Input(
            "weapon requirement or damage type disagrees with generic melee model".into(),
        ));
    }
    validate_melee_style(selected, weapon, style, id)?;
    Ok(())
}

fn validate_melee_style(
    selected: &SelectedGameData,
    weapon: &Weapon,
    style: Style,
    id: i32,
) -> Result<(), FightError> {
    let style_fact = selected
        .weapon_styles()
        .iter()
        .find(|fact| fact.obj_id == id && fact.category == 0)
        .ok_or_else(|| FightError::Input("selected melee weapon style missing".into()))?;
    let bonuses = style.bonuses();
    let style_tuple = (bonuses[0] as u8, bonuses[1] as u8, bonuses[2] as u8);
    let mode_supported = if style_fact.tab.is_some() {
        selected
            .melee_modes()
            .iter()
            .any(|fact| Some(fact.tab) == style_fact.tab && fact.mode == style.code())
    } else {
        selected
            .weapon_styles()
            .iter()
            .any(|fact| fact.obj_id == id && fact.category == 0 && fact.style_bonus == style_tuple)
    };
    if style_fact.attackrate != weapon.attackrate
        || style_fact.style != 1
        || weapon.damage_types[usize::from(style.code())].is_none()
        || !mode_supported
    {
        return Err(FightError::Input(
            "weapon does not offer requested melee style or interval disagrees".into(),
        ));
    }
    Ok(())
}

fn validate_ranged(
    selected: &SelectedGameData,
    weapon: &Weapon,
    style: Style,
    id: i32,
) -> Result<(), FightError> {
    if style != Style::Ranged {
        return Err(FightError::Input(
            "ranged weapon requires the ranged combat style".into(),
        ));
    }
    let fact = selected
        .ranged_weapons()
        .iter()
        .find(|fact| fact.obj_id == id)
        .ok_or_else(|| FightError::Input("selected ranged weapon fact missing".into()))?;
    let style = selected
        .weapon_styles()
        .iter()
        .find(|fact| fact.obj_id == id && fact.category == 1)
        .ok_or_else(|| FightError::Input("selected ranged weapon style missing".into()))?;
    if fact.levelrequire != weapon.required_ranged || style.attackrate != weapon.attackrate {
        return Err(FightError::Input(
            "ranged weapon requirement or interval disagrees with selected facts".into(),
        ));
    }
    Ok(())
}

pub fn validate_wear(stats: Stats, weapon: &Weapon, worn: &[&ItemFact]) -> Result<(), FightError> {
    if !stats.valid() {
        return Err(FightError::Input(
            "combat stats must be between 1 and 99".into(),
        ));
    }
    if stats.attack < weapon.required_attack || stats.ranged < weapon.required_ranged {
        return Err(FightError::Input(format!(
            "stats cannot wield {} (Attack {}, Ranged {})",
            weapon.config, weapon.required_attack, weapon.required_ranged
        )));
    }
    for item in worn {
        validate_wear_item(stats, item)?;
    }
    Ok(())
}

fn validate_wear_item(stats: Stats, item: &&ItemFact) -> Result<(), FightError> {
    let requirement = &item.wear;
    if requirement.quest_gated {
        return Err(FightError::Input(format!(
            "{} has an unmet quest-gated wear requirement",
            item.config
        )));
    }
    if stats.attack < requirement.attack
        || stats.strength < requirement.strength
        || stats.defence < requirement.defence
        || stats.ranged < requirement.ranged
        || stats.magic < requirement.magic
    {
        return Err(FightError::Input(format!(
            "stats cannot wear {} (Attack {}, Strength {}, Defence {}, Ranged {}, Magic {})",
            item.config,
            requirement.attack,
            requirement.strength,
            requirement.defence,
            requirement.ranged,
            requirement.magic
        )));
    }
    Ok(())
}
