use crate::scripts::{Loadouts, OptionsSource, ParamType, SettingView};
use serde_json::Value;

use super::options::ParameterOptions;

fn move_unselectable_to_preserved(
    options: &mut ParameterOptions,
    mut is_selectable: impl FnMut(&str) -> bool,
) {
    let mut end = options.selectable().len();
    let initial = end;
    let mut index = 0;
    while index < end {
        if is_selectable(&options.values[index]) {
            index += 1;
        } else {
            let value = options.values.remove(index);
            let label = options.labels.remove(index);
            options.values.push(value);
            options.labels.push(label);
            end -= 1;
        }
    }
    options.preserved += initial - end;
}

/// Resolve a schema row once for both front ends. Released Paths use the
/// current immutable registry snapshot, so renderers never scan the folder.
pub fn resolve_parameter_options(
    def: SettingView<'_>,
    bag: &serde_json::Map<String, Value>,
    loadouts: &Loadouts,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<ParameterOptions, api::selected::FactError> {
    let def = def.def();
    resolve_parameter_options_inner(def, bag, loadouts.store(), game_data)
}

fn resolve_parameter_options_inner(
    def: &script::SettingDef,
    bag: &serde_json::Map<String, Value>,
    loadouts: &script::LoadoutsStore,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<ParameterOptions, api::selected::FactError> {
    let source = SettingView::new(def).options_source();
    let gather = match source {
        Some(OptionsSource::ReleasedPaths | OptionsSource::ReleasedPathOrder) => {
            return Ok(resolve_bundled_v2_options(def, bag));
        }
        Some(
            OptionsSource::GatherSites
            | OptionsSource::GatherResources(_)
            | OptionsSource::GathererFood,
        ) => true,
        Some(
            OptionsSource::Loadouts
            | OptionsSource::NamedBanks
            | OptionsSource::GathererTeleports
            | OptionsSource::Catalog(_),
        )
        | None => false,
    };

    let base = script::resolve_setting_options_with_labels(def, loadouts, game_data)?;
    let mut options = ParameterOptions {
        values: base.values,
        labels: base.labels,
        ..ParameterOptions::default()
    };
    if options.labels.len() != options.values.len() {
        options.labels.clone_from(&options.values);
    }
    options.case_insensitive = gather;
    if source == Some(OptionsSource::GatherSites) {
        if let Some(data) = game_data {
            resolve_gather_site_options(def, bag, data, &mut options);
        } else {
            preserve_unknown_values(def, bag, &mut options);
        }
        return Ok(options);
    }

    if let (Some(OptionsSource::GatherResources(skill)), Some(data)) = (source, game_data) {
        move_unselectable_to_preserved(&mut options, |value| gather_selectable(data, skill, value));
        gather_aliases(&mut options, data, skill);
    }

    if gather {
        preserve_unknown_values(def, bag, &mut options);
    }
    Ok(options)
}

fn resolve_bundled_v2_options(
    def: &script::SettingDef,
    bag: &serde_json::Map<String, Value>,
) -> ParameterOptions {
    let mut options = ParameterOptions::default();
    for (id, label) in script::quester_v2::registry::bundled_quest_list() {
        options.values.push(id);
        options.labels.push(label);
    }
    preserve_unknown_values(def, bag, &mut options);
    options
}

fn resolve_gather_site_options(
    def: &script::SettingDef,
    bag: &serde_json::Map<String, Value>,
    data: &api::game_data::SelectedGameData,
    options: &mut ParameterOptions,
) {
    let schema = script::gatherer::settings::schema();
    let skill = gather_skill(bag, schema);
    let (resource_skill, resource_field) = gather_resource_fields(&skill);
    if let (Some(resource_skill), Some(resource_field)) = (resource_skill, resource_field) {
        let selected_keys =
            selected_resource_keys(schema, bag, data, resource_skill, resource_field);
        for site in data.gather_sites_for(resource_skill) {
            if site
                .keys
                .iter()
                .any(|key| selected_keys.contains(&key.key.as_str()))
            {
                options.values.push(site.id.clone());
                options.labels.push(site.label.clone());
            }
        }
    }
    for value in setting_values(def, bag) {
        if value.is_empty()
            || options
                .selectable()
                .iter()
                .any(|candidate| options.matches_option(&value, candidate))
        {
            continue;
        }
        let label = gather_site_label(data, resource_skill, &skill, &value);
        options.values.push(value);
        options.labels.push(label);
        options.preserved += 1;
    }
}

fn gather_skill(bag: &serde_json::Map<String, Value>, schema: &[script::SettingDef]) -> String {
    if let Some(skill) = bag.get("skill").and_then(Value::as_str) {
        return skill.to_owned();
    }
    if let Some(field) = schema.iter().find(|field| field.id == "skill") {
        if let Some(default) = field.default.as_deref() {
            return default.to_owned();
        }
    }
    "Woodcutting".to_owned()
}

fn gather_resource_fields(skill: &str) -> (Option<&'static str>, Option<&'static str>) {
    if skill.eq_ignore_ascii_case("woodcutting") {
        (Some("woodcutting"), Some("woodcuttingResources"))
    } else if skill.eq_ignore_ascii_case("mining") {
        (Some("mining"), Some("miningResources"))
    } else if skill.eq_ignore_ascii_case("fishing") {
        (Some("fishing"), Some("fishingMethod"))
    } else {
        (None, None)
    }
}

fn selected_resource_keys<'a>(
    schema: &[script::SettingDef],
    bag: &serde_json::Map<String, Value>,
    data: &'a api::game_data::SelectedGameData,
    resource_skill: &str,
    resource_field: &str,
) -> Vec<&'a str> {
    let mut selected_keys = Vec::new();
    let Some(resource_def) = schema.iter().find(|field| field.id == resource_field) else {
        return selected_keys;
    };
    for value in setting_values(resource_def, bag) {
        if let Some(option) = data.gather_option(resource_skill, &value) {
            if option.selectable && !selected_keys.contains(&option.key.as_str()) {
                selected_keys.push(option.key.as_str());
            }
        }
    }
    selected_keys
}

fn gather_site_label(
    data: &api::game_data::SelectedGameData,
    resource_skill: Option<&str>,
    skill: &str,
    value: &str,
) -> String {
    if let Some(site) = resource_skill.and_then(|rs| data.gather_site(rs, value)) {
        return format!("{} — not for the selected resources", site.label);
    }
    if let Some(site) = data
        .gather_sites()
        .iter()
        .find(|site| site.id.eq_ignore_ascii_case(value))
    {
        return format!("{} — not a {skill} site", site.label);
    }
    format!("Unknown: {value}")
}

fn preserve_unknown_values(
    def: &script::SettingDef,
    bag: &serde_json::Map<String, Value>,
    options: &mut ParameterOptions,
) {
    for value in setting_values(def, bag) {
        if value.is_empty() {
            continue;
        }
        let resolved = options.canonical_option(&value);
        if !options.values.iter().any(|option| option == resolved) {
            options.values.push(value.clone());
            options.labels.push(format!("Unknown: {value}"));
            options.preserved += 1;
        }
    }
}

fn setting_values(def: &script::SettingDef, bag: &serde_json::Map<String, Value>) -> Vec<String> {
    let value = bag.get(&def.id).cloned().or_else(|| default_value(def));
    let Some(value) = value else {
        return Vec::new();
    };
    match SettingView::new(def).param_type() {
        ParamType::String => value
            .as_str()
            .map(|value| vec![value.to_owned()])
            .unwrap_or_default(),
        ParamType::StringArray => {
            let value = script::coerce_setting_value("string[]", &value);
            value
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        }
        ParamType::Boolean
        | ParamType::Number
        | ParamType::Tile
        | ParamType::List
        | ParamType::Invalid(_) => Vec::new(),
    }
}

fn gather_selectable(data: &api::game_data::SelectedGameData, skill: &str, value: &str) -> bool {
    data.gather_option(skill, value)
        .is_none_or(|row| row.selectable)
}

fn gather_aliases(
    options: &mut ParameterOptions,
    data: &api::game_data::SelectedGameData,
    skill: &str,
) {
    for row in data.gather_resources_for(skill) {
        for alias in &row.aliases {
            if !alias.eq_ignore_ascii_case(&row.key) {
                options.aliases.push((alias.clone(), row.key.clone()));
            }
        }
    }
}

fn default_value(def: &script::SettingDef) -> Option<Value> {
    let default = def.default.as_deref()?;
    Some(serde_json::from_str(default).unwrap_or_else(|_| Value::String(default.to_owned())))
}
