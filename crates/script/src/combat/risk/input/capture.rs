use super::equipment::{capture_style_def, capture_worn_defence};
use super::inventory::capture_inventory;
use super::live::capture_live;
use super::*;

impl RiskInput {
    /// Copy the facts needed for one assessment from a complete combat frame.
    /// The caller overlays any slot-owned input-lock state after capture.
    pub fn capture(
        frame: &Frame<'_>,
        tables: &CombatTables,
        threats: &ThreatSet,
        poison: PoisonState,
        off_debt: bool,
    ) -> Self {
        Self::capture_excluding(frame, tables, threats, poison, off_debt, &[])
    }

    /// Reserve declared Path quantities before food validation and selection.
    /// Reserved units still occupy pack slots but cannot supply healing.
    pub fn capture_excluding(
        frame: &Frame<'_>,
        tables: &CombatTables,
        threats: &ThreatSet,
        poison: PoisonState,
        off_debt: bool,
        protected_food: &[super::super::super::FoodReserve],
    ) -> Self {
        Self::capture_excluding_with_own(
            frame,
            tables,
            threats,
            RiskDebt { poison, off_debt },
            OwnActivity::default(),
            protected_food,
        )
    }

    /// Capture the same frame and reserved food with the caller's observed
    /// own-damage evidence.
    pub fn capture_excluding_with_own(
        frame: &Frame<'_>,
        tables: &CombatTables,
        threats: &ThreatSet,
        debt: RiskDebt,
        own: OwnActivity,
        protected_food: &[super::super::super::FoodReserve],
    ) -> Self {
        let RiskDebt { poison, off_debt } = debt;
        let mut input = Self {
            pos: frame.here,
            tick: frame.tick,
            poison,
            flags: 0,
            ..Self::default()
        };
        input.set_map_members(frame.world.members);
        input.set_off_debt(off_debt);
        input.set_input_locked(false);
        input.set_missing_facts(false);
        input.set_unattributed(threats.has_unattributed_event(frame.tick));
        input.set_overflow(threats.has_overflow(frame.tick));

        capture_vitals(frame, &mut input);
        capture_combat_state(frame, &mut input);
        capture_equipment(frame, tables, &mut input);
        input.set_own_damage_clear(own.clear(
            combat_xp_total(frame.stats),
            holds_poison_item(tables, frame.equipment),
        ));
        input.style_def = capture_style_def(frame, tables);
        input.active_protect = capture_active_protect(frame, tables);
        capture_prayer_doses(frame, tables, &mut input);
        capture_inventory(frame, tables, &mut input, protected_food);
        capture_live(frame, threats, &mut input);
        input
    }
}

/// Hit points, defence and prayer points from the unique stat rows.
fn capture_vitals(frame: &Frame<'_>, input: &mut RiskInput) {
    if let Some(hp) = unique_stat(frame.stats, CombatStat::Hitpoints.index() as i32) {
        input.hp = compact_u8(hp.effective, input);
        input.hp_max = compact_u8(hp.base, input);
        if input.hp == 0 || input.hp_max == 0 {
            input.set_missing_facts(true);
        }
    } else {
        input.set_missing_facts(true);
    }

    if let Some(defence) = unique_stat(frame.stats, CombatStat::Defence.index() as i32) {
        let effective = compact_u8(defence.effective, input);
        let base = compact_u8(defence.base, input);
        input.defence = effective.min(base);
    } else {
        input.set_missing_facts(true);
    }

    if let Some(prayer) = unique_stat(frame.stats, CombatStat::Prayer.index() as i32) {
        input.prayer = compact_u8(prayer.effective, input);
        input.prayer_base = compact_u8(prayer.base, input);
        if input.prayer_base == 0 {
            input.set_missing_facts(true);
        }
    } else {
        input.set_missing_facts(true);
    }
}

/// Combat level, run state, run ticks and other active prayers.
fn capture_combat_state(frame: &Frame<'_>, input: &mut RiskInput) {
    input.combat = match u8::try_from(frame.local.player.combat_level) {
        Ok(level) if level > 0 => Some(level),
        Ok(_) => {
            input.set_missing_facts(true);
            None
        }
        Err(_) if frame.local.player.combat_level > i32::from(u8::MAX) => {
            input.set_missing_facts(true);
            input.set_overflow(true);
            None
        }
        Err(_) => {
            input.set_missing_facts(true);
            None
        }
    };

    let run = match unique_varp(frame.varps, 173) {
        Some(0) => false,
        Some(1) => true,
        Some(_) | None => {
            input.set_missing_facts(true);
            false
        }
    };
    input.set_run(run);
    input.run_ticks = RiskInput::observed_run_ticks(frame);
    input.set_other_prayers_on(frame.prayers.iter().any(|active| *active));
}

/// Worn shield, worn recoil ring and worn defence bonuses.
fn capture_equipment(frame: &Frame<'_>, tables: &CombatTables, input: &mut RiskInput) {
    match tables.selected().item_by_alias("antidragonbreathshield") {
        Some(shield) => input.set_worn_shield(
            frame
                .equipment
                .iter()
                .any(|item| item.slot == 5 && item.def.id == shield.id),
        ),
        None => input.set_missing_facts(true),
    }
    // An unknown ring item counts as worn: the walk may then see deaths.
    input.set_worn_recoil_ring(match tables.selected().item_by_alias("ring_of_recoil") {
        Some(ring) => frame.equipment.iter().any(|item| item.def.id == ring.id),
        None => true,
    });
    capture_worn_defence(frame, tables, input);
}

fn capture_active_protect(frame: &Frame<'_>, tables: &CombatTables) -> Style {
    match super::super::super::select::active_protect(frame, tables) {
        Some(StyleObs::Melee) => Style::Melee,
        Some(StyleObs::Ranged) => Style::Ranged,
        Some(StyleObs::Magic | StyleObs::Dragonfire | StyleObs::Unknown) | None => Style::Unknown,
    }
}

fn capture_prayer_doses(frame: &Frame<'_>, tables: &CombatTables, input: &mut RiskInput) {
    if tables.potion(PotionKind::Prayer).is_some() {
        let doses = arbiter::doses(frame, tables, PotionKind::Prayer);
        if doses < 0 {
            input.set_missing_facts(true);
        } else if doses > i16::from(u8::MAX) {
            input.doses_prayer = u8::MAX;
            input.set_overflow(true);
        } else {
            input.doses_prayer = u8::try_from(doses).unwrap_or(u8::MAX);
        }
    } else {
        input.set_missing_facts(true);
    }
}
