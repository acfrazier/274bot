//! Level-floor and policy-C food crossing searches over the product nav world.
use api::snapshot::WorldTile;
use host_play::admission::{self, Admission, RiskInput};
use nav_planner::router::{self, FindOptions};
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;
use nav_planner::zones::ZoneExempt;
use script::combat::risk::RiskTables;
use script::combat::tables::CombatStat;
use script::combat::CombatTables;

use super::risk::{
    assess_with_tables, bind_worn_facts, candidate, declared_zone_exemptions, inventory_free_slots,
    player_combat_level, player_combat_level_base40, player_state, product_admission,
    product_route_zones, risk_input, risk_input_with_food, tile, validate_pack_matches_revision,
    EvaluatedCandidate,
};
use super::{
    CrossCandidate, CrossError, CrossQuery, CrossStatus, CrossThreshold, FIRST_LEVEL, LAST_LEVEL,
    LOBSTER_ID, MELEE_KIT, POLICY_C_BASE_LEVEL,
};

/// Prepared world facts shared by one crossing search.
struct LevelSearch {
    from: WorldTile,
    to: WorldTile,
    zones: ZoneExempt,
    options: FindOptions,
    state: WorldState,
    input: RiskInput,
}

/// Candidate seed facts for one route evaluation.
struct CandidateSeed {
    input: RiskInput,
    level: u8,
    hp: u8,
    combat_level: u8,
    food_count: Option<u8>,
}

/// The admitted floor level, HP, and defence reported by a threshold.
struct AdmittedFloor {
    level: u8,
    hp: u8,
    defence: u8,
}

/// Food-search facts carried by an admitted policy-C threshold.
struct FoodThresholdFacts {
    food_search_limit: Option<u8>,
    lowest_food_count: Option<u8>,
    available_food_slots: Option<u8>,
}

fn prepare_level_search(
    query: &CrossQuery,
    world: &NavWorld,
    combat: &CombatTables,
) -> Result<LevelSearch, CrossError> {
    validate_pack_matches_revision(world, combat)?;
    let zones = declared_zone_exemptions(world, &query.zones)?;
    let options = FindOptions {
        zones,
        ..FindOptions::default()
    };
    let selected = combat.selected();
    let free_slots = inventory_free_slots(&query.route_state, selected)?;
    let state = player_state(&query.route_state, selected)?;
    let mut input = risk_input(
        tile(query.from),
        10,
        FIRST_LEVEL,
        player_combat_level(FIRST_LEVEL, 10),
        free_slots,
    );
    bind_worn_facts(&mut input, &state, selected);
    Ok(LevelSearch {
        from: tile(query.from),
        to: tile(query.to),
        zones,
        options,
        state,
        input,
    })
}

fn level_search_admission(search: &LevelSearch, input: RiskInput, consent: bool) -> Admission {
    let grants = if consent {
        search.zones
    } else {
        ZoneExempt::NONE
    };
    product_admission(input, grants)
}

fn route_candidate(
    search: &LevelSearch,
    world: &NavWorld,
    combat: &CombatTables,
    risks: &RiskTables,
    consent: bool,
    seed: CandidateSeed,
) -> Result<EvaluatedCandidate, CrossError> {
    let found = router::find_with(
        &world.collision,
        &world.graph,
        search.from,
        search.to,
        search.options,
        &search.state,
    );
    let route = match found {
        Ok(route) => route,
        Err(reason) => {
            return Ok(EvaluatedCandidate {
                level: seed.level,
                hp: seed.hp,
                combat_level: seed.combat_level,
                food_count: seed.food_count,
                assessment: None,
                admitted: false,
                route_refusal: Some(format!("NoRoute({reason:?})")),
                reason: format!("Product route unavailable: {reason:?}"),
            });
        }
    };
    let admission = level_search_admission(search, seed.input, consent);
    let assessment = assess_with_tables(&route, world, &admission, combat, risks);
    let admitted = admission::permits(&route, world, &admission, &assessment);
    Ok(EvaluatedCandidate {
        level: seed.level,
        hp: seed.hp,
        combat_level: seed.combat_level,
        food_count: seed.food_count,
        assessment: Some(assessment),
        admitted,
        route_refusal: None,
        reason: String::new(),
    })
}

fn admitted_threshold(
    world: &NavWorld,
    floor: AdmittedFloor,
    food: FoodThresholdFacts,
    below_floor: Option<CrossCandidate>,
    evaluated: &EvaluatedCandidate,
) -> Result<CrossThreshold, CrossError> {
    let assessment = evaluated
        .assessment
        .as_ref()
        .ok_or(CrossError::MissingAssessment)?;
    let route_zones = product_route_zones(world, assessment)?;
    let at_floor = candidate(evaluated);
    Ok(CrossThreshold {
        route_zones,
        lowest_level: Some(floor.level),
        lowest_hp: Some(floor.hp),
        defence: Some(floor.defence),
        food_search_limit: food.food_search_limit,
        lowest_food_count: food.lowest_food_count,
        available_food_slots: food.available_food_slots,
        defence_used_directly_by_risk: true,
        below_floor,
        at_floor: Some(at_floor),
        status: CrossStatus::Admitted,
    })
}

fn exhausted_threshold(
    world: &NavWorld,
    at_last: &EvaluatedCandidate,
    food_search_limit: Option<u8>,
    available_food_slots: Option<u8>,
    status: CrossStatus,
) -> Result<CrossThreshold, CrossError> {
    let route_zones = match at_last.assessment.as_ref() {
        Some(assessment) => product_route_zones(world, assessment)?,
        None => Vec::new(),
    };
    Ok(CrossThreshold {
        route_zones,
        lowest_level: None,
        lowest_hp: None,
        defence: None,
        food_search_limit,
        lowest_food_count: None,
        available_food_slots,
        defence_used_directly_by_risk: true,
        below_floor: None,
        at_floor: None,
        status,
    })
}

fn seed_policy_c_state(
    state: &mut WorldState,
    input: &mut RiskInput,
    from: WorldTile,
    available_food_slots: u8,
    selected: &api::game_data::SelectedGameData,
) -> (u8, u8) {
    for (stat, level) in [
        (CombatStat::Attack, POLICY_C_BASE_LEVEL),
        (CombatStat::Strength, POLICY_C_BASE_LEVEL),
        (CombatStat::Defence, POLICY_C_BASE_LEVEL),
        (CombatStat::Hitpoints, POLICY_C_BASE_LEVEL),
        (CombatStat::Ranged, POLICY_C_BASE_LEVEL),
        (CombatStat::Prayer, 1),
        (CombatStat::Magic, POLICY_C_BASE_LEVEL),
    ] {
        state.stats.insert(stat.index() as i32, i32::from(level));
    }
    let hp = POLICY_C_BASE_LEVEL;
    let combat_level = player_combat_level_base40();
    state.combat_level = Some(i32::from(combat_level));
    *input = risk_input(
        from,
        hp,
        POLICY_C_BASE_LEVEL,
        combat_level,
        available_food_slots,
    );
    bind_worn_facts(input, state, selected);
    (hp, combat_level)
}

fn validate_policy_c_kit(query: &CrossQuery) -> Result<(), CrossError> {
    let missing_item = MELEE_KIT
        .iter()
        .find(|&&id| !query.route_state.worn.contains(&id));
    if let Some(id) = missing_item {
        return Err(CrossError::InvalidState(format!(
            "policy-C crossing search requires melee kit item {id} worn"
        )));
    }
    if query.route_state.inventory.contains_key(&LOBSTER_ID) {
        return Err(CrossError::InvalidState(
            "policy-C crossing search adds lobsters and rejects an existing lobster stack".into(),
        ));
    }
    Ok(())
}

pub fn calculate_in_world(
    query: &CrossQuery,
    world: &NavWorld,
    combat: &CombatTables,
    risks: &RiskTables,
    consent: bool,
) -> Result<CrossThreshold, CrossError> {
    let mut search = prepare_level_search(query, world, combat)?;
    let mut previous = None;
    for level in FIRST_LEVEL..=LAST_LEVEL {
        let hp = level.max(10);
        let combat_level = player_combat_level(level, hp);
        search.state.combat_level = Some(i32::from(combat_level));
        search
            .state
            .stats
            .insert(CombatStat::Defence.index() as i32, i32::from(level));
        search
            .state
            .stats
            .insert(CombatStat::Hitpoints.index() as i32, i32::from(hp));
        search.input.hp = hp;
        search.input.hp_max = hp;
        search.input.defence = level;
        search.input.combat = Some(combat_level);
        let evaluated = route_candidate(
            &search,
            world,
            combat,
            risks,
            consent,
            CandidateSeed {
                input: search.input,
                level,
                hp,
                combat_level,
                food_count: None,
            },
        )?;
        if evaluated.admitted {
            return admitted_threshold(
                world,
                AdmittedFloor {
                    level,
                    hp,
                    defence: level,
                },
                FoodThresholdFacts {
                    food_search_limit: None,
                    lowest_food_count: None,
                    available_food_slots: None,
                },
                previous.as_ref().map(candidate),
                &evaluated,
            );
        }
        previous = Some(evaluated);
    }

    let Some(at_99) = previous else {
        return Err(CrossError::NoCandidateLevels);
    };
    exhausted_threshold(
        world,
        &at_99,
        None,
        None,
        CrossStatus::NoAdmissionThrough99 {
            at_99: candidate(&at_99),
        },
    )
}

pub fn calculate_food_in_world(
    query: &CrossQuery,
    world: &NavWorld,
    combat: &CombatTables,
    risks: &RiskTables,
    consent: bool,
    requested_limit: u8,
) -> Result<CrossThreshold, CrossError> {
    validate_pack_matches_revision(world, combat)?;
    validate_policy_c_kit(query)?;
    let mut search = prepare_level_search(query, world, combat)?;
    let selected = combat.selected();
    let available_food_slots = inventory_free_slots(&query.route_state, selected)?;
    let food_search_limit = requested_limit.min(available_food_slots);
    let (hp, combat_level) = seed_policy_c_state(
        &mut search.state,
        &mut search.input,
        search.from,
        available_food_slots,
        selected,
    );

    let mut previous = None;
    for food_count in 0..=food_search_limit {
        if food_count == 0 {
            search.state.inv.remove(&LOBSTER_ID);
        } else {
            search.state.inv.insert(LOBSTER_ID, i32::from(food_count));
        }
        let free_slots = available_food_slots - food_count;
        let evaluated = route_candidate(
            &search,
            world,
            combat,
            risks,
            consent,
            CandidateSeed {
                input: risk_input_with_food(search.input, free_slots, food_count),
                level: POLICY_C_BASE_LEVEL,
                hp,
                combat_level,
                food_count: Some(food_count),
            },
        )?;
        if evaluated.admitted {
            return admitted_threshold(
                world,
                AdmittedFloor {
                    level: POLICY_C_BASE_LEVEL,
                    hp,
                    defence: POLICY_C_BASE_LEVEL,
                },
                FoodThresholdFacts {
                    food_search_limit: Some(food_search_limit),
                    lowest_food_count: Some(food_count),
                    available_food_slots: Some(available_food_slots),
                },
                previous.as_ref().map(candidate),
                &evaluated,
            );
        }
        previous = Some(evaluated);
    }

    let Some(at_limit) = previous else {
        return Err(CrossError::NoCandidateLevels);
    };
    exhausted_threshold(
        world,
        &at_limit,
        Some(food_search_limit),
        Some(available_food_slots),
        CrossStatus::NoAdmissionWithinFoodSlots {
            at_limit: candidate(&at_limit),
        },
    )
}
