//! Native boost-potion descriptors, planning and sip selection.
//!
//! The frozen `bot/api/combat/boostPotions` helper holds script-owned policy:
//! which dose forms exist, which flask the bank run draws, and whether a boost
//! is due another dose. That policy lives here. The v1 exports that walk the
//! caller's own objects (`plannedPotions(carry)`, `potionToSip(state)`) are one
//! native call each (`load::boost_potions_v8`), which reads the caller's rows
//! and calls its `levels`/`held` callbacks in the frozen order around the
//! table and [`boost_faded_by`] below. The v2 typed helpers use
//! [`planned_potions`] / [`potion_to_sip`] over marshalled values.

use std::convert::Infallible;

/// Dose counts, high to low, of every dose form the table lists.
const DOSE_COUNTS: [u32; 4] = [4, 3, 2, 1];

/// Index into [`DOSE_COUNTS`] of the dose form drawn when the loadout names none.
const DEFAULT_DOSE: usize = 1;

/// Flasks to carry per trip when the loadout names no dose for a potion.
pub const DEFAULT_WANT: i64 = 1;

/// One super-potion row: the skill the dose lifts, the paint label kept short
/// enough for a three-column row, and the dose-name stem.
pub struct BoostPotion {
    pub skill: &'static str,
    pub short: &'static str,
    stem: &'static str,
}

impl BoostPotion {
    /// Every dose form, high to low, so a part-used flask still counts as one in
    /// the pack.
    pub fn doses(&self) -> Vec<String> {
        (0..DOSE_COUNTS.len())
            .filter_map(|dose| self.dose_name(dose))
            .collect()
    }

    /// The dose form drawn when the loadout names none.
    pub fn flask(&self) -> String {
        self.dose_name(DEFAULT_DOSE).unwrap_or_default()
    }

    /// The canonical name of dose `dose` (0 is the four-dose flask).
    pub fn dose_name(&self, dose: usize) -> Option<String> {
        DOSE_COUNTS
            .get(dose)
            .map(|count| format!("{}({count})", self.stem))
    }

    /// Whether dose `dose` is the one `key` names, case-insensitively.
    ///
    /// `key` is the carried item the shim read at the frozen comparison's own
    /// right operand for this dose, already trimmed and lowercased.
    pub fn dose_matches(&self, dose: usize, key: &str) -> bool {
        self.dose_name(dose)
            .is_some_and(|name| name.to_lowercase() == key)
    }
}

pub const SUPER_ATTACK: BoostPotion = BoostPotion {
    skill: "attack",
    short: "Att",
    stem: "Super attack",
};

pub const SUPER_STRENGTH: BoostPotion = BoostPotion {
    skill: "strength",
    short: "Str",
    stem: "Super strength",
};

pub const SUPER_DEFENCE: BoostPotion = BoostPotion {
    skill: "defence",
    short: "Def",
    stem: "Super defence",
};

pub const RANGING_POTION: BoostPotion = BoostPotion {
    skill: "ranged",
    short: "Rng",
    stem: "Ranging potion",
};

pub const SUPER_SET: [&BoostPotion; 3] = [&SUPER_ATTACK, &SUPER_STRENGTH, &SUPER_DEFENCE];

/// Checked in this order; attack wins a tick both could use.
pub const BOOST_POTIONS: [&BoostPotion; 2] = [&SUPER_ATTACK, &SUPER_STRENGTH];

/// What the last dose leaves behind.
pub const EMPTY_VIAL: &str = "Vial";

/// Share of the base level the boost may decay to before another dose is worth
/// its tick.
pub const BOOST_FLOOR: f64 = 0.1;

/// One operand read of the frozen `boostFaded` expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FadedOperand {
    Base,
    Effective,
    Floor,
}

/// Whether the boost has decayed back into the floor band, reading each
/// operand where the frozen expression does:
///
/// ```text
/// const boost = effective - base;
/// return base > 0 && boost >= 0 && boost <= floor * base;
/// ```
///
/// `read` converts one operand (`ToNumber`) per use, in that order —
/// effective, base, base, then floor and base only once the earlier terms
/// hold — so a caller-supplied operand is converted exactly as often as the
/// frozen code converts it. A boost sitting exactly on the threshold is due,
/// and a level drained *below* its base is not a decayed boost, because a
/// super potion restores none of it.
pub fn boost_faded_by<C: ?Sized, E>(
    cx: &mut C,
    mut read: impl FnMut(&mut C, FadedOperand) -> Result<f64, E>,
) -> Result<bool, E> {
    let boost = read(cx, FadedOperand::Effective)? - read(cx, FadedOperand::Base)?;
    Ok(read(cx, FadedOperand::Base)? > 0.0
        && boost >= 0.0
        && boost <= read(cx, FadedOperand::Floor)? * read(cx, FadedOperand::Base)?)
}

/// [`boost_faded_by`] over plain numbers.
pub fn boost_faded(base: f64, effective: f64, floor: f64) -> bool {
    let result = boost_faded_by(&mut (), |_, operand| {
        Ok::<_, Infallible>(match operand {
            FadedOperand::Base => base,
            FadedOperand::Effective => effective,
            FadedOperand::Floor => floor,
        })
    });
    match result {
        Ok(faded) => faded,
        Err(never) => match never {},
    }
}

/// One planned flask recommendation. `short` is table-owned for
/// [`planned_potions`] and optional on a caller-supplied sip plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PotionPlan {
    pub skill: String,
    pub short: Option<String>,
    pub flask: String,
    pub doses: Vec<String>,
    pub want: u32,
}

/// One carry row used by [`planned_potions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedCarry {
    pub item: String,
    pub qty: u32,
}

/// One skill observation used by [`potion_to_sip`]. Missing rows stay absent.
#[derive(Debug, Clone, PartialEq)]
pub struct PotionLevel {
    pub skill: String,
    pub base: f64,
    pub effective: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PotionToSipError {
    InvalidArgs,
    MissingObservation,
}

/// Recommend the melee pair. First matching carry dose wins; otherwise flask `(3)`, `want: 1`.
///
/// This is a withdraw-form recommendation. It does not observe inventory or drink.
pub fn planned_potions(carry: &[PlannedCarry]) -> Vec<PotionPlan> {
    BOOST_POTIONS
        .iter()
        .map(|potion| plan_for(potion, carry))
        .collect()
}

fn plan_for(potion: &BoostPotion, carry: &[PlannedCarry]) -> PotionPlan {
    let (flask, want) =
        carried_dose(potion, carry).unwrap_or_else(|| (potion.flask(), DEFAULT_WANT as u32));
    PotionPlan {
        skill: potion.skill.to_string(),
        short: Some(potion.short.to_string()),
        flask,
        doses: potion.doses(),
        want,
    }
}

/// The first carried dose of `potion`, in carry order, with its quantity.
fn carried_dose(potion: &BoostPotion, carry: &[PlannedCarry]) -> Option<(String, u32)> {
    for row in carry {
        let key = row.item.trim().to_lowercase();
        for dose in 0..DOSE_COUNTS.len() {
            if !potion.dose_matches(dose, &key) {
                continue;
            }
            if let Some(flask) = potion.dose_name(dose) {
                return Some((flask, row.qty));
            }
        }
    }
    None
}

/// First held plan whose levels are faded. `held == 0` skips that plan.
///
/// A held plan with no matching level row is [`PotionToSipError::MissingObservation`].
/// An explicit `base == 0` row is a known observation and uses current `boost_faded`.
pub fn potion_to_sip(
    plans: &[PotionPlan],
    held: &[f64],
    levels: &[PotionLevel],
) -> Result<Option<PotionPlan>, PotionToSipError> {
    check_sip_args(plans, held, levels)?;
    if plans.is_empty() {
        return Ok(None);
    }
    first_faded_plan(plans, held, levels)
}

/// Rejects a held list that does not line up with the plans, a non-finite or
/// negative count, and a level row that is non-finite or repeats a skill.
fn check_sip_args(
    plans: &[PotionPlan],
    held: &[f64],
    levels: &[PotionLevel],
) -> Result<(), PotionToSipError> {
    if held.len() != plans.len() || held.iter().any(|&count| !count.is_finite() || count < 0.0) {
        return Err(PotionToSipError::InvalidArgs);
    }
    let mut seen: Vec<&str> = Vec::new();
    for level in levels {
        if !level.base.is_finite() || !level.effective.is_finite() {
            return Err(PotionToSipError::InvalidArgs);
        }
        if seen
            .iter()
            .any(|skill| skill.eq_ignore_ascii_case(&level.skill))
        {
            return Err(PotionToSipError::InvalidArgs);
        }
        seen.push(level.skill.as_str());
    }
    Ok(())
}

/// The first held plan, in plan order, whose observed level is faded. A plan
/// held at zero is skipped.
fn first_faded_plan(
    plans: &[PotionPlan],
    held: &[f64],
    levels: &[PotionLevel],
) -> Result<Option<PotionPlan>, PotionToSipError> {
    for (plan, &count) in plans.iter().zip(held.iter()) {
        if count == 0.0 {
            continue;
        }
        let Some(level) = levels
            .iter()
            .find(|level| level.skill.eq_ignore_ascii_case(&plan.skill))
        else {
            return Err(PotionToSipError::MissingObservation);
        };
        if boost_faded(level.base, level.effective, BOOST_FLOOR) {
            return Ok(Some(plan.clone()));
        }
    }
    Ok(None)
}
