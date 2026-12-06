use std::collections::BTreeMap;

use api::snapshot::ItemContainer;
use toml_edit::{Item, TableLike};

use super::super::super::fixtures;
use super::model::{Confirmation, PackOperation, ParamKind, Precondition, Scope, StateMatchSpec};
use super::template::parse_template;
use super::toml::{ensure_fields, integer_field, required_item, string_field};
use super::validate::{validate_operation_name, validate_parameter_name, validate_tile};
use super::NameTable;

pub(super) fn insert_operation(
    operations: &mut BTreeMap<String, PackOperation>,
    table: &dyn TableLike,
) -> Result<(), String> {
    let operation = parse_operation(table)?;
    let name = operation.name.clone();
    if operations.insert(name.clone(), operation).is_some() {
        return Err(format!("seed pack operation name {name:?} is duplicated"));
    }
    Ok(())
}

fn parse_operation(table: &dyn TableLike) -> Result<PackOperation, String> {
    let context = "seed pack operation";
    ensure_fields(
        table,
        &[
            "name",
            "template",
            "params",
            "effects",
            "precondition",
            "scope",
            "confirm",
        ],
        &[
            "name",
            "template",
            "effects",
            "precondition",
            "scope",
            "confirm",
        ],
        context,
    )?;
    let name = string_field(table, "name", context)?.to_owned();
    validate_operation_name(&name)?;
    let template = string_field(table, "template", context)?.to_owned();
    let params = table
        .get("params")
        .map(parse_params)
        .transpose()?
        .unwrap_or_default();
    let effects_item = required_item(table, "effects", context)?;
    let effects_array = effects_item
        .as_array()
        .ok_or("seed pack operation effects must be a text array")?;
    if effects_array.is_empty() {
        return Err(format!(
            "seed pack operation {name:?} has no declared effects"
        ));
    }
    let effects = parse_effects(effects_array, &name)?;
    let precondition = parse_precondition(string_field(table, "precondition", context)?)?;
    let scope = parse_scope(string_field(table, "scope", context)?)?;
    let confirmation = parse_confirmation(required_item(table, "confirm", context)?)?;
    let compiled_template = parse_template(&template, &params)?;
    Ok(PackOperation {
        name,
        template,
        compiled_template,
        params,
        effects,
        precondition,
        scope,
        confirmation,
    })
}

fn parse_effects(effects_array: &toml_edit::Array, name: &str) -> Result<Vec<String>, String> {
    let mut effects = Vec::with_capacity(effects_array.len());
    for effect in effects_array.iter() {
        let effect = effect
            .as_str()
            .ok_or("seed pack operation effects must contain only text")?;
        if effect.is_empty() || effect.bytes().any(|byte| byte.is_ascii_control()) {
            return Err(format!(
                "seed pack operation {name:?} has an empty or invalid effect"
            ));
        }
        effects.push(effect.to_owned());
    }
    Ok(effects)
}

fn parse_precondition(value: &str) -> Result<Precondition, String> {
    match value {
        "none" => Ok(Precondition::None),
        "fixture-idle" => Ok(Precondition::FixtureIdle),
        value => Err(format!("unknown seed pack precondition {value:?}")),
    }
}

fn parse_scope(value: &str) -> Result<Scope, String> {
    match value {
        "own-account" => Ok(Scope::OwnAccount),
        "world" => Ok(Scope::World),
        value => Err(format!("unknown seed pack scope {value:?}")),
    }
}

fn parse_params(item: &Item) -> Result<BTreeMap<String, ParamKind>, String> {
    let table = item
        .as_table_like()
        .ok_or("seed pack params must be a table")?;
    let mut params = BTreeMap::new();
    for (key, value) in table.iter() {
        let name = key;
        validate_parameter_name(name)?;
        let context = format!("seed pack parameter {name:?}");
        let definition = value
            .as_table_like()
            .ok_or_else(|| format!("{context} must be a table"))?;
        let kind = string_field(definition, "kind", &context)?;
        let parsed = match kind {
            "name" => {
                ensure_fields(definition, &["kind", "table"], &["kind", "table"], &context)?;
                ParamKind::Name(parse_name_table(
                    string_field(definition, "table", &context)?,
                    &context,
                )?)
            }
            "int" => {
                ensure_fields(
                    definition,
                    &["kind", "min", "max"],
                    &["kind", "min", "max"],
                    &context,
                )?;
                let min = integer_field(definition, "min", &context)?;
                let max = integer_field(definition, "max", &context)?;
                if min > max {
                    return Err(format!("{context} has min greater than max"));
                }
                ParamKind::Int { min, max }
            }
            "skill" => {
                ensure_fields(definition, &["kind"], &["kind"], &context)?;
                ParamKind::Skill
            }
            "tile" => {
                ensure_fields(definition, &["kind"], &["kind"], &context)?;
                ParamKind::Tile
            }
            value => return Err(format!("{context} has unknown kind {value:?}")),
        };
        params.insert(name.to_owned(), parsed);
    }
    Ok(params)
}

fn parse_name_table(value: &str, context: &str) -> Result<NameTable, String> {
    match value {
        "item" => Ok(NameTable::Item),
        "varp" => Ok(NameTable::Varp),
        "varbit" => Ok(NameTable::Varbit),
        "skill" => Ok(NameTable::Skill),
        "npc" => Ok(NameTable::Npc),
        "loc" => Ok(NameTable::Loc),
        _ => Err(format!("{context} declares unknown name table {value:?}")),
    }
}

fn parse_confirmation(item: &Item) -> Result<Confirmation, String> {
    if let Some(value) = item.as_str() {
        return if value == "none" {
            Ok(Confirmation {
                reply: None,
                state: Vec::new(),
            })
        } else {
            Err("seed pack confirmation string must be `none`".into())
        };
    }
    let spec = item
        .as_table_like()
        .ok_or("seed pack confirmation must be `none` or a table")?;
    ensure_fields(spec, &["reply", "state"], &[], "seed pack confirmation")?;
    let reply = spec.get("reply").map(parse_reply).transpose()?;
    let state = spec
        .get("state")
        .map(parse_state_matches)
        .transpose()?
        .unwrap_or_default();
    if reply.is_none() && state.is_empty() {
        return Err("seed pack confirmation needs a reply or at least one state match".into());
    }
    Ok(Confirmation { reply, state })
}

fn parse_reply(item: &Item) -> Result<String, String> {
    let table = item
        .as_table_like()
        .ok_or("seed pack reply confirmation must be a table")?;
    ensure_fields(table, &["exact"], &["exact"], "seed pack reply")?;
    let exact = string_field(table, "exact", "seed pack reply")?;
    if exact.is_empty() || exact.bytes().any(|byte| byte.is_ascii_control()) {
        return Err("seed pack exact reply must be non-empty text without controls".into());
    }
    Ok(exact.to_owned())
}

fn parse_state_matches(item: &Item) -> Result<Vec<StateMatchSpec>, String> {
    let array = item
        .as_array()
        .ok_or("seed pack state confirmation must be an array")?;
    let mut matches = Vec::with_capacity(array.len());
    for value in array.iter() {
        let table = value
            .as_inline_table()
            .ok_or("seed pack state entries must be typed inline tables")?;
        matches.push(parse_state_match(table)?);
    }
    Ok(matches)
}

fn parse_state_match(table: &dyn TableLike) -> Result<StateMatchSpec, String> {
    let kind = string_field(table, "kind", "seed pack state match")?;
    match kind {
        "item_count" => parse_item_count_match(table),
        "stat" => parse_stat_match(table),
        "tile" => parse_tile_match(table),
        "var" => parse_var_match(table),
        value => Err(format!("unknown seed pack state match kind {value:?}")),
    }
}

fn parse_item_count_match(table: &dyn TableLike) -> Result<StateMatchSpec, String> {
    ensure_fields(
        table,
        &["kind", "item", "container", "count"],
        &["kind", "item", "container", "count"],
        "seed pack item-count match",
    )?;
    let item = string_field(table, "item", "seed pack item-count match")?.to_owned();
    fixtures::validate_name(&item, "item")?;
    let container = match string_field(table, "container", "seed pack item-count match")? {
        "carried" => ItemContainer::Inventory,
        "worn" => ItemContainer::Equipment,
        value => return Err(format!("unknown seed pack item container {value:?}")),
    };
    let count = integer_field(table, "count", "seed pack item-count match")?;
    if count < 0 {
        return Err("seed pack item count cannot be negative".into());
    }
    Ok(StateMatchSpec::ItemCount {
        item,
        container,
        count,
    })
}

fn parse_stat_match(table: &dyn TableLike) -> Result<StateMatchSpec, String> {
    ensure_fields(
        table,
        &["kind", "skill", "base", "effective", "xp"],
        &["kind", "skill", "base", "effective", "xp"],
        "seed pack stat match",
    )?;
    let skill = string_field(table, "skill", "seed pack stat match")?.to_owned();
    fixtures::validate_name(&skill, "skill")?;
    let base = integer_field(table, "base", "seed pack stat match")?;
    let effective = integer_field(table, "effective", "seed pack stat match")?;
    let xp = integer_field(table, "xp", "seed pack stat match")?;
    if xp < 0 {
        return Err("seed pack stat XP cannot be negative".into());
    }
    Ok(StateMatchSpec::Stat {
        skill,
        base,
        effective,
        xp,
    })
}

fn parse_tile_match(table: &dyn TableLike) -> Result<StateMatchSpec, String> {
    ensure_fields(
        table,
        &["kind", "x", "z", "level"],
        &["kind", "x", "z", "level"],
        "seed pack tile match",
    )?;
    let x = integer_field(table, "x", "seed pack tile match")?;
    let z = integer_field(table, "z", "seed pack tile match")?;
    let level = integer_field(table, "level", "seed pack tile match")?;
    validate_tile(x, z, level)?;
    Ok(StateMatchSpec::Tile { x, z, level })
}

fn parse_var_match(table: &dyn TableLike) -> Result<StateMatchSpec, String> {
    ensure_fields(
        table,
        &["kind", "name", "value"],
        &["kind", "name", "value"],
        "seed pack var match",
    )?;
    let name = string_field(table, "name", "seed pack var match")?.to_owned();
    fixtures::validate_name(&name, "varp")?;
    let value = integer_field(table, "value", "seed pack var match")?;
    Ok(StateMatchSpec::Var { name, value })
}
