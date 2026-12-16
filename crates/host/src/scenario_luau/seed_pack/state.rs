use api::snapshot::{GameSnapshot, ItemContainer};
use client_adapter::scenario_observe::ScenarioObserveWatermark;
use client_adapter::Client;
use serde_json::{json, Value};

use super::model::StateMatchSpec;
use super::{validate_resolved_name, NameTable, PackNameLookup};

#[derive(Debug, Clone)]
pub(super) enum ResolvedStateMatch {
    ItemCount {
        item: String,
        item_id: i32,
        container: ItemContainer,
        count: i32,
    },
    Stat {
        skill: String,
        skill_id: i32,
        base: i32,
        effective: i32,
        xp: i32,
    },
    Tile {
        x: i32,
        z: i32,
        level: i32,
    },
    Var {
        name: String,
        varp_id: i32,
        value: i32,
    },
}

impl ResolvedStateMatch {
    pub(super) fn matches(
        &self,
        client: &Client,
        snapshot: &GameSnapshot,
        baseline: &ScenarioObserveWatermark,
    ) -> Result<bool, String> {
        match self {
            Self::ItemCount {
                item_id,
                container,
                count,
                ..
            } => item_count_matches(snapshot, *item_id, *container, *count),
            Self::Stat {
                skill,
                skill_id,
                base,
                effective,
                xp,
            } => Ok(snapshot.stats().iter().any(|stat| {
                stat.used
                    && stat.index == *skill_id
                    && stat.name == *skill
                    && stat.base == *base
                    && stat.effective == *effective
                    && stat.xp == *xp
            })),
            Self::Tile { x, z, level } => Ok(snapshot.tile() == Some((*x, *z, *level))),
            Self::Var { varp_id, value, .. } => {
                var_matches(client, snapshot, baseline, *varp_id, *value)
            }
        }
    }

    pub(super) fn json(&self) -> Value {
        match self {
            Self::ItemCount {
                item,
                item_id,
                container,
                count,
            } => json!({
                "kind": "item_count",
                "item": item,
                "item_id": item_id,
                "container": match container {
                    ItemContainer::Inventory => "carried",
                    ItemContainer::Equipment => "worn",
                    _ => "unsupported",
                },
                "count": count,
            }),
            Self::Stat {
                skill,
                skill_id,
                base,
                effective,
                xp,
            } => json!({
                "kind": "stat",
                "skill": skill,
                "skill_id": skill_id,
                "base": base,
                "effective": effective,
                "xp": xp,
            }),
            Self::Tile { x, z, level } => json!({
                "kind": "tile",
                "x": x,
                "z": z,
                "level": level,
            }),
            Self::Var {
                name,
                varp_id,
                value,
            } => json!({
                "kind": "var",
                "name": name,
                "varp_id": varp_id,
                "value": value,
            }),
        }
    }
}

fn item_count_matches(
    snapshot: &GameSnapshot,
    item_id: i32,
    container: ItemContainer,
    count: i32,
) -> Result<bool, String> {
    let (rows, available) = match container {
        ItemContainer::Inventory => (snapshot.inventory(), snapshot.inventory_ready()),
        ItemContainer::Equipment => (snapshot.equipment(), snapshot.equipment_posted()),
        _ => return Err("seed pack item match has an unsupported container".into()),
    };
    if !available {
        return Ok(false);
    }
    let observed = sum_item_counts(rows, item_id)?;
    Ok(observed == i64::from(count))
}

fn sum_item_counts(rows: &[api::snapshot::ItemView], item_id: i32) -> Result<i64, String> {
    let mut total = 0_i64;
    for item in rows.iter().filter(|item| item.def.id == item_id) {
        total = total
            .checked_add(i64::from(item.count))
            .ok_or_else(|| "seed pack item count overflowed".to_string())?;
    }
    Ok(total)
}

fn var_matches(
    client: &Client,
    snapshot: &GameSnapshot,
    baseline: &ScenarioObserveWatermark,
    varp_id: i32,
    value: i32,
) -> Result<bool, String> {
    let current = snapshot
        .varps()
        .iter()
        .find(|varp| varp.index == varp_id)
        .map(|varp| varp.value);
    let witness = client
        .decoded_domain_varp_witness(varp_id)
        .map_err(|error| format!("seed pack varp observation unavailable: {error:?}"))?;
    Ok(current == Some(value)
        && witness.is_some_and(|witness| {
            witness.client_session == baseline.client_session
                && witness.source_serial > baseline.source_serial
                && witness.value == value
        }))
}

pub(super) fn resolve_state_match(
    matcher: &StateMatchSpec,
    names: &dyn PackNameLookup,
) -> Result<ResolvedStateMatch, String> {
    match matcher {
        StateMatchSpec::ItemCount {
            item,
            container,
            count,
        } => {
            let resolved = names.resolve(NameTable::Item, item)?;
            validate_resolved_name(&resolved, NameTable::Item)?;
            Ok(ResolvedStateMatch::ItemCount {
                item: resolved.name,
                item_id: resolved.id,
                container: *container,
                count: *count,
            })
        }
        StateMatchSpec::Stat {
            skill,
            base,
            effective,
            xp,
        } => {
            let resolved = names.resolve(NameTable::Skill, skill)?;
            validate_resolved_name(&resolved, NameTable::Skill)?;
            Ok(ResolvedStateMatch::Stat {
                skill: resolved.name,
                skill_id: resolved.id,
                base: *base,
                effective: *effective,
                xp: *xp,
            })
        }
        StateMatchSpec::Tile { x, z, level } => Ok(ResolvedStateMatch::Tile {
            x: *x,
            z: *z,
            level: *level,
        }),
        StateMatchSpec::Var { name, value } => {
            let resolved = names.resolve(NameTable::Varp, name)?;
            validate_resolved_name(&resolved, NameTable::Varp)?;
            Ok(ResolvedStateMatch::Var {
                name: resolved.name,
                varp_id: resolved.id,
                value: *value,
            })
        }
    }
}
