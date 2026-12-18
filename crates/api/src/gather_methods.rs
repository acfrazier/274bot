//! Gather methods: the typed catalog decoded from the checked `gathering.json` family (`catalog`, `wire`, `cache`)
//! and the JSON query adapters the V8 helpers read through it. The adapters take the catalog directly, so an
//! unavailable family is an error token, never an empty list, and every incomplete fact says so in its row.

use crate::selected::{EntityId, Gap, Knowledge, SourceSpan};
use serde_json::{json, Value};
use smallvec::{smallvec, SmallVec};

#[cfg(all(test, feature = "embedded-game-data", not(no_local_game_data)))]
#[path = "gather_methods_tests.rs"]
mod gather_methods_tests;

mod cache;
mod catalog;
mod rows;
mod wire;

pub use cache::{cached, prepare};
pub use catalog::{
    first_gap, known_rows, AccessPolicy, GatherCatalog, GatherMethod, GatherSkill, GatherSpot,
    GatherTarget, GatherYield, LooseClass, LooseEntity, Nearest, RespawnFact, RespawnScale,
    RockFact, SpotId, SpotPage, TargetClass, TickArm, TickArmKind, TickArmTool, TickRollSignal,
    ToolUse, ZoneEffect, ZoneRule,
};

use rows::{
    consume_rows_json, product_rows_json, requirement_rows_json, target_ids, target_rows_json,
    tool_rows_json,
};

pub const FAMILY_UNAVAILABLE: &str = "family-unavailable:gather_methods";
pub const FAMILY_UNAVAILABLE_PLACEMENTS: &str = "family-unavailable:gather_placements";
pub const UNKNOWN_SKILL: &str = "unknown-skill";
pub const UNKNOWN_RESOURCE: &str = "unknown-resource";
pub const INVALID_ARGS: &str = "invalid-args";

/// `{ rows, coverage }`: one row per method (woodcutting, mining, fishing, each in content order) and every gap
/// the catalog carries. Skill `None` is the omitted-skill call; a skill filter never filters coverage.
pub fn gather_methods(
    catalog: Option<&GatherCatalog>,
    skill: Option<&str>,
) -> Result<Value, &'static str> {
    let Some(catalog) = catalog else {
        return Err(FAMILY_UNAVAILABLE);
    };
    let wanted = skill.map(accepted_skill).transpose()?;
    let rows: Vec<Value> = catalog
        .methods()
        .iter()
        .filter(|method| method_matches_skill(method, wanted))
        .map(|method| method_row(catalog, method))
        .collect();
    Ok(json!({ "rows": rows, "coverage": coverage(catalog) }))
}

fn method_matches_skill(method: &GatherMethod, wanted: Option<GatherSkill>) -> bool {
    wanted.is_none_or(|skill| method.skill == skill)
}

/// Hazard (gas) rock locs of one mining method, with the resource keys the method mines: one row of the tiny
/// slice of the gathering family the selected core carries (`mining_hazards`), so the gas-rock ids never need the
/// family decoded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MiningHazard {
    pub resources: Vec<String>,
    pub locs: Vec<i32>,
}

fn mining_rock_resources<'a>(
    data: &'a crate::game_data::SelectedGameData,
    hazards: &[MiningHazard],
) -> Vec<&'a crate::game_data::GatherResourceOption> {
    let mut resources: Vec<_> = data
        .gather_resources_for("mining")
        .filter(|resource| resource.selectable)
        .filter(|resource| is_mining_rock_label(resource))
        .filter(|resource| !excluded_rock_key(&resource.key))
        .filter(|resource| hazard_covers(hazards, &resource.key))
        .collect();
    resources.sort_by_key(|resource| resource.level);
    resources
}

fn is_mining_rock_label(resource: &crate::game_data::GatherResourceOption) -> bool {
    resource.label == "Clay" || resource.label == "Coal" || resource.label.ends_with(" ore")
}

fn excluded_rock_key(key: &str) -> bool {
    key == "blurite" || key == "gems"
}

fn hazard_covers(hazards: &[MiningHazard], key: &str) -> bool {
    for hazard in hazards {
        for res in &hazard.resources {
            if res.eq_ignore_ascii_case(key) {
                return true;
            }
        }
    }
    false
}

/// Display names from selected clay/ore resources present in the hazard rows,
/// ordered by level to preserve the compatibility option list.
pub fn rock_type_names(data: &crate::game_data::SelectedGameData) -> Vec<&str> {
    let Some(hazards) = data.mining_hazards() else {
        return Vec::new();
    };
    mining_rock_resources(data, hazards)
        .into_iter()
        .map(|resource| {
            resource
                .label
                .strip_suffix(" ore")
                .unwrap_or(&resource.label)
        })
        .collect()
}

/// Ordinary rock loc ids from R289 content `pack/loc.pack:2091-2110`.
pub const ROCK_TYPE_IDS: [(&str, &[i32]); 10] = [
    ("Clay", &[2108, 2109]),
    ("Copper", &[2090, 2091]),
    ("Tin", &[2094, 2095]),
    ("Iron", &[2092, 2093]),
    ("Silver", &[2100, 2101]),
    ("Coal", &[2096, 2097]),
    ("Gold", &[2098, 2099]),
    ("Mithril", &[2102, 2103]),
    ("Adamantite", &[2104, 2105]),
    ("Runite", &[2106, 2107]),
];

const LIMESTONE_IDS: &[i32] = &[4027, 4028, 4029];

/// Quest-only rock loc ids: Blurite is `loc.pack:2111`; limestone is
/// `rocks.loc:742-780` and `mine.dbrow:175-202`.
pub const QUEST_ROCK_TYPE_IDS: [(&str, &[i32]); 2] =
    [("Blurite", &[2110]), ("Limestone", LIMESTONE_IDS)];

/// Macro gas duration from R289 `scripts/macro events/scripts/mining/macro_event_gas.rs2:11-18`.
pub const GAS_ROCK_TICKS: i32 = 60;

/// Display name from R289 `scripts/macro events/configs/antimacro.obj:40,71,102,131,162,193`.
pub const BROKEN_PICKAXE: &str = "Broken pickaxe";

pub fn rock_type_order() -> impl ExactSizeIterator<Item = &'static str> {
    ROCK_TYPE_IDS.iter().map(|(name, _)| *name)
}

pub fn rock_tier_by_id(id: i32) -> i32 {
    ROCK_TYPE_IDS
        .iter()
        .position(|(_, ids)| ids.contains(&id))
        .map_or(-1, |tier| tier as i32)
}

/// Revision-independent compatibility lookup for callers without selected data.
pub fn rock_ids_for_name(name: &str) -> Option<&'static [i32]> {
    let wanted = name.trim();
    ROCK_TYPE_IDS
        .iter()
        .find(|(candidate, _)| candidate.eq_ignore_ascii_case(wanted))
        .map(|(_, ids)| *ids)
}

/// Selected mining targets, excluding gas variants. Missing or incomplete mappings return `None`.
pub fn selected_rock_ids_for_name(
    data: &crate::game_data::SelectedGameData,
    name: &str,
) -> Option<SmallVec<[i32; 3]>> {
    let resource = data.gather_option("mining", name)?;
    match resource.key.as_str() {
        "blurite" => Some(smallvec![data.loc_by_config("bluriterock")?.id]),
        "limestone" if matches!(data.revision(), 274 | 289) => {
            let rows = &data.loc_names()?.rows;
            for id in LIMESTONE_IDS {
                let row = rows.iter().find(|row| row.id == *id)?;
                if !row.ops.iter().any(|op| op == "Mine") {
                    return None;
                }
            }
            Some(SmallVec::from_slice(LIMESTONE_IDS))
        }
        key if is_mining_rock_label(resource) => ordinary_rock_ids(&data.loc_names()?.rows, key),
        _ => None,
    }
}

fn ordinary_rock_ids(
    rows: &[crate::game_data::LocNameRow],
    key: &str,
) -> Option<SmallVec<[i32; 3]>> {
    let mut ids = [None; 2];
    for row in rows {
        match row.config.strip_prefix(key) {
            Some("rock1") => ids[0] = Some(row.id),
            Some("rock2") => ids[1] = Some(row.id),
            _ => continue,
        }
        if let [Some(first), Some(second)] = ids {
            return Some(smallvec![first, second]);
        }
    }
    None
}

/// Gas-event rock loc ids, derived from the selected mining methods' hazard targets rather than copied from the
/// JavaScript catalog: the selectable ore ladder plus quest-only blurite, not the separate gem rock. Ascending,
/// without repeats; `None` (no generated slice) is unavailable, never an empty list.
pub fn gas_rock_ids(
    data: &crate::game_data::SelectedGameData,
    hazards: Option<&[MiningHazard]>,
) -> Result<Vec<i32>, &'static str> {
    let Some(hazards) = hazards else {
        return Err(FAMILY_UNAVAILABLE);
    };
    let mining_resources = mining_rock_resources(data, hazards);
    let mut ids: Vec<i32> = hazards
        .iter()
        .filter(|row| gas_key_kept(row, &mining_resources))
        .flat_map(|row| row.locs.iter().copied())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

fn gas_key_kept(
    row: &MiningHazard,
    mining_resources: &[&crate::game_data::GatherResourceOption],
) -> bool {
    row.resources
        .iter()
        .any(|key| gas_key_matches(key, mining_resources))
}

fn gas_key_matches(
    key: &str,
    mining_resources: &[&crate::game_data::GatherResourceOption],
) -> bool {
    if key.eq_ignore_ascii_case("blurite") {
        return true;
    }
    mining_resources.iter().any(|resource| {
        key.eq_ignore_ascii_case(&resource.key)
            || key.eq_ignore_ascii_case(
                resource
                    .label
                    .strip_suffix(" ore")
                    .unwrap_or(&resource.label),
            )
    })
}

/// `{ rows }` of the methods a resource key names (trim, ASCII case-insensitive). Zero matches is
/// `unknown-resource`, not an empty list.
pub fn gather_resource(catalog: Option<&GatherCatalog>, name: &str) -> Result<Value, &'static str> {
    let Some(catalog) = catalog else {
        return Err(FAMILY_UNAVAILABLE);
    };
    let rows: Vec<Value> = catalog
        .methods_for_resource(name)
        .map(|method| method_row(catalog, method))
        .collect();
    if rows.is_empty() {
        return Err(UNKNOWN_RESOURCE);
    }
    Ok(json!({ "rows": rows }))
}

/// One level's box, the rust mirror of the v2 `SceneRegionInput` fields.
/// `level` is compared against the placement's level; there is no `plane`
/// key and no radius form.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneRegionInput {
    pub min_x: i32,
    pub min_z: i32,
    pub max_x: i32,
    pub max_z: i32,
    pub level: i32,
}

/// `{ rows, truncated, next, resource_ids, qualification }` of placements of the methods `resource` names,
/// inside `region`, ascending by placement id. `limit` caps `rows`; `after` is the previous page's `next`
/// cursor. `truncated` says more rows remain and `next` resumes after the last returned row.
///
/// Unknown or partial placement coverage is never an empty page: it is `{ rows: [], qualification: "unknown",
/// gaps }` with `resource_ids` still naming the resource. An absent family is
/// `family-unavailable:gather_placements`; a key no method names is `unknown-resource`.
pub fn gather_placements(
    catalog: Option<&GatherCatalog>,
    resource: &str,
    region: &SceneRegionInput,
    after: Option<&str>,
    limit: usize,
) -> Result<Value, &'static str> {
    let Some(catalog) = catalog else {
        return Err(FAMILY_UNAVAILABLE_PLACEMENTS);
    };
    let cursor = parse_cursor(after)?;
    let methods: Vec<&GatherMethod> = catalog.methods_for_resource(resource).collect();
    if methods.is_empty() {
        return Err(UNKNOWN_RESOURCE);
    }
    let resource_ids = unique_resource_ids(catalog, &methods);
    let gaps = gap_rows(&methods);
    if !gaps.is_empty() {
        return Ok(unknown_page(resource_ids, gaps));
    }
    let (rows, truncated) = collect_placement_rows(catalog, methods, region, cursor, limit)?;
    let next = if truncated {
        rows.last().map(|(_, spot)| spot.id.0.to_string())
    } else {
        None
    };
    Ok(json!({
        "rows": rows.iter().map(|(method, spot)| spot_row(catalog, method, spot)).collect::<Vec<_>>(),
        "truncated": truncated,
        "next": next,
        "resource_ids": resource_ids,
        "qualification": "complete",
    }))
}

fn parse_cursor(after: Option<&str>) -> Result<Option<SpotId>, &'static str> {
    match after {
        None => Ok(None),
        Some(text) => match text.parse::<u32>() {
            Ok(value) => Ok(Some(SpotId(value))),
            Err(_) => Err(INVALID_ARGS),
        },
    }
}

fn unique_resource_ids(catalog: &GatherCatalog, methods: &[&GatherMethod]) -> Vec<Value> {
    let mut resource_ids: Vec<Value> = Vec::new();
    let mut seen: Vec<EntityId> = Vec::new();
    for method in methods {
        for target in known_rows(&method.targets) {
            if target.class == TargetClass::Resource && !seen.contains(&target.entity) {
                seen.push(target.entity);
                resource_ids.push(id_row(catalog, target.entity));
            }
        }
    }
    resource_ids
}

fn gap_rows(methods: &[&GatherMethod]) -> Vec<Value> {
    let mut out = Vec::new();
    for method in methods {
        if let Some(gap) = first_gap(&method.spots) {
            out.push(json!({ "method": method.id.0, "gap": gap_json(gap) }));
        }
    }
    out
}

fn unknown_page(resource_ids: Vec<Value>, gaps: Vec<Value>) -> Value {
    json!({
        "rows": [],
        "truncated": false,
        "next": null,
        "resource_ids": resource_ids,
        "qualification": "unknown",
        "gaps": gaps,
    })
}

type PlacementRows<'a> = (Vec<(&'a GatherMethod, &'a GatherSpot)>, bool);

fn collect_placement_rows<'a>(
    catalog: &'a GatherCatalog,
    methods: Vec<&'a GatherMethod>,
    region: &SceneRegionInput,
    cursor: Option<SpotId>,
    limit: usize,
) -> Result<PlacementRows<'a>, &'static str> {
    let mut rows = Vec::new();
    let mut truncated = false;
    'methods: for method in methods {
        let spots = catalog
            .spots(method, region)
            .map_err(|_| FAMILY_UNAVAILABLE_PLACEMENTS)?
            .filter(|spot| after_cursor(cursor, spot.id));
        for spot in spots {
            if rows.len() >= limit {
                truncated = true;
                break 'methods;
            }
            rows.push((method, spot));
        }
    }
    Ok((rows, truncated))
}

fn after_cursor(cursor: Option<SpotId>, spot: SpotId) -> bool {
    cursor.is_none_or(|cursor| spot > cursor)
}

fn accepted_skill(skill: &str) -> Result<GatherSkill, &'static str> {
    match skill.trim().to_ascii_lowercase().as_str() {
        "woodcutting" => Ok(GatherSkill::Woodcutting),
        "mining" => Ok(GatherSkill::Mining),
        "fishing" => Ok(GatherSkill::Fishing),
        _ => Err(UNKNOWN_SKILL),
    }
}

fn skill_name(skill: GatherSkill) -> &'static str {
    match skill {
        GatherSkill::Woodcutting => "woodcutting",
        GatherSkill::Mining => "mining",
        GatherSkill::Fishing => "fishing",
    }
}

fn class_name(class: TargetClass) -> &'static str {
    match class {
        TargetClass::Resource => "resource",
        TargetClass::Depleted => "depleted",
        TargetClass::Hazard => "hazard",
        TargetClass::Unclassified => "unclassified",
    }
}

fn kind_and_id(entity: EntityId) -> (&'static str, i32) {
    match entity {
        EntityId::Loc(id) => ("loc", id),
        EntityId::Npc(id) => ("npc", id),
        EntityId::Obj(id) => ("obj", id),
    }
}

fn span_text(span: &SourceSpan) -> String {
    format!("{}:{}-{}", span.file, span.first, span.last)
}

fn gap_json(gap: &Gap) -> Value {
    json!({
        "code": gap.code,
        "sources": gap.sources.iter().map(span_text).collect::<Vec<_>>(),
    })
}

fn id_row(catalog: &GatherCatalog, entity: EntityId) -> Value {
    json!({ "alias": catalog.alias(entity), "id": kind_and_id(entity).1 })
}

/// `{ state, value?, gaps? }`: the fact's rows next to what is missing, so no caller can read an incomplete set
/// as complete.
fn cell<T>(knowledge: &Knowledge<T>, value: impl FnOnce(&T) -> Value) -> Value {
    match knowledge {
        Knowledge::Known(known) => json!({ "state": "known", "value": value(known) }),
        Knowledge::Partial { known, gaps } => json!({
            "state": "partial",
            "value": value(known),
            "gaps": gaps.iter().map(gap_json).collect::<Vec<_>>(),
        }),
        Knowledge::Unknown(gap) => json!({ "state": "unknown", "gaps": [gap_json(gap)] }),
    }
}

fn respawn_json(fact: &Option<RespawnFact>) -> Value {
    let Some(fact) = fact else {
        return Value::Null;
    };
    json!({
        "raw": fact.raw,
        "scale": cell(&fact.scale, |scale| json!({
            "rule": scale.rule.0,
            "min_ticks": scale.min_ticks,
            "max_ticks": scale.max_ticks,
            "sources": scale.sources.iter().map(span_text).collect::<Vec<_>>(),
        })),
        "source": span_text(&fact.source),
    })
}

fn method_row(catalog: &GatherCatalog, method: &GatherMethod) -> Value {
    let targets = known_rows(&method.targets);
    let complete = [
        matches!(method.targets, Knowledge::Known(_)),
        matches!(method.products, Knowledge::Known(_)),
        matches!(method.tools, Knowledge::Known(_)),
        matches!(method.consumes, Knowledge::Known(_)),
        matches!(method.requirements, Knowledge::Known(_)),
        matches!(method.spots, Knowledge::Known(_)),
    ]
    .iter()
    .all(|known| *known);
    let op = catalog
        .op(method)
        .ok()
        .flatten()
        .map(|(slot, label)| json!({ "slot": slot, "label": label }));
    json!({
        "id": method.id.0,
        "skill": skill_name(method.skill),
        "resource_key": method.resources.first().map(|key| &*key.0),
        "resources": method.resources.iter().map(|key| &*key.0).collect::<Vec<_>>(),
        "op": op,
        "loc_ids": target_ids(catalog, targets, TargetClass::Resource, Some("loc")),
        "npc_ids": target_ids(catalog, targets, TargetClass::Resource, Some("npc")),
        "empty_ids": target_ids(catalog, targets, TargetClass::Depleted, None),
        "hazard_ids": target_ids(catalog, targets, TargetClass::Hazard, None),
        "unclassified_ids": target_ids(catalog, targets, TargetClass::Unclassified, None),
        "targets": cell(&method.targets, |rows| target_rows_json(catalog, rows)),
        "products": cell(&method.products, |rows| product_rows_json(catalog, rows)),
        "tools": cell(&method.tools, |rows| tool_rows_json(catalog, rows)),
        "consumes": cell(&method.consumes, |rows| consume_rows_json(catalog, rows)),
        "requirements": cell(&method.requirements, |rows| requirement_rows_json(rows)),
        "placements": cell(&method.spots, |rows| json!({ "count": rows.len() })),
        "qualification": if complete { "complete" } else { "partial" },
    })
}

/// Every gap in the catalog: one entry per incomplete method cell and one per entity content could not classify.
fn coverage(catalog: &GatherCatalog) -> Vec<Value> {
    let mut out = Vec::new();
    for method in catalog.methods() {
        let mut push = |cell: &str, class: &str, gap: &Gap| {
            let mut entry = gap_json(gap);
            entry["class"] = json!(class);
            entry["method"] = json!(method.id.0);
            entry["cell"] = json!(cell);
            out.push(entry);
        };
        macro_rules! gaps {
            ($name:literal, $field:expr) => {
                match &$field {
                    Knowledge::Known(_) => {}
                    Knowledge::Partial { gaps, .. } => {
                        gaps.iter().for_each(|gap| push($name, "partial", gap))
                    }
                    Knowledge::Unknown(gap) => push($name, "unknown", gap),
                }
            };
        }
        gaps!("targets", method.targets);
        gaps!("products", method.products);
        gaps!("tools", method.tools);
        gaps!("consumes", method.consumes);
        gaps!("requirements", method.requirements);
        gaps!("placements", method.spots);
    }
    for loose in catalog.loose() {
        let Some(gap) = &loose.gap else { continue };
        let (kind, id) = kind_and_id(loose.entity);
        let mut entry = gap_json(gap);
        entry["class"] = json!("unclassified");
        entry["skill"] = json!(skill_name(loose.skill));
        entry["kind"] = json!(kind);
        entry["id"] = json!(id);
        entry["alias"] = json!(catalog.alias(loose.entity));
        out.push(entry);
    }
    out
}

fn spot_row(catalog: &GatherCatalog, method: &GatherMethod, spot: &GatherSpot) -> Value {
    let (kind, id) = kind_and_id(spot.entity);
    let mut row = json!({
        "spot": spot.id.0.to_string(),
        "method": method.id.0,
        "kind": kind,
        "id": id,
        "alias": catalog.alias(spot.entity),
        "x": spot.origin.x,
        "z": spot.origin.z,
        "plane": spot.origin.level,
        "width": spot.width,
        "length": spot.length,
        "movement": cell(&spot.movement, |region| match region {
            Some(region) => json!({
                "min_x": region.min_x,
                "min_z": region.min_z,
                "max_x": region.max_x,
                "max_z": region.max_z,
                "level": region.level,
            }),
            None => Value::Null,
        }),
        "source": span_text(&spot.source),
    });
    row[if kind == "loc" { "loc_id" } else { "npc_id" }] = json!(id);
    row
}

/// Decode a gathering catalog from fixture bytes for consumer tests.
#[cfg(any(test, feature = "test-hooks"))]
pub fn decode_fixture(bytes: &[u8]) -> Result<GatherCatalog, crate::selected::FactError> {
    wire::decode(bytes)
}
