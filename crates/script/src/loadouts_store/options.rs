//! Setting option lists: the combo values and identity labels a setting resolves to.

use super::*;

/// Combo values and identity labels in the same order. Labels fall back to
/// values when the source does not supply a distinct identity string.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedSettingOptions {
    pub values: Vec<String>,
    pub labels: Vec<String>,
}

impl ResolvedSettingOptions {
    fn from_values(values: Vec<String>) -> Self {
        let labels = values.clone();
        Self { values, labels }
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn label_for<'a>(&'a self, value: &'a str) -> &'a str {
        self.values
            .iter()
            .position(|v| v == value)
            .and_then(|i| self.labels.get(i))
            .map(String::as_str)
            .unwrap_or(value)
    }
}

/// Combo options for a setting: inline `options` win; `optionsFrom: 'loadouts'`
/// pulls names from the store; high-alchemy item specs and generated food
/// options resolve from borrowed selected facts without mutating the schema.
/// Recognized imported catalog tables are a last-resort host metadata lookup.
/// W1c equipment idents resolve from borrowed `equipment_names` facts; `AXES`
/// / `DROP_DB` stay empty. `gather:<skill>` resolves from the selected
/// `gather_resources` slice; named banks, bank locations and cook locations use
/// their typed API catalogues. `gatherer-teleports` combines a literal `Off` with available selected spell facts.
pub fn resolve_setting_options(
    def: &crate::card::SettingDef,
    loadouts: &LoadoutsStore,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<Vec<String>, api::selected::FactError> {
    Ok(resolve_setting_options_with_labels(def, loadouts, game_data)?.values)
}

/// Like [`resolve_setting_options`], with parallel identity labels for UI.
pub fn resolve_setting_options_with_labels(
    def: &crate::card::SettingDef,
    loadouts: &LoadoutsStore,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<ResolvedSettingOptions, api::selected::FactError> {
    if is_inline_setting(def) {
        return Ok(inline_setting_options(def));
    }
    if def.options_from.as_deref() == Some("loadouts") {
        return Ok(ResolvedSettingOptions::from_values(loadouts.names()));
    }
    if let Some(spec) = def.item_option_spec.as_ref() {
        return Ok(resolve_item_option_spec(spec, game_data));
    }
    match def.options_from.as_deref() {
        Some(from) => resolve_options_from(def, from, game_data),
        None => Ok(ResolvedSettingOptions::default()),
    }
}

/// Whether a setting's inline `options` are its whole list. A mixed equipment
/// list (`Other` after equipment families) and the named sources add to them.
fn is_inline_setting(def: &crate::card::SettingDef) -> bool {
    let mixed_equipment_options = def.options.last().is_some_and(|s| s == "Other")
        && def
            .options_from
            .as_deref()
            .is_some_and(is_equipment_family_list);
    !def.options.is_empty()
        && !mixed_equipment_options
        && !matches!(
            def.options_from.as_deref(),
            Some("named-banks" | "gatherer-teleports")
        )
}

/// Whether every comma-separated ident of `from` is a W1c equipment family.
fn is_equipment_family_list(from: &str) -> bool {
    from.split(',')
        .all(|ident| crate::card::w1c_equipment_option_families(ident).is_some())
}

/// The options an `optionsFrom` source names: the static sources first, then
/// the named bank and catalog sources, which can fail to read.
fn resolve_options_from(
    def: &crate::card::SettingDef,
    from: &str,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Result<ResolvedSettingOptions, api::selected::FactError> {
    match resolve_static_source(def, from, game_data) {
        Some(resolved) => Ok(resolved),
        None => Ok(resolve_catalog_source(def, from)?.unwrap_or_default()),
    }
}

/// The options of a source read from borrowed selected facts or the
/// revision's own tables; `None` for a source that needs a catalogue.
fn resolve_static_source(
    def: &crate::card::SettingDef,
    from: &str,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Option<ResolvedSettingOptions> {
    match from {
        _ if is_equipment_family_list(from) => {
            Some(equipment_families_with_literals(def, from, game_data))
        }
        "FOOD_OPTIONS" => Some(resolve_food_options(game_data)),
        "gatherer-food" => Some(resolve_gatherer_food_options(game_data)),
        _ if crate::card::is_revision_fact_option_ident(from) => {
            Some(resolve_w1c_equipment_options(from, game_data))
        }
        // Site eligibility depends on the settings bag, owned by frontend-core.
        "gather:sites" => Some(ResolvedSettingOptions::default()),
        _ => match from.strip_prefix("gather:") {
            Some(skill) => Some(resolve_gather_options(skill, game_data)),
            None if from == "gatherer-teleports" => Some(gatherer_teleport_options(def, game_data)),
            None => None,
        },
    }
}

/// The options of the sources that read a bank catalogue or a host table.
fn resolve_catalog_source(
    def: &crate::card::SettingDef,
    from: &str,
) -> Result<Option<ResolvedSettingOptions>, api::selected::FactError> {
    if from == "named-banks" {
        let mut values = def.options.clone();
        values.extend(
            api::named_banks::bank_catalog()?
                .iter()
                .map(|bank| bank.name.to_owned()),
        );
        return Ok(Some(ResolvedSettingOptions::from_values(values)));
    }
    Ok(crate::card::catalog_option_table(from)?
        .map(|table| ResolvedSettingOptions::from_values(table.to_vec())))
}

/// The W1c equipment families a setting names, then its inline literals.
fn equipment_families_with_literals(
    def: &crate::card::SettingDef,
    from: &str,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let mut resolved = ResolvedSettingOptions::default();
    for family in from.split(',') {
        let part = resolve_w1c_equipment_options(family, game_data);
        resolved.values.extend(part.values);
        resolved.labels.extend(part.labels);
    }
    for literal in &def.options {
        resolved.values.push(literal.clone());
        resolved.labels.push(literal.clone());
    }
    resolved
}

/// The gatherer teleport options: the inline literals, then each available
/// selected teleport spell not already listed.
fn gatherer_teleport_options(
    def: &crate::card::SettingDef,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let mut values = def.options.clone();
    if let Some(data) = game_data {
        for spell in data.teleports().iter().filter(|spell| spell.available()) {
            if !values
                .iter()
                .any(|value| value.eq_ignore_ascii_case(&spell.name))
            {
                values.push(spell.name.clone());
            }
        }
    }
    ResolvedSettingOptions::from_values(values)
}

fn inline_setting_options(def: &crate::card::SettingDef) -> ResolvedSettingOptions {
    ResolvedSettingOptions {
        values: def.options.clone(),
        labels: if def.option_labels.len() == def.options.len() {
            def.option_labels.clone()
        } else {
            def.options.clone()
        },
    }
}

fn equipment_row_is_selectable(row: &api::game_data::EquipmentNameEntry) -> bool {
    row.disposition == "resolved"
        && row.id.is_some()
        && row
            .alias
            .as_ref()
            .is_some_and(|alias| !alias.trim().is_empty())
}
fn resolve_food_options(
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let Some(data) = game_data else {
        return ResolvedSettingOptions::default();
    };
    ResolvedSettingOptions::from_values(
        data.fixed_food_options_best_first()
            .into_iter()
            .map(str::to_string)
            .collect(),
    )
}
fn resolve_gatherer_food_options(
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let Some(data) = game_data else {
        return ResolvedSettingOptions::default();
    };
    let mut values = vec![String::new()];
    let mut labels = vec!["None".to_string()];
    for name in data.fixed_food_options_best_first() {
        if !values.iter().any(|value| value.eq_ignore_ascii_case(name)) {
            values.push(name.to_string());
            labels.push(name.to_string());
        }
    }
    ResolvedSettingOptions { values, labels }
}

fn resolve_w1c_equipment_options(
    ident: &str,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let Some(families) = crate::card::w1c_equipment_option_families(ident) else {
        return ResolvedSettingOptions::default();
    };
    let Some(data) = game_data else {
        return ResolvedSettingOptions::default();
    };
    let Some(facts) = data.equipment_names() else {
        return ResolvedSettingOptions::default();
    };
    let mut values = Vec::new();
    let mut labels = Vec::new();
    for family in families {
        let Some(rows) = facts.family(family) else {
            continue;
        };
        for row in rows {
            if !equipment_row_is_selectable(row) {
                continue;
            }
            let key = row.requested_name.clone();
            let label = row
                .selected_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(&key)
                .to_string();
            values.push(key);
            labels.push(label);
        }
    }
    ResolvedSettingOptions { values, labels }
}

/// Pinned gather options for one skill (`gather:<skill>`): values are the
/// selectable keys (resource keys for woodcutting/mining, grouped keys for
/// fishing) in generator order with parallel display labels. Refused rows stay
/// visible with their admission gap code; Start refuses them. Empty without
/// borrowed selected facts.
fn resolve_gather_options(
    skill: &str,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let Some(data) = game_data else {
        return ResolvedSettingOptions::default();
    };
    let mut values = Vec::new();
    let mut labels = Vec::new();
    for row in data.gather_resources_for(skill) {
        values.push(row.key.clone());
        if row.selectable {
            labels.push(row.label.clone());
        } else if let Some(gap) = row.gap.as_deref() {
            labels.push(format!("{} ({gap})", row.label));
        } else {
            labels.push(row.label.clone());
        }
    }
    ResolvedSettingOptions { values, labels }
}

fn resolve_item_option_spec(
    spec: &crate::card::ItemOptionSpec,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> ResolvedSettingOptions {
    let mut values = spec.prefix.clone();
    let mut labels = spec.prefix.clone();
    let Some(data) = game_data else {
        return ResolvedSettingOptions { values, labels };
    };
    struct Row {
        key: String,
        label: String,
        alch: i32,
    }
    let mut rows = Vec::new();
    for candidate in &spec.candidates {
        let Some(item) = data.item_by_alias(&candidate.key) else {
            continue;
        };
        let Some(name) = item.name.as_deref().filter(|n| !n.is_empty()) else {
            continue;
        };
        let label = candidate
            .label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(name)
            .to_string();
        let alch = (f64::from(item.cost) * 0.6).floor() as i32;
        rows.push(Row {
            key: candidate.key.clone(),
            label,
            alch,
        });
    }
    if spec.sort_keys_by_label {
        rows.sort_by(|a, b| a.label.cmp(&b.label).then(a.key.cmp(&b.key)));
    } else {
        rows.sort_by(|a, b| b.alch.cmp(&a.alch).then(a.label.cmp(&b.label)));
    }
    for row in rows {
        values.push(row.key);
        labels.push(row.label);
    }
    ResolvedSettingOptions { values, labels }
}
