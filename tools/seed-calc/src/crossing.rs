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
#[path = "crossing_tests.rs"]
mod tests;
