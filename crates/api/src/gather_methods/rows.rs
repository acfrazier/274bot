//! JSON row builders for the gathering query adapters: one row shape per
//! catalog cell, kept apart from the query entry points in the parent module.

use super::{cell, class_name, id_row, kind_and_id, respawn_json, span_text};
use crate::selected::{EntityId, ItemAmount, Requirement, RequirementKind};
use serde_json::{json, Value};

use super::{GatherCatalog, GatherTarget, GatherYield, TargetClass, ToolUse};

pub(super) fn target_ids(
    catalog: &GatherCatalog,
    targets: &[GatherTarget],
    class: TargetClass,
    kind: Option<&str>,
) -> Vec<Value> {
    targets
        .iter()
        .filter(|target| target_matches(target, class, kind))
        .map(|target| id_row(catalog, target.entity))
        .collect()
}

fn target_matches(target: &GatherTarget, class: TargetClass, kind: Option<&str>) -> bool {
    target.class == class && kind.is_none_or(|kind| kind_and_id(target.entity).0 == kind)
}

pub(super) fn target_rows_json(catalog: &GatherCatalog, rows: &[GatherTarget]) -> Value {
    Value::Array(
        rows.iter()
            .map(|target| {
                let (kind, id) = kind_and_id(target.entity);
                json!({
                    "kind": kind,
                    "id": id,
                    "alias": catalog.alias(target.entity),
                    "op": target.op,
                    "class": class_name(target.class),
                    "respawn": cell(&target.respawn, respawn_json),
                })
            })
            .collect(),
    )
}

fn obj_item_row(catalog: &GatherCatalog, item: i32) -> Value {
    id_row(catalog, EntityId::Obj(item))
}

fn gate_json(gate: &Option<crate::selected::SkillMinimum>) -> Value {
    match gate {
        Some(gate) => json!({ "skill": gate.skill, "level": gate.level }),
        None => Value::Null,
    }
}

pub(super) fn product_rows_json(catalog: &GatherCatalog, rows: &[GatherYield]) -> Value {
    Value::Array(
        rows.iter()
            .map(|row| {
                let mut value = obj_item_row(catalog, row.item);
                value["level"] = json!(row.level);
                value
            })
            .collect(),
    )
}

pub(super) fn tool_rows_json(catalog: &GatherCatalog, rows: &[ToolUse]) -> Value {
    Value::Array(
        rows.iter()
            .map(|row| {
                let mut value = obj_item_row(catalog, row.item);
                value["use_gate"] = gate_json(&row.use_gate);
                value["wield_gate"] = gate_json(&row.wield_gate);
                value
            })
            .collect(),
    )
}

pub(super) fn consume_rows_json(catalog: &GatherCatalog, rows: &[ItemAmount]) -> Value {
    Value::Array(
        rows.iter()
            .map(|row| {
                let mut value = obj_item_row(catalog, row.item);
                value["count"] = json!(row.count);
                value
            })
            .collect(),
    )
}

pub(super) fn requirement_rows_json(rows: &[Requirement]) -> Value {
    Value::Array(
        rows.iter()
            .map(|row| {
                let mut value = json!({ "id": row.id.0, "source": span_text(&row.source) });
                match &row.kind {
                    RequirementKind::Skill(minimum) => {
                        value["kind"] = json!("skill");
                        value["skill"] = json!(minimum.skill);
                        value["level"] = json!(minimum.level);
                    }
                    RequirementKind::MembersWorld => value["kind"] = json!("members"),
                    other => value["kind"] = json!(format!("{other:?}")),
                }
                value
            })
            .collect(),
    )
}
