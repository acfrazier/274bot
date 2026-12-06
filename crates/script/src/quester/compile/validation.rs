//! Document validation: step cross ids, quest header rows, and nav coverage.

use super::types::CompileError;
use crate::quester::families;
use crate::quester::path::PathDocument;
use api::game_data::SelectedGameData;
use api::selected::FactKey;
use nav_planner::contract::ZoneTableView;

fn cross_id_error(
    document: &PathDocument,
    id: &str,
    owner: &str,
    step: Option<&FactKey>,
) -> CompileError {
    let mut error = CompileError::code("unknown-cross-id")
        .with_path(document.id.clone())
        .with_detail(format!(
            "{owner} references unknown navigation zone id {id:?}"
        ));
    error.step = step.cloned();
    error
}

fn is_route_cross_kind(kind: &str) -> bool {
    matches!(kind, "walk" | "combat" | "gather")
}

pub(super) fn nested_step_parts(
    value: &serde_json::Value,
) -> Option<(&str, &str, &serde_json::Value)> {
    let object = value.as_object()?;
    if object.keys().any(|key| {
        ![
            "id", "kind", "version", "args", "comment", "advances", "skip_if", "settle",
        ]
        .contains(&key.as_str())
    }) || !object.contains_key("skip_if")
        || !object.contains_key("settle")
        || object
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .is_none_or(|version| version > u64::from(u16::MAX))
        || object
            .get("comment")
            .is_some_and(|comment| !comment.is_null() && !comment.is_string())
        || object
            .get("advances")
            .is_some_and(|advances| !advances.is_null() && !advances.is_boolean())
    {
        return None;
    }
    Some((
        object.get("id")?.as_str()?,
        object.get("kind")?.as_str()?,
        object.get("args")?,
    ))
}

fn visit_nested_step_documents(
    value: &serde_json::Value,
    visit: &mut impl FnMut(&str, &str, &serde_json::Value) -> Result<(), CompileError>,
) -> Result<(), CompileError> {
    match value {
        serde_json::Value::Object(object) => {
            if let Some((id, kind, args)) = nested_step_parts(value) {
                visit(id, kind, args)?;
                visit_nested_step_documents(args, visit)?;
            } else {
                for value in object.values() {
                    visit_nested_step_documents(value, visit)?;
                }
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                visit_nested_step_documents(value, visit)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn validate_step_cross_array(
    document: &PathDocument,
    step_id: &FactKey,
    ids: &[serde_json::Value],
    zones: Option<ZoneTableView<'_>>,
) -> Result<(), CompileError> {
    if ids.iter().any(serde_json::Value::is_string) && zones.is_none() {
        let mut error = CompileError::code("cross-catalog-unavailable")
            .with_path(document.id.clone())
            .with_detail(format!(
                "the nav zone catalog is required to validate step {:?} cross ids",
                step_id.0
            ));
        error.step = Some(step_id.clone());
        return Err(error);
    }
    for id in ids.iter().filter_map(serde_json::Value::as_str) {
        if zones.is_some_and(|zones| zones.resolve(id).is_none()) {
            return Err(cross_id_error(
                document,
                id,
                &format!("step {:?}", step_id.0),
                Some(step_id),
            ));
        }
    }
    Ok(())
}

fn validate_route_step_cross(
    document: &PathDocument,
    step_id: &FactKey,
    args: &serde_json::Value,
    zones: Option<ZoneTableView<'_>>,
) -> Result<(), CompileError> {
    if let Some(ids) = args.get("cross").and_then(serde_json::Value::as_array) {
        validate_step_cross_array(document, step_id, ids, zones)?;
    }
    Ok(())
}

fn validate_step_cross(
    document: &PathDocument,
    step: &crate::quester::path::StepDocument,
    zones: Option<ZoneTableView<'_>>,
) -> Result<(), CompileError> {
    if is_route_cross_kind(&step.kind) {
        validate_route_step_cross(document, &step.id, &step.args, zones)?;
    }
    let mut validate_nested = |id: &str, kind: &str, args: &serde_json::Value| {
        if is_route_cross_kind(kind) {
            validate_route_step_cross(document, &FactKey::new(id), args, zones)?;
        }
        Ok(())
    };
    visit_nested_step_documents(&step.args, &mut validate_nested)
}

fn has_duplicate_cross(sequence: &crate::quester::path::SequenceDocument) -> bool {
    for (index, zone) in sequence.cross.iter().enumerate() {
        if sequence.cross[..index]
            .iter()
            .any(|previous| previous.id == zone.id)
        {
            return true;
        }
    }
    false
}

fn validate_sequence_crosses(
    document: &PathDocument,
    sequence: &crate::quester::path::SequenceDocument,
    zones: Option<ZoneTableView<'_>>,
) -> Result<(), CompileError> {
    if has_duplicate_cross(sequence) {
        return Err(CompileError::code("duplicate-cross-id")
            .with_path(document.id.clone())
            .with_detail(format!("stage {:?} repeats a cross id", sequence.stage.0)));
    }
    for zone in &sequence.cross {
        if zone.id.trim().is_empty() {
            return Err(CompileError::code("empty-cross-id")
                .with_path(document.id.clone())
                .with_detail(format!(
                    "stage {:?} has an empty cross id",
                    sequence.stage.0
                )));
        }
        if zone.name.trim().is_empty() || zone.reason.trim().is_empty() {
            return Err(CompileError::code("empty-cross-guide-text")
                .with_path(document.id.clone())
                .with_detail(format!(
                    "stage {:?} cross id {:?} needs non-empty name and reason",
                    sequence.stage.0, zone.id
                )));
        }
        if zones.is_some_and(|zones| zones.resolve(&zone.id).is_none()) {
            return Err(cross_id_error(
                document,
                &zone.id,
                &format!("stage {:?}", sequence.stage.0),
                None,
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_cross_ids(
    document: &PathDocument,
    header: &crate::quester::path::QuestHeaderDocument,
    role: &crate::quester::path::PathRoleDocument,
    zones: Option<ZoneTableView<'_>>,
) -> Result<(), CompileError> {
    if role
        .sequences
        .iter()
        .any(|sequence| !sequence.cross.is_empty())
        && zones.is_none()
    {
        return Err(CompileError::code("cross-catalog-unavailable")
            .with_path(document.id.clone())
            .with_detail("the nav zone catalog is required to validate stage cross ids"));
    }
    for sequence in &role.sequences {
        validate_sequence_crosses(document, sequence, zones)?;
    }
    for step in header
        .acquire
        .values()
        .flatten()
        .chain(role.prelude.iter())
        .chain(role.progress_reader.iter())
    {
        validate_step_cross(document, step, zones)?;
    }
    for sequence in &role.sequences {
        for step in &sequence.steps {
            validate_step_cross(document, step, zones)?;
        }
    }
    Ok(())
}
fn resolve_item_key(selected: &SelectedGameData, alias: &str) -> Result<(), CompileError> {
    selected
        .item_by_alias(alias)
        .ok_or_else(|| CompileError::code("unresolved-obj").with_detail(alias))?;
    Ok(())
}

pub(super) fn validate_header(
    header: &crate::quester::path::QuestHeaderDocument,
    selected: &SelectedGameData,
) -> Result<(), CompileError> {
    for item in &header.items {
        resolve_item_key(selected, &item.obj)?;
        if item.qty == 0 {
            return Err(CompileError::code("invalid-quantity"));
        }
        if let Some(recipe) = &item.acquire {
            if !header.acquire.contains_key(recipe) {
                return Err(CompileError::code("unresolved-recipe"));
            }
        }
    }
    for tool in &header.tools {
        resolve_item_key(
            selected,
            tool.strip_prefix("obj:")
                .ok_or_else(|| CompileError::code("invalid-tool"))?,
        )?;
    }
    match &header.bank {
        crate::quester::path::QuestBankDocument::Nearest(_) => {}
        crate::quester::path::QuestBankDocument::Tile { tile, source, .. } => {
            families::validate_tile(*tile, source)?;
        }
    }
    for area in header.areas.values() {
        if area.boxes.is_empty() {
            return Err(CompileError::code("invalid-area"));
        }
        for &[x1, z1, x2, z2, level] in &area.boxes {
            families::validate_tile([x1, z1, level], &area.source)?;
            families::validate_tile([x2, z2, level], &area.source)?;
            if x1 > x2 || z1 > z2 {
                return Err(CompileError::code("invalid-area"));
            }
        }
    }
    Ok(())
}

fn walk_nav_value(value: &serde_json::Value) -> Result<(), CompileError> {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(tile) = map.get("tile").and_then(serde_json::Value::as_array) {
                if tile.len() == 3 {
                    let x = tile[0].as_i64().and_then(|x| i32::try_from(x).ok());
                    let z = tile[1].as_i64().and_then(|z| i32::try_from(z).ok());
                    if !x
                        .zip(z)
                        .is_some_and(|(x, z)| crate::quester::nav_coverage::covered_289(x, z))
                    {
                        return Err(CompileError::code("nav-tile-uncovered"));
                    }
                }
            }
            for child in map.values() {
                walk_nav_value(child)?;
            }
        }
        serde_json::Value::Array(rows) => {
            for row in rows {
                walk_nav_value(row)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn role_nav_steps<'a>(
    role: &'a crate::quester::path::PathRoleDocument,
) -> impl Iterator<Item = &'a crate::quester::path::StepDocument> + 'a {
    role.prelude
        .iter()
        .chain(role.sequences.iter().flat_map(|seq| &seq.steps))
}

pub(super) fn validate_nav_coverage(document: &PathDocument) -> Result<(), CompileError> {
    let header = document
        .quest
        .as_ref()
        .ok_or_else(|| CompileError::code("missing-quest-header"))?;
    if let crate::quester::path::QuestBankDocument::Tile { tile, .. } = &header.bank {
        if !crate::quester::nav_coverage::covered_289(tile[0], tile[1]) {
            return Err(CompileError::code("nav-tile-uncovered"));
        }
    }
    for area in header.areas.values() {
        for row in &area.boxes {
            if !crate::quester::nav_coverage::covered_289(row[0], row[1])
                || !crate::quester::nav_coverage::covered_289(row[2], row[3])
            {
                return Err(CompileError::code("nav-tile-uncovered"));
            }
        }
    }
    for step in header
        .acquire
        .values()
        .flatten()
        .chain(document.roles.iter().flat_map(role_nav_steps))
    {
        walk_nav_value(&step.args)?;
    }
    Ok(())
}
