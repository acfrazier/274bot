//! Gathering method admission: which methods a selected skill's resources
//! resolve to, and whether each method's facts are complete enough to gather.

use super::GathererSettings;
use crate::native::{ConfigError, StartError};
use api::game_data::SelectedGameData;
use api::gather_methods::{first_gap, GatherCatalog, GatherMethod, GatherSkill, GatherTarget};
use api::selected::{Knowledge, RequirementKind};
use std::sync::Arc;

const ACCEPTED_PRODUCT_GAPS: &[&str] = &["incidental-gem-roll"];

/// Resolved method indices and any setting error deferred until Start.
pub(in crate::gatherer) struct PreparedMethods {
    pub(in crate::gatherer) bits: u64,
    pub(in crate::gatherer) indices: Arc<[usize]>,
    pub(in crate::gatherer) resource_error: Option<ConfigError>,
}

/// Resolve every known option while retaining unknown setting values for the
/// final Start refusal. Profile edits are field-local, so an unknown resource
/// must not prevent an unrelated setting such as radius from being saved.
pub(in crate::gatherer) fn resolve_methods_for_prepare(
    settings: &GathererSettings,
    selected: &SelectedGameData,
    catalog: &GatherCatalog,
) -> Result<PreparedMethods, StartError> {
    let skill = settings.skill_kind().catalog();
    let skill_name = settings.skill_kind().stat_name();
    let mut indices = Vec::new();
    let mut resource_error = None;
    for resource in settings.resources_for(settings.skill_kind()) {
        let Some(option) = selected.gather_option(skill_name, resource) else {
            resource_error.get_or_insert_with(|| unknown_resource(settings, resource));
            continue;
        };
        if !option.selectable {
            return Err(StartError::Config(ConfigError::new(
                settings.resources_field(),
                "method-incomplete",
                option.gap.as_deref().unwrap_or("resource-not-selectable"),
            )));
        }
        for method_id in &option.methods {
            let method = catalog.method(method_id).map_err(StartError::Facts)?;
            admit_resource_method(settings, catalog, skill, resource, method, &mut indices)?;
        }
    }
    if indices.is_empty() && resource_error.is_none() {
        return Err(StartError::Config(ConfigError::new(
            settings.resources_field(),
            "required",
            "no method selected",
        )));
    }
    let bits = index_bits(&indices)?;
    Ok(PreparedMethods {
        bits,
        indices: Arc::from(indices),
        resource_error,
    })
}

/// The method-set bitmask over the catalog indices; a catalog index that does
/// not fit the mask is unavailable.
fn index_bits(indices: &[usize]) -> Result<u64, StartError> {
    if indices.iter().any(|index| *index >= u64::BITS as usize) {
        return Err(StartError::Unavailable(
            "gather catalog has more than 64 methods".into(),
        ));
    }
    Ok(indices
        .iter()
        .fold(0_u64, |bits, index| bits | (1_u64 << index)))
}

fn unknown_resource(settings: &GathererSettings, resource: &str) -> ConfigError {
    ConfigError::new(
        settings.resources_field(),
        "unknown-resource",
        format!("resource {resource} is not in the selected gathering family"),
    )
}

/// Admit one method a resource names and record its catalog index once.
fn admit_resource_method(
    settings: &GathererSettings,
    catalog: &GatherCatalog,
    skill: GatherSkill,
    resource: &str,
    method: &GatherMethod,
    indices: &mut Vec<usize>,
) -> Result<(), StartError> {
    if method.skill != skill {
        return Err(StartError::Config(ConfigError::new(
            settings.resources_field(),
            "unknown-resource",
            format!("resource {resource} resolved to another skill"),
        )));
    }
    admit_method(settings.resources_field(), method)?;
    let index = catalog
        .methods()
        .iter()
        .position(|candidate| std::ptr::eq(candidate, method))
        .ok_or_else(|| StartError::Unavailable("gather method index unavailable".into()))?;
    if !indices.contains(&index) {
        indices.push(index);
    }
    Ok(())
}

/// The quest Path owns stage gates; it does not own unknown tools, yields or
/// resource identity. Ordinary Gatherer admission still requires every gate.
pub(crate) fn method_requirements(
    method: &GatherMethod,
    quest_owned: bool,
) -> Option<&[api::selected::Requirement]> {
    match &method.requirements {
        Knowledge::Known(rows) => Some(rows),
        Knowledge::Partial { known, gaps }
            if quest_owned && gaps.iter().all(|gap| gap.code.as_ref() == "varp-gate") =>
        {
            Some(known)
        }
        _ => None,
    }
}

pub(crate) fn admit_method(field: &str, method: &GatherMethod) -> Result<(), StartError> {
    admit_method_with_quest_gates(field, method, false)
}

pub(crate) fn admit_quest_method(field: &str, method: &GatherMethod) -> Result<(), StartError> {
    admit_method_with_quest_gates(field, method, true)
}

fn admit_method_with_quest_gates(
    field: &str,
    method: &GatherMethod,
    quest_owned: bool,
) -> Result<(), StartError> {
    admit_targets(field, method)?;
    admit_requirements_and_supplies(field, method, quest_owned)?;
    admit_products(field, method)
}

/// A method is admitted only when at least one of its targets is complete.
fn admit_targets(field: &str, method: &GatherMethod) -> Result<(), StartError> {
    if target_admits_method(field, method)? {
        return Ok(());
    }
    let reason = first_gap(&method.targets).map_or_else(
        || "no-resource-target".to_owned(),
        |gap| gap.code.to_string(),
    );
    Err(StartError::Config(ConfigError::new(
        field,
        "method-incomplete",
        reason,
    )))
}

/// The first incomplete requirement, tool, consumable or spot gap refuses the method.
fn admit_requirements_and_supplies(
    field: &str,
    method: &GatherMethod,
    quest_owned: bool,
) -> Result<(), StartError> {
    let requirement_gap = if method_requirements(method, quest_owned).is_some() {
        None
    } else {
        first_gap(&method.requirements)
    };
    let missing = first_gap(&method.tools)
        .or_else(|| first_gap(&method.consumes))
        .or(requirement_gap)
        .or_else(|| first_gap(&method.spots));
    match missing {
        Some(gap) => Err(StartError::Config(ConfigError::new(
            field,
            "method-incomplete",
            gap.code.to_string(),
        ))),
        None => Ok(()),
    }
}

fn admit_products(field: &str, method: &GatherMethod) -> Result<(), StartError> {
    match &method.products {
        Knowledge::Known(_) => Ok(()),
        Knowledge::Partial { gaps, .. }
            if gaps
                .iter()
                .all(|gap| ACCEPTED_PRODUCT_GAPS.contains(&gap.code.as_ref())) =>
        {
            Ok(())
        }
        Knowledge::Partial { gaps, .. } => Err(StartError::Config(ConfigError::new(
            field,
            "method-incomplete",
            gaps.first()
                .map_or_else(|| "products-partial".into(), |gap| gap.code.to_string()),
        ))),
        Knowledge::Unknown(gap) => Err(StartError::Config(ConfigError::new(
            field,
            "method-incomplete",
            gap.code.to_string(),
        ))),
    }
}

/// Partial target coverage is useful when at least one target row has a
/// complete per-target fact. Incomplete rows are filtered during selection.
fn target_admits_method(field: &str, method: &GatherMethod) -> Result<bool, StartError> {
    let rows = match &method.targets {
        Knowledge::Known(rows) | Knowledge::Partial { known: rows, .. } => rows,
        Knowledge::Unknown(gap) => {
            return Err(StartError::Config(ConfigError::new(
                field,
                "method-incomplete",
                gap.code.to_string(),
            )))
        }
    };
    Ok(rows
        .iter()
        .any(|target: &GatherTarget| matches!(target.respawn, Knowledge::Known(_))))
}

/// A level requirement carried by the method's selected skill rows.
pub fn method_level(method: &GatherMethod, stat_index: i32) -> i32 {
    match &method.requirements {
        Knowledge::Known(requirements) => requirements
            .iter()
            .filter_map(|requirement| match requirement.kind {
                RequirementKind::Skill(minimum) if i32::from(minimum.skill) == stat_index => {
                    Some(i32::from(minimum.level))
                }
                _ => None,
            })
            .max()
            .unwrap_or(1),
        _ => i32::MAX,
    }
}

pub fn has_members_requirement(method: &GatherMethod) -> bool {
    matches!(&method.requirements, Knowledge::Known(rows) if rows.iter().any(|row| matches!(row.kind, RequirementKind::MembersWorld)))
}
