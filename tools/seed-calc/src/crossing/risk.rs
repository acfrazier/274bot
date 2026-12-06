//! Risk assessment, product admission, and player-fact binding for crossing search.
use std::sync::Arc;

use api::condition::PoisonState;
use api::game_data::SelectedGameData;
use api::snapshot::WorldTile;
use host_play::admission::{self, Admission, RiskInput, RiskPolicy};
use nav_planner::producer;
use nav_planner::router;
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;
use nav_planner::zones::ZoneExempt;
use script::combat::risk::{self, Estimate, RiskTables, RouteAssessment, UnknownWhy, Verdict};
use script::combat::tables::CombatStat;
use script::combat::CombatTables;

use super::{CrossCandidate, CrossError, CrossVerdict, RouteState, LOBSTER_ID};

pub struct EvaluatedCandidate {
    pub level: u8,
    pub hp: u8,
    pub combat_level: u8,
    pub food_count: Option<u8>,
    pub assessment: Option<Arc<RouteAssessment>>,
    pub admitted: bool,
    pub route_refusal: Option<String>,
    pub reason: String,
}

pub fn unknown_assessment(
    why: UnknownWhy,
    reason: &'static str,
    admission: &Admission,
) -> Arc<RouteAssessment> {
    Arc::new(RouteAssessment {
        verdict: Verdict::Unknown(why),
        bound: 1.0,
        poison: Default::default(),
        plan: Default::default(),
        crossings: Box::new([]),
        more: 0,
        supplies: Box::new([]),
        hp_after: admission.input.hp,
        volley: u8::MAX,
        input: admission.input,
        generation: admission.generation,
        reason: Arc::from(reason),
    })
}

pub fn assess_with_tables(
    route: &router::Route,
    world: &NavWorld,
    admission: &Admission,
    combat: &CombatTables,
    risks: &RiskTables,
) -> Arc<RouteAssessment> {
    let Ok(route_view) = producer::route_view(world, route) else {
        return unknown_assessment(
            UnknownWhy::NavIdentity,
            "Route assessment unknown: navigation lease identity unavailable",
            admission,
        );
    };
    let (Ok(Some(zones)), Ok(wilderness), Ok(multiway)) = (
        producer::zones_view(world),
        producer::wilderness_view(world),
        producer::multiway_view(world),
    ) else {
        return unknown_assessment(
            UnknownWhy::NavIdentity,
            "Route assessment unknown: navigation lease identity unavailable",
            admission,
        );
    };
    risk::assess(
        route_view,
        &Estimate {
            zones: Some(zones),
            wilderness,
            multiway,
            permitted: admission.grants != ZoneExempt::NONE,
            risks,
            combat,
            allow: admission.allow,
            generation: admission.generation,
        },
        admission.input,
    )
}

pub fn validate_pack_matches_revision(
    world: &NavWorld,
    combat: &CombatTables,
) -> Result<(), CrossError> {
    let Some(table) = world.graph.zones.as_ref() else {
        return Ok(());
    };
    let revision = combat.selected().revision();
    for kind in table.kinds() {
        if kind.npc_id < 0 {
            continue;
        }
        let Some(row) = combat.npc(kind.npc_id) else {
            return Err(CrossError::InvalidState(format!(
                "navpack NPC zone kind {:?} (id {}) is absent from revision-{revision} selected data",
                kind.id, kind.npc_id
            )));
        };
        if row.config != kind.id.as_ref() || row.vislevel != i32::from(kind.vislevel) {
            return Err(CrossError::InvalidState(format!(
                "navpack NPC zone kind {:?} (id {}, vislevel {}) disagrees with revision-{revision} selected data ({:?}, vislevel {})",
                kind.id, kind.npc_id, kind.vislevel, row.config, row.vislevel
            )));
        }
    }
    Ok(())
}

pub fn declared_zone_exemptions(
    world: &NavWorld,
    names: &[String],
) -> Result<ZoneExempt, CrossError> {
    let view = producer::zones_view(world)
        .map_err(|error| CrossError::ZoneIdentity(format!("{error:?}")))?;
    let Some(view) = view else {
        return if names.is_empty() {
            Ok(ZoneExempt::NONE)
        } else {
            Err(CrossError::MissingZoneTable)
        };
    };
    let mut keys = Vec::with_capacity(names.len());
    for name in names {
        let key = view
            .resolve(name)
            .ok_or_else(|| CrossError::UnknownZone(name.clone()))?;
        keys.push(key.key());
    }
    ZoneExempt::named(&keys).map_err(CrossError::TooManyZones)
}

pub fn product_route_zones(
    world: &NavWorld,
    assessment: &RouteAssessment,
) -> Result<Vec<String>, CrossError> {
    let view = producer::zones_view(world)
        .map_err(|error| CrossError::ZoneIdentity(format!("{error:?}")))?;
    let Some(view) = view else {
        return Ok(Vec::new());
    };
    let mut names = Vec::with_capacity(assessment.plan.intervals.len());
    for interval in assessment.plan.intervals.iter() {
        let key = interval
            .key(view)
            .map_err(|error| CrossError::ZoneIdentity(format!("{error:?}")))?;
        let bound = producer::bind_key(view, key)
            .map_err(|error| CrossError::ZoneIdentity(format!("{error:?}")))?;
        names.push(
            view.name(bound)
                .map_err(|error| CrossError::ZoneIdentity(format!("{error:?}")))?,
        );
    }
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

pub fn product_admission(input: RiskInput, grants: ZoneExempt) -> Admission {
    let mut admission = Admission::manual(
        host_play::WalkGlobals::default().manual_decision(grants.is_all()),
        input,
        1,
    );
    admission.decision.policy = RiskPolicy::Avoid;
    admission.decision.enforce = true;
    admission.grants = grants;
    admission
}

pub fn player_state(
    profile: &RouteState,
    selected: &SelectedGameData,
) -> Result<WorldState, CrossError> {
    let mut state = WorldState::empty();
    state.inventory_ready = true;
    state.equipment_ready = true;
    state.map_members = true;
    state
        .inv
        .extend(profile.inventory.iter().map(|(&id, &count)| (id, count)));
    for &id in &profile.worn {
        let item = selected
            .items()
            .iter()
            .find(|item| item.id == id)
            .ok_or_else(|| CrossError::InvalidState(format!("unknown worn item {id}")))?;
        if item.wear_position < 0 && item.wear_position_2 < 0 && item.wear_position_3 < 0 {
            return Err(CrossError::InvalidState(format!(
                "item {id} cannot be worn"
            )));
        }
        state.worn.insert(id);
    }
    state
        .varps
        .extend(profile.varps.iter().map(|(&id, &value)| (id, value)));
    state
        .quests
        .extend(profile.completed_quests.iter().cloned());
    for (&skill, &level) in &profile.skills {
        if !(7..=20).contains(&skill) || !(1..=99).contains(&level) {
            return Err(CrossError::InvalidState(
                "skills must be noncombat indices 7..20, levels 1..99".into(),
            ));
        }
        state.stats.insert(skill, i32::from(level));
    }
    for (stat, value) in [
        (CombatStat::Attack, 1),
        (CombatStat::Defence, 1),
        (CombatStat::Strength, 1),
        (CombatStat::Hitpoints, 10),
        (CombatStat::Ranged, 1),
        (CombatStat::Prayer, 1),
        (CombatStat::Magic, 1),
    ] {
        state.stats.insert(stat.index() as i32, value);
    }
    Ok(state)
}

pub fn inventory_free_slots(
    profile: &RouteState,
    selected: &SelectedGameData,
) -> Result<u8, CrossError> {
    let mut slots = 0;
    for (&id, &count) in &profile.inventory {
        if count <= 0 {
            return Err(CrossError::InvalidState(
                "inventory counts must be positive".into(),
            ));
        }
        let item = selected
            .items()
            .iter()
            .find(|item| item.id == id)
            .ok_or_else(|| CrossError::InvalidState(format!("unknown inventory item {id}")))?;
        let used = if item.stackable { 1 } else { count };
        if used > 28 - slots {
            return Err(CrossError::InvalidState(
                "inventory exceeds 28 slots".into(),
            ));
        }
        slots += used;
    }
    Ok(28 - slots as u8)
}

/// Match Player.getCombatLevel with fresh A/S/R/M/P=1 and D/HP at the query levels.
pub fn player_combat_level(defence: u8, hp: u8) -> u8 {
    let sum = u16::from(defence) + u16::from(hp);
    ((5 * sum + 13) / 20) as u8
}

/// Match Player.getCombatLevel with all six combat stats at 40 and Prayer at 1.
pub fn player_combat_level_base40() -> u8 {
    let level = 40u16;
    let style = (level + level).max(level + level / 2);
    // Prayer is level 1 here, so integer division contributes zero.
    let sum = level + level;
    ((10 * sum + 13 * style) / 40) as u8
}

pub fn risk_input(
    from: WorldTile,
    hp: u8,
    defence: u8,
    combat_level: u8,
    free_slots: u8,
) -> RiskInput {
    let mut input = RiskInput::default();
    input.pos = from;
    input.poison = PoisonState::Clear;
    input.hp = hp;
    input.hp_max = hp;
    input.defence = defence;
    input.prayer = 0;
    input.prayer_base = 1;
    input.combat = Some(combat_level);
    input.free_slots = free_slots;
    input.set_map_members(true);
    input.set_run(true);
    input.set_other_prayers_on(false);
    input.set_off_debt(false);
    input.set_worn_shield(false);
    input.set_missing_facts(false);
    input.set_unattributed(false);
    input.set_input_locked(false);
    input.set_overflow(false);
    input
}

pub fn bind_worn_facts(input: &mut RiskInput, state: &WorldState, selected: &SelectedGameData) {
    // kiteshields.obj:179-207 defines rune 1201 as ordinary armour.
    // king_black_dragon.rs2:338-340 checks only antidragonbreathshield.
    match selected.item_by_alias("antidragonbreathshield") {
        Some(shield) => input.set_worn_shield(state.worn.contains(&shield.id)),
        None => input.set_missing_facts(true),
    }
    for &id in &state.worn {
        let Some(bonus) = selected.item_combat_bonus(id) else {
            input.set_missing_facts(true);
            continue;
        };
        for (index, value) in [
            bonus.stabdefence,
            bonus.slashdefence,
            bonus.crushdefence,
            bonus.rangedefence,
        ]
        .into_iter()
        .enumerate()
        {
            match input.worn_defence[index].checked_add(value) {
                Some(total) => input.worn_defence[index] = total,
                None => {
                    input.set_missing_facts(true);
                    input.set_overflow(true);
                }
            }
        }
    }
}

pub fn risk_input_with_food(mut input: RiskInput, free_slots: u8, food_count: u8) -> RiskInput {
    input.free_slots = free_slots;
    if food_count != 0 {
        input.food_ids = [LOBSTER_ID, 0, 0, 0, 0, 0];
        input.food_counts = [food_count, 0, 0, 0, 0, 0];
        input.food_len = 1;
    }
    input
}

pub fn candidate(value: &EvaluatedCandidate) -> CrossCandidate {
    let (verdict, refusal, reason) = match value.assessment.as_ref() {
        Some(assessment) => {
            let verdict = match assessment.verdict {
                Verdict::Survivable => CrossVerdict::Survivable,
                Verdict::Unsurvivable => CrossVerdict::Unsurvivable,
                Verdict::Unknown(reason) => CrossVerdict::Unknown(format!("{reason:?}")),
            };
            let refusal = (!value.admitted)
                .then(|| format!("{:?}", admission::verdict_refusal(assessment.verdict)));
            (verdict, refusal, assessment.reason.to_string())
        }
        None => {
            let reason = value
                .route_refusal
                .clone()
                .unwrap_or_else(|| "NoRoute".to_owned());
            (
                CrossVerdict::NoRoute(reason.clone()),
                Some(reason),
                value.reason.clone(),
            )
        }
    };
    CrossCandidate {
        level: value.level,
        hp: value.hp,
        defence: value.level,
        combat_level: value.combat_level,
        food_count: value.food_count,
        admitted: value.admitted,
        verdict,
        refusal,
        reason,
    }
}

pub fn tile(coords: [i32; 3]) -> WorldTile {
    WorldTile {
        x: coords[0],
        z: coords[1],
        level: coords[2],
    }
}
