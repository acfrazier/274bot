//! Read-only operator/Path loadout overlay and conservative owned-tier fills.
//! The operator rows come from the slot's local-state lease
//! ([`crate::local_state::OperatorLoadouts`]); nothing here opens a store.
use api::loadout::Loadout;
use std::sync::Arc;

#[derive(Clone)]
pub struct LoadoutOverlay {
    store: Arc<[Loadout]>,
    compiled: Arc<[Loadout]>,
}

#[derive(Clone, Copy)]
pub enum LoadoutRef<'a> {
    Store(&'a Loadout),
    Compiled(&'a Loadout),
}

impl<'a> LoadoutRef<'a> {
    pub fn row(self) -> &'a Loadout {
        match self {
            Self::Store(row) | Self::Compiled(row) => row,
        }
    }

    pub fn operator_override(self) -> bool {
        matches!(self, Self::Store(_))
    }
}

impl LoadoutOverlay {
    pub fn new(store: Arc<[Loadout]>, compiled: Arc<[Loadout]>) -> Self {
        Self { store, compiled }
    }

    /// Resolve an exact case-sensitive name across operator and compiled rows,
    /// preferring the operator row. A missing name remains unresolved.
    pub fn resolve(&self, name: &str) -> Option<LoadoutRef<'_>> {
        let compiled = self
            .compiled
            .iter()
            .filter(|candidate| !shadowed(&self.store, candidate));
        let selected =
            crate::loadouts_store::select_loadout(self.store.iter().chain(compiled), name)?;
        self.store
            .iter()
            .find(|row| std::ptr::eq(*row, selected))
            .map(LoadoutRef::Store)
            .or(Some(LoadoutRef::Compiled(selected)))
    }

    pub fn list(&self) -> Vec<LoadoutRef<'_>> {
        let mut rows: Vec<_> = self.store.iter().map(LoadoutRef::Store).collect();
        rows.extend(
            self.compiled
                .iter()
                .filter(|compiled| !shadowed(&self.store, compiled))
                .map(LoadoutRef::Compiled),
        );
        rows
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TierFacts {
    pub attack: i32,
    pub defence: i32,
    pub ranged: i32,
    pub lost_city: bool,
    pub heroes: bool,
    pub dragon_slayer: bool,
}

/// Whether an operator row in `store` already carries the name of `candidate`,
/// which hides the compiled row behind it.
fn shadowed(store: &[Loadout], candidate: &Loadout) -> bool {
    store.iter().any(|row| row.name == candidate.name)
}

/// Whether `candidate` is one of the `available` names and quest-usable.
fn held_and_usable(available: &[String], candidate: &str, facts: TierFacts) -> bool {
    available
        .iter()
        .any(|name| name.eq_ignore_ascii_case(candidate))
        && quest_usable(candidate, facts)
}

/// Return strongest-first permissible candidates from an available item list.
/// The caller decides whether "available" means held, equipped, or banked.
pub fn tier_candidates(
    slot: &str,
    wanted: &str,
    available: &[String],
    facts: TierFacts,
    melee_family: &[api::game_data::EquipmentNameEntry],
) -> Vec<String> {
    if slot.eq_ignore_ascii_case("righthand")
        && crate::melee_weapons::is_melee_weapon(melee_family, wanted)
    {
        return melee_tier_candidates(wanted, available, facts, melee_family);
    }

    let Some(wanted_rank) = crate::melee_weapons::metal_tier_rank(wanted) else {
        return available
            .iter()
            .find(|name| name.eq_ignore_ascii_case(wanted))
            .cloned()
            .into_iter()
            .collect();
    };
    let skill = if slot.eq_ignore_ascii_case("righthand") {
        facts.attack
    } else {
        facts.defence
    };
    metal_tier_candidates(wanted, wanted_rank, skill, available, facts)
}

/// Whether `candidate` is the special upgrade of `wanted` (a dragon longsword
/// may be a rune sword, rune platebody a rune chainbody).
fn special_upgrade(wanted: &str, candidate: &str) -> bool {
    (wanted.eq_ignore_ascii_case("dragon longsword")
        && candidate.eq_ignore_ascii_case("rune sword"))
        || (wanted.eq_ignore_ascii_case("rune platebody")
            && candidate.eq_ignore_ascii_case("rune chainbody"))
}

fn melee_tier_candidates(
    wanted: &str,
    available: &[String],
    facts: TierFacts,
    melee_family: &[api::game_data::EquipmentNameEntry],
) -> Vec<String> {
    let mut result = Vec::new();
    while let Some(candidate) = crate::melee_weapons::best_melee_weapon_by_where(
        melee_family,
        f64::from(facts.attack),
        false,
        &result,
        |candidate| {
            crate::melee_weapons::same_or_lower_melee_weapon(candidate, wanted)
                || special_upgrade(wanted, candidate)
        },
        |candidate| held_and_usable(available, candidate, facts),
    ) {
        result.push(candidate.to_string());
    }
    result
}

fn metal_tier_candidates(
    wanted: &str,
    wanted_rank: usize,
    skill: i32,
    available: &[String],
    facts: TierFacts,
) -> Vec<String> {
    let mut candidates = available
        .iter()
        .filter_map(|candidate| metal_candidate(candidate, wanted, wanted_rank, skill, facts))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|candidate| std::cmp::Reverse((candidate.0, candidate.1)));
    candidates.dedup_by(|a, b| a.2.eq_ignore_ascii_case(&b.2));
    candidates.into_iter().map(|(_, _, name)| name).collect()
}

/// One available piece as a metal-tier candidate: its rank, whether it is the
/// wanted name, and its name. `None` when it is not permissible.
fn metal_candidate(
    candidate: &str,
    wanted: &str,
    wanted_rank: usize,
    skill: i32,
    facts: TierFacts,
) -> Option<(usize, bool, String)> {
    let exact = candidate.eq_ignore_ascii_case(wanted);
    let ranked = crate::melee_weapons::same_or_lower_metal_item(candidate, wanted)
        .then(|| crate::melee_weapons::metal_tier_rank(candidate))
        .flatten();
    let special = special_upgrade(wanted, candidate).then_some(6);
    let rank = ranked.or(special)?;
    if !(exact || rank <= wanted_rank) {
        return None;
    }
    let usable = crate::melee_weapons::metal_level(candidate).unwrap_or(1) <= skill
        && quest_usable(candidate, facts);
    if usable {
        Some((rank, exact, candidate.to_string()))
    } else {
        None
    }
}

/// Fill missing or unusable named worn pieces, never carry rows. A substitute
/// must be an actually owned, same-type lower metal tier and pass its
/// stat/quest gate.
pub fn fill_owned_lower_tiers(
    row: &Loadout,
    owned: &[String],
    facts: TierFacts,
    melee_family: &[api::game_data::EquipmentNameEntry],
) -> Loadout {
    let mut filled = row.clone();
    for (slot, wanted) in &row.worn {
        if let Some(best) = tier_candidates(slot, wanted, owned, facts, melee_family)
            .into_iter()
            .next()
        {
            filled.worn.insert(slot.clone(), best);
        }
    }
    filled
}

fn quest_usable(name: &str, facts: TierFacts) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "rune platebody" && !facts.dragon_slayer {
        return false;
    }
    if matches!(lower.as_str(), "dragon longsword" | "dragon dagger") && !facts.lost_city {
        return false;
    }
    if matches!(lower.as_str(), "dragon battleaxe" | "dragon mace") && !facts.heroes {
        return false;
    }
    true
}
