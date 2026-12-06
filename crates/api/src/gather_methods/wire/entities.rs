//! Entity-row parsing and the catalog side facts derived from methods and
//! loose entities: the checked id lists, resource keys and rock classes.

use super::super::catalog::{
    entity_key, known_rows, EntityKey, GatherMethod, GatherSkill, LooseClass, LooseEntity,
    RockEntry, TargetClass, KIND_LOC, KIND_NPC, KIND_OBJ,
};
use super::invalid;
use super::types2::{Entity, Table};
use crate::selected::{EntityId, FactError, Gap};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn parse_entities(lines: &[&str]) -> Result<Table, FactError> {
    let mut entities = Vec::with_capacity(lines.len());
    for line in lines {
        entities.push(entity_row(line)?);
    }
    entities.sort_unstable_by_key(|entity| entity.key);
    if let Some(pair) = entities.windows(2).find(|pair| pair[0].key == pair[1].key) {
        return Err(invalid(format!("duplicate entity row {:?}", pair[0].key)));
    }
    Ok(Table(entities))
}

fn entity_row(line: &str) -> Result<Entity, FactError> {
    let bad = || invalid(format!("entity row {line:?} is malformed"));
    let mut parts = line.split(' ');
    let kind = match parts.next() {
        Some("loc") => KIND_LOC,
        Some("npc") => KIND_NPC,
        Some("obj") => KIND_OBJ,
        _ => return Err(bad()),
    };
    let id: i32 = parts
        .next()
        .and_then(|id| id.parse().ok())
        .ok_or_else(bad)?;
    let alias = parts
        .next()
        .filter(|alias| !alias.is_empty())
        .ok_or_else(bad)?;
    let (width, length) = if kind == KIND_LOC {
        (dimension(&mut parts, &bad)?, dimension(&mut parts, &bad)?)
    } else {
        (1, 1)
    };
    if parts.next().is_some() {
        return Err(bad());
    }
    Ok(Entity {
        key: (kind, id),
        alias: Arc::from(alias),
        width,
        length,
    })
}

fn dimension<'a>(
    parts: &mut impl Iterator<Item = &'a str>,
    bad: &dyn Fn() -> FactError,
) -> Result<u16, FactError> {
    let value: u16 = parts
        .next()
        .and_then(|part| part.parse().ok())
        .ok_or_else(bad)?;
    if (1..=255).contains(&value) {
        Ok(value)
    } else {
        Err(bad())
    }
}

pub(super) fn checked_entity_ids(
    ids: Vec<i32>,
    table: &Table,
    kind: u8,
    what: &str,
) -> Result<Arc<[i32]>, FactError> {
    if ids.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid(format!("{what} ids must be sorted and unique")));
    }
    for id in &ids {
        table.get((kind, *id), what)?;
    }
    Ok(ids.into())
}

/// Sorted, distinct entity keys of a method's resource-class targets: the entities whose placements are its spots.
pub(super) fn resource_keys(method: &GatherMethod) -> Vec<EntityKey> {
    let mut keys: Vec<EntityKey> = known_rows(&method.targets)
        .iter()
        .filter(|target| target.class == TargetClass::Resource)
        .map(|target| entity_key(target.entity))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// Every mining loc the extraction saw, classified once: target classes from methods (ambiguous method links are
/// dropped, never guessed) and loose depleted/unclassified rocks with their gaps.
pub(super) fn rock_classes(
    methods: &[GatherMethod],
    loose: &[LooseEntity],
) -> Result<HashMap<i32, RockEntry>, FactError> {
    let mut rocks: HashMap<i32, RockEntry> = HashMap::new();
    for (index, method) in methods.iter().enumerate() {
        if method.skill != GatherSkill::Mining {
            continue;
        }
        for target in known_rows(&method.targets) {
            if let EntityId::Loc(loc) = target.entity {
                add_rock(&mut rocks, loc, target.class, Some(index), None)?;
            }
        }
    }
    for entity in loose {
        if entity.skill != GatherSkill::Mining {
            continue;
        }
        if let EntityId::Loc(loc) = entity.entity {
            let class = match entity.class {
                LooseClass::Depleted => TargetClass::Depleted,
                LooseClass::Unclassified => TargetClass::Unclassified,
            };
            add_rock(&mut rocks, loc, class, None, entity.gap.clone())?;
        }
    }
    Ok(rocks)
}

fn add_rock(
    rocks: &mut HashMap<i32, RockEntry>,
    loc: i32,
    class: TargetClass,
    method: Option<usize>,
    gap: Option<Gap>,
) -> Result<(), FactError> {
    match rocks.get_mut(&loc) {
        None => {
            rocks.insert(loc, RockEntry { class, method, gap });
        }
        Some(existing) if existing.class == class => {
            if existing.method != method {
                existing.method = None;
            }
        }
        Some(_) => return Err(invalid(format!("rock loc {loc} has two classes"))),
    }
    Ok(())
}
