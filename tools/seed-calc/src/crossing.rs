//! Product-backed route crossing thresholds for explicitly declared zones.
use std::collections::BTreeMap;
use std::path::PathBuf;

use nav_planner::world::NavWorld;
use nav_planner::zones::TooMany;
use script::combat::risk::RiskTables;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::Revision;

mod risk;
mod search;

use risk::validate_pack_matches_revision;
use search::{calculate_food_in_world, calculate_in_world};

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

#[cfg(test)]
mod tests {
    use super::risk::{
        bind_worn_facts, inventory_free_slots, player_combat_level, player_combat_level_base40,
        player_state, risk_input, risk_input_with_food,
    };
    use super::*;
    use api::condition::PoisonState;
    use api::selected::ClientRevision;
    use api::snapshot::WorldTile;
    use client::dash3d::CollisionFlag;
    use nav_planner::collision::{pack_walk, WorldCollision};
    use nav_planner::transport::TransportGraph;
    use nav_planner::world_state::WorldState;
    use nav_planner::zones::{
        Zone, ZoneClass, ZoneGrid, ZoneKind, ZoneKindFlags, ZoneTable, ZoneTableParts,
    };
    use script::combat::CombatTables;

    fn tile(x: i32, z: i32) -> WorldTile {
        WorldTile { x, z, level: 0 }
    }

    fn fixture_world() -> NavWorld {
        let selected = api::game_data::for_revision(ClientRevision::R289)
            .expect("selected revision-289 game facts");
        let combat = CombatTables::build(selected).expect("selected combat facts");
        let ice_warrior = combat
            .selected()
            .npc_by_config("icewarrior")
            .expect("selected ice-warrior identity");
        let kind = ZoneKind::new(
            "icewarrior",
            "Ice warrior",
            ice_warrior.id,
            u16::try_from(ice_warrior.vislevel).expect("valid ice-warrior visibility level"),
            ZoneKindFlags::default(),
        );

        let origin = tile(0, 0);
        let width = 22;
        let height = 3;
        let mut flags = vec![CollisionFlag::WALK_SCENERY as u32; width * height * 4];
        for level in 0..4 {
            for x in 0..width {
                flags[level * width * height + width + x] = 0;
            }
        }
        let (walk, blocked) = pack_walk(&flags);
        let collision = WorldCollision {
            origin,
            width,
            height,
            walk,
            blocked,
            flags: None,
        };
        let zones = [9]
            .into_iter()
            .map(|x| Zone::npc(tile(x, 1), 0, ZoneClass::Always, u16::MAX, 0))
            .collect();
        let mut graph = TransportGraph::default();
        graph.zones = Some(
            ZoneTable::from_parts(
                ZoneTableParts {
                    zones,
                    kinds: vec![kind],
                    groups: Vec::new(),
                    carves: Vec::new(),
                    shapes: Vec::new(),
                },
                ZoneGrid {
                    origin,
                    cols: width as u32,
                    rows: height as u32,
                },
                &graph.wilderness,
            )
            .expect("valid fixture zone table"),
        );
        NavWorld::from_parts(collision, graph, Vec::new())
    }

    fn fixture_query(zones: Vec<String>) -> CrossQuery {
        CrossQuery {
            navpack: PathBuf::new(),
            from: [0, 1, 0],
            to: [21, 1, 0],
            zones,
            label: None,
            lobster_search_limit: None,
            route_state: RouteState::default(),
        }
    }

    fn declared_fixture_zones() -> Vec<String> {
        [9].into_iter()
            .map(|x| format!("icewarrior@{x},1,0"))
            .collect()
    }

    fn assert_real_floor(result: CrossThreshold) {
        assert!(result.defence_used_directly_by_risk);
        let CrossStatus::Admitted = result.status else {
            panic!("the fixture route has no admission floor: {result:?}");
        };
        let floor = result.lowest_level.expect("admitted result has a floor");
        let at_floor = result
            .at_floor
            .expect("admitted result has an at-floor check");
        assert!(at_floor.admitted);
        assert!(at_floor.refusal.is_none());
        assert_eq!(at_floor.level, floor);
        assert_eq!(at_floor.hp, floor.max(10));
        assert_eq!(at_floor.defence, floor);
        assert_eq!(
            at_floor.combat_level,
            player_combat_level(floor, floor.max(10))
        );
        let below = result
            .below_floor
            .expect("fixture requires an actual refusal below the floor");
        assert!(!below.admitted);
        assert_eq!(below.level + 1, floor);
        assert!(below.refusal.is_some());
    }

    #[test]
    fn fresh_profile_combat_level_matches_engine_formula() {
        assert_eq!(player_combat_level(1, 10), 3);
        assert_eq!(player_combat_level(99, 99), 50);
        assert_eq!(player_combat_level_base40(), 46);
    }

    #[test]
    fn crossing_input_binds_profile_armour_and_real_dragonfire_shield() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let profile = RouteState {
            worn: vec![1201],
            ..RouteState::default()
        };
        let state = player_state(&profile, &selected).unwrap();
        let mut input = risk_input(tile(0, 1), 40, 40, 46, 28);
        bind_worn_facts(&mut input, &state, &selected);
        let input = risk_input_with_food(input, 23, 5);

        assert_eq!(input.hp, 40);
        assert_eq!(input.hp_max, 40);
        assert_eq!(input.defence, 40);
        assert_eq!(input.combat, Some(46));
        assert_eq!(input.free_slots, 23);
        assert_eq!(input.worn_defence, [44, 48, 46, 46]);
        assert_eq!(input.food_iter().collect::<Vec<_>>(), [(LOBSTER_ID, 5)]);
        assert!(!input.worn_shield());
        assert!(input.map_members());
        assert!(input.run());
        assert!(!input.other_prayers_on());
        assert!(!input.off_debt());
        assert!(!input.missing_facts());
        assert!(!input.unattributed());
        assert!(!input.input_locked());
        assert!(!input.overflow());
        assert_eq!(input.poison, PoisonState::Clear);

        let shield = selected.item_by_alias("antidragonbreathshield").unwrap();
        let profile = RouteState {
            worn: vec![shield.id],
            ..RouteState::default()
        };
        let state = player_state(&profile, &selected).unwrap();
        let mut input = risk_input(tile(0, 1), 10, 1, 3, 28);
        bind_worn_facts(&mut input, &state, &selected);
        assert!(input.worn_shield());
        assert_eq!(input.defence, 1);
        assert_eq!(input.hp, 10);
        assert_eq!(input.combat, Some(3));
        assert!(input.food_iter().next().is_none());
    }

    #[test]
    fn missing_and_overflowing_worn_facts_remain_typed_unknown_inputs() {
        if !api::test_support::game_data_available() {
            return;
        }
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let mut state = WorldState::empty();
        state.worn.insert(-1);
        let mut input = risk_input(tile(0, 1), 10, 1, 3, 28);
        bind_worn_facts(&mut input, &state, &selected);
        assert!(input.missing_facts());
        assert!(!input.overflow());

        state.worn.clear();
        state.worn.insert(1201);
        let mut input = risk_input(tile(0, 1), 10, 1, 3, 28);
        input.worn_defence = [-45, -49, -47, -47];
        bind_worn_facts(&mut input, &state, &selected);
        assert_eq!(input.worn_defence, [-1; 4]);
        assert!(!input.missing_facts());

        input.worn_defence = [i16::MAX; 4];
        bind_worn_facts(&mut input, &state, &selected);
        assert!(input.missing_facts());
        assert!(input.overflow());
    }

    #[test]
    fn crossing_output_serializes_only_current_product_verdicts() {
        for (verdict, expected) in [
            (
                CrossVerdict::Survivable,
                serde_json::json!({"kind": "survivable"}),
            ),
            (
                CrossVerdict::Unsurvivable,
                serde_json::json!({"kind": "unsurvivable"}),
            ),
            (
                CrossVerdict::Unknown("Input".into()),
                serde_json::json!({"kind": "unknown", "reason": "Input"}),
            ),
            (
                CrossVerdict::NoRoute("Blocked".into()),
                serde_json::json!({"kind": "no_route", "reason": "Blocked"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(verdict).unwrap(), expected);
        }
    }

    #[test]
    fn route_state_retains_required_skills_quests_and_tools() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut profile = RouteState {
            skills: BTreeMap::from([(13, 15), (14, 15)]),
            varps: BTreeMap::from([(188, 15), (347, 10)]),
            completed_quests: vec!["Hero's Quest".into(), "The Fremennik Trials".into()],
            inventory: BTreeMap::from([(995, 15), (1265, 1), (1351, 1)]),
            worn: vec![1333],
        };
        let selected = api::game_data::for_revision(ClientRevision::R289).unwrap();
        let state = player_state(&profile, &selected).unwrap();
        assert_eq!(state.stats.get(&14), Some(&15));
        assert_eq!(state.varps.get(&347), Some(&10));
        assert!(state.quests.contains("Hero's Quest"));
        assert_eq!(state.inv.get(&995), Some(&15));
        assert!(state.worn.contains(&1333));
        assert!(state.quest_evidence.is_none());
        assert_eq!(inventory_free_slots(&profile, &selected).unwrap(), 25);
        let query = crate::Query::Crossing(CrossQuery {
            route_state: profile.clone(),
            ..fixture_query(Vec::new())
        });
        let encoded = serde_json::to_string(&query).unwrap();
        let crate::Query::Crossing(decoded) = serde_json::from_str(&encoded).unwrap() else {
            panic!("crossing query must retain its mode");
        };
        assert_eq!(decoded.route_state.inventory, profile.inventory);
        assert_eq!(decoded.route_state.skills, profile.skills);
        assert_eq!(decoded.route_state.worn, profile.worn);
        profile.skills.insert(0, 99);
        assert!(player_state(&profile, &selected).is_err());
        profile.inventory.insert(1351, 29);
        assert!(inventory_free_slots(&profile, &selected).is_err());
    }

    #[test]
    fn product_admission_refuses_below_and_accepts_at_the_first_floor() {
        if !api::test_support::game_data_available() {
            return;
        }
        let world = fixture_world();
        let combat = crate::combat_tables(Revision::R289).unwrap();
        let risks = RiskTables::build(&combat);
        let result = calculate_in_world(
            &fixture_query(declared_fixture_zones()),
            &world,
            &combat,
            &risks,
            false,
        )
        .expect("product route and admission calculation");
        assert_real_floor(result);
    }

    #[test]
    fn named_cross_consent_still_requires_a_survivable_floor() {
        if !api::test_support::game_data_available() {
            return;
        }
        let world = fixture_world();
        let combat = crate::combat_tables(Revision::R289).unwrap();
        let risks = RiskTables::build(&combat);
        let result = calculate_in_world(
            &fixture_query(declared_fixture_zones()),
            &world,
            &combat,
            &risks,
            true,
        )
        .expect("named-cross product admission");
        assert_eq!(
            result.at_floor.as_ref().unwrap().verdict,
            CrossVerdict::Survivable
        );
        assert_real_floor(result);
    }

    #[test]
    fn policy_c_search_reports_first_food_admission_or_full_refusal() {
        if !api::test_support::game_data_available() {
            return;
        }
        let world = fixture_world();
        let combat = crate::combat_tables(Revision::R289).unwrap();
        let risks = RiskTables::build(&combat);
        let mut query = fixture_query(declared_fixture_zones());
        query.route_state.worn = MELEE_KIT.to_vec();
        let threshold = calculate_food_in_world(&query, &world, &combat, &risks, false, 4)
            .expect("fixed policy-C crossing search");

        assert_eq!(threshold.food_search_limit, Some(4));
        assert_eq!(threshold.available_food_slots, Some(28));
        match threshold.status {
            CrossStatus::Admitted => {
                let count = threshold
                    .lowest_food_count
                    .expect("an admitted food search has a threshold");
                assert_eq!(threshold.lowest_level, Some(POLICY_C_BASE_LEVEL));
                assert_eq!(threshold.lowest_hp, Some(POLICY_C_BASE_LEVEL));
                assert_eq!(threshold.defence, Some(POLICY_C_BASE_LEVEL));
                let at_floor = threshold.at_floor.expect("admitted candidate");
                assert_eq!(at_floor.food_count, Some(count));
                assert!(at_floor.admitted);
                if let Some(below) = threshold.below_floor {
                    assert_eq!(below.food_count, Some(count - 1));
                    assert!(!below.admitted);
                } else {
                    assert_eq!(count, 0);
                }
            }
            CrossStatus::NoAdmissionWithinFoodSlots { at_limit } => {
                assert_eq!(threshold.lowest_food_count, None);
                assert_eq!(at_limit.food_count, Some(4));
                assert!(!at_limit.admitted);
            }
            CrossStatus::NoAdmissionThrough99 { .. } => {
                panic!("fixed food search must not use the level-search status")
            }
        }
    }

    #[test]
    fn route_search_does_not_exempt_an_undeclared_zone() {
        if !api::test_support::game_data_available() {
            return;
        }
        let world = fixture_world();
        let combat = crate::combat_tables(Revision::R289).unwrap();
        let risks = RiskTables::build(&combat);
        let mut zones = declared_fixture_zones();
        zones.pop();
        let result = calculate_in_world(&fixture_query(zones), &world, &combat, &risks, false)
            .expect("all candidate route refusals are preserved in the result");
        let CrossStatus::NoAdmissionThrough99 { at_99 } = result.status else {
            panic!("the undeclared hostile zone must block every candidate");
        };
        assert!(!at_99.admitted);
        assert!(matches!(at_99.verdict, CrossVerdict::NoRoute(_)));
    }

    #[test]
    fn crossing_uses_377_tables_for_377_only_npc_and_does_not_fall_back_to_289() {
        if !api::test_support::game_data_available() {
            return;
        }
        let combat_377 = crate::combat_tables(Revision::R377).unwrap();
        let risks_377 = RiskTables::build(&combat_377);
        let rockslug = combat_377
            .selected()
            .npc_by_config("slayer_rockslug")
            .expect("377 slayer_rockslug identity");
        let kind = ZoneKind::new(
            "slayer_rockslug",
            "Rockslug",
            rockslug.id,
            u16::try_from(rockslug.vislevel).expect("valid visibility level"),
            ZoneKindFlags::default(),
        );
        let origin = tile(0, 0);
        let width = 22;
        let height = 3;
        let mut flags = vec![CollisionFlag::WALK_SCENERY as u32; width * height * 4];
        for level in 0..4 {
            for x in 0..width {
                flags[level * width * height + width + x] = 0;
            }
        }
        let (walk, blocked) = pack_walk(&flags);
        let collision = WorldCollision {
            origin,
            width,
            height,
            walk,
            blocked,
            flags: None,
        };
        let zones = vec![Zone::npc(tile(9, 1), 0, ZoneClass::Always, u16::MAX, 0)];
        let mut graph = TransportGraph::default();
        graph.zones = Some(
            ZoneTable::from_parts(
                ZoneTableParts {
                    zones,
                    kinds: vec![kind],
                    groups: Vec::new(),
                    carves: Vec::new(),
                    shapes: Vec::new(),
                },
                ZoneGrid {
                    origin,
                    cols: width as u32,
                    rows: height as u32,
                },
                &graph.wilderness,
            )
            .expect("valid 377 fixture zone table"),
        );
        let world = NavWorld::from_parts(collision, graph, Vec::new());
        let query = fixture_query(vec!["slayer_rockslug@9,1,0".into()]);

        let r377 = calculate_in_world(&query, &world, &combat_377, &risks_377, true)
            .expect("377 crossing calculation");
        assert_eq!(r377.status, CrossStatus::Admitted);
        assert_eq!(
            r377.at_floor.as_ref().unwrap().verdict,
            CrossVerdict::Survivable
        );

        // Under 289 tables, NPC id 1622 is absent, so pack revision validation fails closed.
        let combat_289 = crate::combat_tables(Revision::R289).unwrap();
        let risks_289 = RiskTables::build(&combat_289);
        let err = calculate_in_world(&query, &world, &combat_289, &risks_289, true)
            .expect_err("289 tables must fail closed on a 377-only NPC pack")
            .to_string();
        assert!(
            err.contains("slayer_rockslug") && err.contains("revision-289"),
            "{err}"
        );
    }

    #[test]
    fn crossing_refuses_289_pack_under_377_tables_when_zone_kind_disagrees() {
        if !api::test_support::game_data_available() {
            return;
        }
        let combat_289 = crate::combat_tables(Revision::R289).unwrap();
        let risks_289 = RiskTables::build(&combat_289);
        // NPC id 90 is skeleton_unarmed (vislevel 25) in 289, but skeleton_unagressive (vislevel 22) in 377.
        let skeleton = combat_289
            .selected()
            .npc_by_config("skeleton_unarmed")
            .expect("289 skeleton_unarmed identity");
        assert_eq!(skeleton.id, 90);
        let kind = ZoneKind::new(
            "skeleton_unarmed",
            "Skeleton",
            skeleton.id,
            u16::try_from(skeleton.vislevel).expect("valid visibility level"),
            ZoneKindFlags::default(),
        );
        let origin = tile(0, 0);
        let width = 22;
        let height = 3;
        let mut flags = vec![CollisionFlag::WALK_SCENERY as u32; width * height * 4];
        for level in 0..4 {
            for x in 0..width {
                flags[level * width * height + width + x] = 0;
            }
        }
        let (walk, blocked) = pack_walk(&flags);
        let collision = WorldCollision {
            origin,
            width,
            height,
            walk,
            blocked,
            flags: None,
        };
        let zones = vec![Zone::npc(tile(9, 1), 0, ZoneClass::Always, u16::MAX, 0)];
        let mut graph = TransportGraph::default();
        graph.zones = Some(
            ZoneTable::from_parts(
                ZoneTableParts {
                    zones,
                    kinds: vec![kind],
                    groups: Vec::new(),
                    carves: Vec::new(),
                    shapes: Vec::new(),
                },
                ZoneGrid {
                    origin,
                    cols: width as u32,
                    rows: height as u32,
                },
                &graph.wilderness,
            )
            .expect("valid 289 fixture zone table"),
        );
        let world = NavWorld::from_parts(collision, graph, Vec::new());
        let query = fixture_query(vec!["skeleton_unarmed@9,1,0".into()]);

        let r289 = calculate_in_world(&query, &world, &combat_289, &risks_289, true)
            .expect("289 crossing calculation");
        assert_eq!(r289.status, CrossStatus::Admitted);

        let combat_377 = crate::combat_tables(Revision::R377).unwrap();
        let risks_377 = RiskTables::build(&combat_377);
        let err = calculate_in_world(&query, &world, &combat_377, &risks_377, true)
            .expect_err("377 tables must fail closed on a 289 pack")
            .to_string();
        assert!(
            err.contains("skeleton_unarmed") && err.contains("revision-377"),
            "{err}"
        );
    }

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
