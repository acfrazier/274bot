//! Product-backed route crossing thresholds for explicitly declared zones.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use api::condition::PoisonState;
use api::game_data::SelectedGameData;
use api::snapshot::WorldTile;
use host_play::admission::{self, Admission, RiskInput, RiskPolicy};
use nav_planner::producer;
use nav_planner::router::{self, FindOptions};
use nav_planner::world::NavWorld;
use nav_planner::world_state::WorldState;
use nav_planner::zones::{TooMany, ZoneExempt};
use script::combat::risk::{self, Estimate, RiskTables, RouteAssessment, UnknownWhy, Verdict};
use script::combat::tables::CombatStat;
use script::combat::CombatTables;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Revision;

const FIRST_LEVEL: u8 = 1;
const LAST_LEVEL: u8 = 99;
const POLICY_C_BASE_LEVEL: u8 = 40;
const LOBSTER_ID: i32 = 379;
const MELEE_KIT: [i32; 5] = [1163, 1113, 1079, 1201, 1333];

/// One product route query. Zone names are exact pack identities, not labels.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CrossQuery {
    pub navpack: PathBuf,
    pub from: [i32; 3],
    pub to: [i32; 3],
    pub zones: Vec<String>,
    #[serde(default)]
    pub label: Option<String>,
    /// Search held lobsters from zero through this limit at the policy-C seed.
    #[serde(default)]
    pub lobster_search_limit: Option<u8>,
    #[serde(default)]
    pub route_state: RouteState,
}

/// Noncombat facts retained from the campaign seed, not extra survival supplies.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RouteState {
    #[serde(deserialize_with = "numeric_map")]
    pub skills: BTreeMap<i32, u8>,
    #[serde(deserialize_with = "numeric_map")]
    pub varps: BTreeMap<i32, i32>,
    pub completed_quests: Vec<String>,
    #[serde(deserialize_with = "numeric_map")]
    pub inventory: BTreeMap<i32, i32>,
    pub worn: Vec<i32>,
}

// Internally tagged Query deserialization buffers JSON keys as strings.
fn numeric_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<i32, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    V: Deserialize<'de>,
{
    struct NumericMap<V>(std::marker::PhantomData<V>);
    impl<'de, V: Deserialize<'de>> serde::de::Visitor<'de> for NumericMap<V> {
        type Value = BTreeMap<i32, V>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an object with numeric id keys")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut values = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, V>()? {
                let id = key.parse().map_err(serde::de::Error::custom)?;
                values.insert(id, value);
            }
            Ok(values)
        }
    }
    deserializer.deserialize_map(NumericMap(std::marker::PhantomData))
}

/// Product risk verdict, preserved without reimplementing its decision rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "reason", rename_all = "snake_case")]
pub enum CrossVerdict {
    Survivable,
    Unsurvivable,
    Unknown(String),
    NoRoute(String),
}

/// One evaluated candidate, including the host's admission refusal when denied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CrossCandidate {
    pub level: u8,
    pub hp: u8,
    pub defence: u8,
    pub combat_level: u8,
    pub food_count: Option<u8>,
    pub admitted: bool,
    pub verdict: CrossVerdict,
    pub refusal: Option<String>,
    pub reason: String,
}

/// How the ascending product search ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CrossStatus {
    Admitted,
    NoAdmissionThrough99 { at_99: CrossCandidate },
    NoAdmissionWithinFoodSlots { at_limit: CrossCandidate },
}

/// Product route zones and the first candidate accepted by host admission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CrossThreshold {
    pub route_zones: Vec<String>,
    pub lowest_level: Option<u8>,
    pub lowest_hp: Option<u8>,
    pub defence: Option<u8>,
    pub food_search_limit: Option<u8>,
    pub lowest_food_count: Option<u8>,
    pub available_food_slots: Option<u8>,
    /// Whether the product risk input uses the queried Defence directly.
    pub defence_used_directly_by_risk: bool,
    pub below_floor: Option<CrossCandidate>,
    pub at_floor: Option<CrossCandidate>,
    pub status: CrossStatus,
}

impl CrossThreshold {
    /// Produce one stable human-readable line for the CLI summary stream.
    pub fn summary(&self) -> String {
        let zones = if self.route_zones.is_empty() {
            "none".to_owned()
        } else {
            self.route_zones.join(", ")
        };
        match &self.status {
            CrossStatus::Admitted if self.lowest_food_count.is_some() => {
                let Some(at_floor) = self.at_floor.as_ref() else {
                    return format!("crossing: inconsistent food admission; route zones: {zones}");
                };
                let food_count = self.lowest_food_count.unwrap_or_default();
                let below = self.below_floor.as_ref().map_or_else(
                    || "no lower food count".to_owned(),
                    |candidate| {
                        format!(
                            "N={} refused ({:?}: {})",
                            candidate.food_count.unwrap_or_default(),
                            candidate.verdict,
                            candidate.refusal.as_deref().unwrap_or("no refusal detail"),
                        )
                    },
                );
                format!(
                    "crossing: minimum lobster count N={food_count} at base40, admitted ({:?}); below: {below}; search limit={}, available slots={}; risk uses Defence and signed worn-armour bonuses; route zones: {zones}",
                    at_floor.verdict,
                    self.food_search_limit.unwrap_or_default(),
                    self.available_food_slots.unwrap_or_default(),
                )
            }
            CrossStatus::Admitted => {
                match (&self.at_floor, self.lowest_level, self.lowest_hp, self.defence) {
                    (Some(at_floor), Some(level), Some(hp), Some(defence)) => {
                        let below = self.below_floor.as_ref().map_or_else(
                            || "no lower candidate".to_owned(),
                            |candidate| {
                                format!(
                                    "L={} HP={} Defence={} combat={} refused ({:?}: {})",
                                    candidate.level,
                                    candidate.hp,
                                    candidate.defence,
                                    candidate.combat_level,
                                    candidate.verdict,
                                    candidate.refusal.as_deref().unwrap_or("no refusal detail"),
                                )
                            },
                        );
                        format!(
                            "crossing: floor L={level} HP={hp} Defence={defence} combat={}, admitted ({:?}); below: {below}; risk uses Defence directly={}; route zones: {zones}",
                            at_floor.combat_level,
                            at_floor.verdict,
                            self.defence_used_directly_by_risk,
                        )
                    }
                    _ => format!("crossing: inconsistent admitted result; route zones: {zones}"),
                }
            }
            CrossStatus::NoAdmissionThrough99 { at_99 } => format!(
                "crossing: no admission through 99; L=99 HP={} Defence={} combat={} verdict={:?} refusal={}; risk uses Defence directly={}; route zones: {zones}",
                at_99.hp,
                at_99.defence,
                at_99.combat_level,
                at_99.verdict,
                at_99.refusal.as_deref().unwrap_or("none"),
                self.defence_used_directly_by_risk,
            ),
            CrossStatus::NoAdmissionWithinFoodSlots { at_limit } => format!(
                "crossing: no admission for N=0..{} ({} free slots); at N={} verdict={:?} refusal={}; route zones: {zones}",
                self.food_search_limit.unwrap_or_default(),
                self.available_food_slots.unwrap_or_default(),
                at_limit.food_count.unwrap_or_default(),
                at_limit.verdict,
                at_limit.refusal.as_deref().unwrap_or("none"),
            ),
        }
    }
}

/// A route or input error. Risk unknowns remain successful, explicit results.
#[derive(Debug, Error)]
pub enum CrossError {
    #[error("failed to load navpack {path}: {source}")]
    Navpack {
        path: PathBuf,
        #[source]
        source: nav_planner::pack::PackError,
    },
    #[error("navpack has no zone table for the declared cross zones")]
    MissingZoneTable,
    #[error("declared cross zone {0:?} is absent from the navpack")]
    UnknownZone(String),
    #[error("at most eight declared cross zones are supported")]
    TooManyZones(#[source] TooMany),
    #[error("could not bind product route zones: {0}")]
    ZoneIdentity(String),
    #[error("the candidate search did not evaluate any level")]
    NoCandidateLevels,
    #[error("product admission returned no assessment for a routed candidate")]
    MissingAssessment,
    #[error("invalid route state: {0}")]
    InvalidState(String),
}

/// Consent admission and no-grant survivability are different product decisions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CrossResult {
    pub label: Option<String>,
    pub declared_cross_admission: CrossThreshold,
    pub ungranted_survivability: CrossThreshold,
}

impl CrossResult {
    pub fn summary(&self) -> String {
        let label = self
            .label
            .as_deref()
            .map_or_else(String::new, |label| format!("{label}: "));
        format!(
            "{label}declared {}; ungranted survivability {}",
            self.declared_cross_admission.summary(),
            self.ungranted_survivability.summary(),
        )
    }
}

struct EvaluatedCandidate {
    level: u8,
    hp: u8,
    combat_level: u8,
    food_count: Option<u8>,
    assessment: Option<Arc<RouteAssessment>>,
    admitted: bool,
    route_refusal: Option<String>,
    reason: String,
}

/// Load the requested navpack, plan the running route, and query product admission for revision 289.
pub fn calculate(query: &CrossQuery) -> Result<CrossResult, CrossError> {
    calculate_for_revision(query, Revision::R289)
}

/// Load the requested navpack, plan the running route, and query product admission for `revision`.
pub fn calculate_for_revision(
    query: &CrossQuery,
    revision: Revision,
) -> Result<CrossResult, CrossError> {
    let world = NavWorld::load_pack(&query.navpack).map_err(|source| CrossError::Navpack {
        path: query.navpack.clone(),
        source,
    })?;
    let combat = crate::combat_tables(revision)
        .map_err(|error| CrossError::InvalidState(error.to_string()))?;
    validate_pack_matches_revision(&world, &combat)?;
    let risks = RiskTables::build(&combat);
    let (declared_cross_admission, ungranted_survivability) =
        if let Some(limit) = query.lobster_search_limit {
            (
                calculate_food_in_world(query, &world, &combat, &risks, true, limit)?,
                calculate_food_in_world(query, &world, &combat, &risks, false, limit)?,
            )
        } else {
            (
                calculate_in_world(query, &world, &combat, &risks, true)?,
                calculate_in_world(query, &world, &combat, &risks, false)?,
            )
        };
    Ok(CrossResult {
        label: query.label.clone(),
        declared_cross_admission,
        ungranted_survivability,
    })
}

fn unknown_assessment(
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

fn assess_with_tables(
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

fn validate_pack_matches_revision(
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

fn calculate_in_world(
    query: &CrossQuery,
    world: &NavWorld,
    combat: &CombatTables,
    risks: &RiskTables,
    consent: bool,
) -> Result<CrossThreshold, CrossError> {
    validate_pack_matches_revision(world, combat)?;
    let from = tile(query.from);
    let to = tile(query.to);
    let zones = declared_zone_exemptions(world, &query.zones)?;
    let options = FindOptions {
        zones,
        ..FindOptions::default()
    };
    let selected = combat.selected();
    let free_slots = inventory_free_slots(&query.route_state, selected)?;
    let mut state = player_state(&query.route_state, selected)?;
    let mut input = risk_input(
        from,
        10,
        FIRST_LEVEL,
        player_combat_level(FIRST_LEVEL, 10),
        free_slots,
    );
    bind_worn_facts(&mut input, &state, selected);
    let mut previous = None;
    for level in FIRST_LEVEL..=LAST_LEVEL {
        let hp = level.max(10);
        let combat_level = player_combat_level(level, hp);
        state.combat_level = Some(i32::from(combat_level));
        state
            .stats
            .insert(CombatStat::Defence.index() as i32, i32::from(level));
        state
            .stats
            .insert(CombatStat::Hitpoints.index() as i32, i32::from(hp));
        input.hp = hp;
        input.hp_max = hp;
        input.defence = level;
        input.combat = Some(combat_level);
        let evaluated =
            match router::find_with(&world.collision, &world.graph, from, to, options, &state) {
                Ok(route) => {
                    let admission =
                        product_admission(input, if consent { zones } else { ZoneExempt::NONE });
                    let assessment = assess_with_tables(&route, world, &admission, combat, risks);
                    let admitted = admission::permits(&route, world, &admission, &assessment);
                    EvaluatedCandidate {
                        level,
                        hp,
                        combat_level,
                        food_count: None,
                        assessment: Some(assessment),
                        admitted,
                        route_refusal: None,
                        reason: String::new(),
                    }
                }
                Err(reason) => EvaluatedCandidate {
                    level,
                    hp,
                    combat_level,
                    food_count: None,
                    assessment: None,
                    admitted: false,
                    route_refusal: Some(format!("NoRoute({reason:?})")),
                    reason: format!("Product route unavailable: {reason:?}"),
                },
            };
        if evaluated.admitted {
            let assessment = evaluated
                .assessment
                .as_ref()
                .ok_or(CrossError::MissingAssessment)?;
            let route_zones = product_route_zones(world, assessment)?;
            let at_floor = candidate(&evaluated);
            let below_floor = previous.as_ref().map(candidate);
            return Ok(CrossThreshold {
                route_zones,
                lowest_level: Some(level),
                lowest_hp: Some(hp),
                defence: Some(level),
                food_search_limit: None,
                lowest_food_count: None,
                available_food_slots: None,
                defence_used_directly_by_risk: true,
                below_floor,
                at_floor: Some(at_floor),
                status: CrossStatus::Admitted,
            });
        }
        previous = Some(evaluated);
    }

    let Some(at_99) = previous else {
        return Err(CrossError::NoCandidateLevels);
    };
    let route_zones = match at_99.assessment.as_ref() {
        Some(assessment) => product_route_zones(world, assessment)?,
        None => Vec::new(),
    };
    Ok(CrossThreshold {
        route_zones,
        lowest_level: None,
        lowest_hp: None,
        defence: None,
        food_search_limit: None,
        lowest_food_count: None,
        available_food_slots: None,
        defence_used_directly_by_risk: true,
        below_floor: None,
        at_floor: None,
        status: CrossStatus::NoAdmissionThrough99 {
            at_99: candidate(&at_99),
        },
    })
}

fn calculate_food_in_world(
    query: &CrossQuery,
    world: &NavWorld,
    combat: &CombatTables,
    risks: &RiskTables,
    consent: bool,
    requested_limit: u8,
) -> Result<CrossThreshold, CrossError> {
    validate_pack_matches_revision(world, combat)?;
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

    let from = tile(query.from);
    let to = tile(query.to);
    let zones = declared_zone_exemptions(world, &query.zones)?;
    let options = FindOptions {
        zones,
        ..FindOptions::default()
    };
    let selected = combat.selected();
    let available_food_slots = inventory_free_slots(&query.route_state, selected)?;
    let food_search_limit = requested_limit.min(available_food_slots);
    let mut state = player_state(&query.route_state, selected)?;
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
    let mut input = risk_input(
        from,
        hp,
        POLICY_C_BASE_LEVEL,
        combat_level,
        available_food_slots,
    );
    bind_worn_facts(&mut input, &state, selected);

    let mut previous = None;
    for food_count in 0..=food_search_limit {
        if food_count == 0 {
            state.inv.remove(&LOBSTER_ID);
        } else {
            state.inv.insert(LOBSTER_ID, i32::from(food_count));
        }
        let free_slots = available_food_slots - food_count;
        let evaluated =
            match router::find_with(&world.collision, &world.graph, from, to, options, &state) {
                Ok(route) => {
                    let admission = product_admission(
                        risk_input_with_food(input, free_slots, food_count),
                        if consent { zones } else { ZoneExempt::NONE },
                    );
                    let assessment = assess_with_tables(&route, world, &admission, combat, risks);
                    let admitted = admission::permits(&route, world, &admission, &assessment);
                    EvaluatedCandidate {
                        level: POLICY_C_BASE_LEVEL,
                        hp,
                        combat_level,
                        food_count: Some(food_count),
                        assessment: Some(assessment),
                        admitted,
                        route_refusal: None,
                        reason: String::new(),
                    }
                }
                Err(reason) => EvaluatedCandidate {
                    level: POLICY_C_BASE_LEVEL,
                    hp,
                    combat_level,
                    food_count: Some(food_count),
                    assessment: None,
                    admitted: false,
                    route_refusal: Some(format!("NoRoute({reason:?})")),
                    reason: format!("Product route unavailable: {reason:?}"),
                },
            };
        if evaluated.admitted {
            let assessment = evaluated
                .assessment
                .as_ref()
                .ok_or(CrossError::MissingAssessment)?;
            return Ok(CrossThreshold {
                route_zones: product_route_zones(world, assessment)?,
                lowest_level: Some(POLICY_C_BASE_LEVEL),
                lowest_hp: Some(hp),
                defence: Some(POLICY_C_BASE_LEVEL),
                food_search_limit: Some(food_search_limit),
                lowest_food_count: Some(food_count),
                available_food_slots: Some(available_food_slots),
                defence_used_directly_by_risk: true,
                below_floor: previous.as_ref().map(candidate),
                at_floor: Some(candidate(&evaluated)),
                status: CrossStatus::Admitted,
            });
        }
        previous = Some(evaluated);
    }

    let Some(at_limit) = previous else {
        return Err(CrossError::NoCandidateLevels);
    };
    let route_zones = match at_limit.assessment.as_ref() {
        Some(assessment) => product_route_zones(world, assessment)?,
        None => Vec::new(),
    };
    Ok(CrossThreshold {
        route_zones,
        lowest_level: None,
        lowest_hp: None,
        defence: None,
        food_search_limit: Some(food_search_limit),
        lowest_food_count: None,
        available_food_slots: Some(available_food_slots),
        defence_used_directly_by_risk: true,
        below_floor: None,
        at_floor: None,
        status: CrossStatus::NoAdmissionWithinFoodSlots {
            at_limit: candidate(&at_limit),
        },
    })
}

fn declared_zone_exemptions(world: &NavWorld, names: &[String]) -> Result<ZoneExempt, CrossError> {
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

fn product_route_zones(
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

fn product_admission(input: RiskInput, grants: ZoneExempt) -> Admission {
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

fn player_state(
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

fn inventory_free_slots(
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
fn player_combat_level(defence: u8, hp: u8) -> u8 {
    let sum = u16::from(defence) + u16::from(hp);
    ((5 * sum + 13) / 20) as u8
}

/// Match Player.getCombatLevel with all six combat stats at 40 and Prayer at 1.
fn player_combat_level_base40() -> u8 {
    let level = 40u16;
    let style = (level + level).max(level + level / 2);
    // Prayer is level 1 here, so integer division contributes zero.
    let sum = level + level;
    ((10 * sum + 13 * style) / 40) as u8
}

fn risk_input(from: WorldTile, hp: u8, defence: u8, combat_level: u8, free_slots: u8) -> RiskInput {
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

fn bind_worn_facts(input: &mut RiskInput, state: &WorldState, selected: &SelectedGameData) {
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

fn risk_input_with_food(mut input: RiskInput, free_slots: u8, food_count: u8) -> RiskInput {
    input.free_slots = free_slots;
    if food_count != 0 {
        input.food_ids = [LOBSTER_ID, 0, 0, 0, 0, 0];
        input.food_counts = [food_count, 0, 0, 0, 0, 0];
        input.food_len = 1;
    }
    input
}

fn candidate(value: &EvaluatedCandidate) -> CrossCandidate {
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

fn tile(coords: [i32; 3]) -> WorldTile {
    WorldTile {
        x: coords[0],
        z: coords[1],
        level: coords[2],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires CROSS_CALC_NAVPACK pointing to the prepared reference navpack"]
    fn reference_crossing_requests_preserve_product_admission_or_refusal() {
        if !api::test_support::game_data_available() {
            return;
        }
        let navpack =
            PathBuf::from(std::env::var_os("CROSS_CALC_NAVPACK").expect("set CROSS_CALC_NAVPACK"));
        for (from, to, zones) in [
            (
                [2772, 3230, 0],
                [2956, 3147, 0],
                vec![
                    "scorpion@2865,3156,0",
                    "scorpion@2870,3159,0",
                    "snake@2875,3164,0",
                    "scorpion@2861,3165,0",
                    "scorpion@2863,3169,0",
                    "scorpion@2862,3180,0",
                ],
            ),
            (
                [2629, 3693, 0],
                [2602, 3234, 0],
                vec!["highwayman@2735,3521,0", "wolf@2647,3584,0"],
            ),
        ] {
            let query = CrossQuery {
                navpack: navpack.clone(),
                from,
                to,
                zones: zones.into_iter().map(str::to_owned).collect(),
                label: None,
                lobster_search_limit: None,
                route_state: RouteState::default(),
            };
            let result = calculate(&query).expect("reference route must be calculable");
            for threshold in [
                result.declared_cross_admission,
                result.ungranted_survivability,
            ] {
                if let Some(at_floor) = threshold.at_floor {
                    assert!(at_floor.admitted);
                    assert_eq!(threshold.lowest_hp, Some(at_floor.hp));
                    if let Some(below) = threshold.below_floor {
                        assert!(!below.admitted);
                    }
                } else {
                    assert!(threshold.lowest_hp.is_none());
                    let CrossStatus::NoAdmissionThrough99 { at_99 } = threshold.status else {
                        panic!("a refusal must retain the last product decision");
                    };
                    assert!(!at_99.admitted);
                }
            }
        }
    }
}
