//! Static map-service producer and generation inputs for nav baking.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::pack::{parse_loc_fields, parse_map_line, section};
use client::config::{LocType, NpcType};
use nav_planner::collision::game_plane;
use nav_planner::map::formats::{
    Coverage, CoverageIssue, CoverageLevel, CoverageReason, ServicePois, NAVPOIS_VERSION,
};
use nav_planner::map::poi::{
    classify_definition, Capability, CapabilityEvidence, Definition, DisplayAnchor, Eligibility,
    EntityKind, Footprint, OperationSlot, PoiKey, PoiKind, PoiRecord, ServiceTrigger, SourceSpace,
};
use nav_planner::map::{Rows, Text};

#[path = "hunter_loc_collision.rs"]
mod hunter_loc_collision;

/// Engine `CollisionType` of a walking NPC (`PathingEntity.getCollisionStrategy`),
/// tested per tile by `CollisionStrategy.canMove`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepStrategy {
    /// `normal` and `passthru`, and the stand-in for `indoors`/`outdoors`:
    /// those add a roof test to the same mask test, and the bake carries no
    /// roof flag, so NORMAL reaches a superset of their tiles.
    Normal,
    /// `blocked`: only onto blocked ground (`FLOOR`), still stopped by walls,
    /// scenery and ground decor.
    Blocked,
    /// `blocked+normal` (`CollisionType.LINE_OF_SIGHT`): only projectile-
    /// blocking walls and scenery stop it; ground and ordinary scenery don't.
    LineOfSight,
}

impl StepStrategy {
    pub(crate) fn of(restrict: MoveRestrict) -> Option<Self> {
        match restrict {
            MoveRestrict::Normal
            | MoveRestrict::Passthru
            | MoveRestrict::Indoors
            | MoveRestrict::Outdoors => Some(Self::Normal),
            MoveRestrict::Blocked => Some(Self::Blocked),
            MoveRestrict::BlockedNormal => Some(Self::LineOfSight),
            MoveRestrict::Nomove => None,
        }
    }

    /// `CollisionStrategy.canMove(collision, tileFlag, blockFlag)`.
    pub(crate) fn can_move(self, tile: u32, block: u32) -> bool {
        const FLOOR: u32 = 0x20_0000;
        // Walls (`0xff`) and scenery (`0x100`); `<< 9` turns each into its
        // projectile-blocker bit.
        const LINE_OF_SIGHT_MOVEMENT: u32 = 0x1ff;
        match self {
            Self::Normal => tile & block == 0,
            Self::Blocked => tile & block & !FLOOR == 0 && tile & FLOOR != 0,
            Self::LineOfSight => tile & ((block & LINE_OF_SIGHT_MOVEMENT) << 9) == 0,
        }
    }
}

pub struct ProduceRequest<'a> {
    pub revision: u16,
    pub content_root: &'a Path,
    pub npcs: &'a [NpcType],
    pub locs: &'a [LocType],
}

pub struct ProducedPois {
    pub bytes: Vec<u8>,
    pub coverage: Coverage,
}

pub fn produce_navpois(
    request: &ProduceRequest<'_>,
) -> Result<ProducedPois, crate::GenerationError> {
    let document = build_document(request)
        .map_err(|detail| crate::GenerationError::PoisSourceInvalid { detail })?;
    let bytes = document
        .encode_navpois()
        .map_err(|source| crate::GenerationError::PoisEncodeFailed { source })?;
    Ok(ProducedPois {
        coverage: document.coverage,
        bytes,
    })
}

fn build_document(request: &ProduceRequest<'_>) -> Result<ServicePois, String> {
    let npc_ids = pack_ids(request.content_root, "npc.pack");
    let loc_ids = pack_ids(request.content_root, "loc.pack");
    let tree = load_script_tree(request.content_root)?;
    let mut npc_cfg = tree.npc_cfg;
    let mut loc_cfg = tree.loc_cfg;
    bind_pack_ids(&mut npc_cfg, &npc_ids);
    bind_pack_ids(&mut loc_cfg, &loc_ids);
    let analysis = analyse_bank_handlers(&tree.files, &npc_ids, &loc_ids, &npc_cfg, &loc_cfg);
    drop(tree.files);

    let mut interesting_npcs: HashSet<i32> = HashSet::new();
    for npc in request.npcs {
        if npc.id < 0 {
            continue;
        }
        if classifies_as_service(
            request.revision,
            EntityKind::Npc,
            npc.name.as_str(),
            &npc.op,
        ) {
            interesting_npcs.insert(npc.id);
        }
    }
    interesting_npcs.extend(analysis.npc_ids.iter().copied());

    let mut interesting_locs: HashSet<i32> = HashSet::new();
    for id in &analysis.loc_ids {
        if !client_proves_bank(request.revision, entity_loc(request.locs, *id)) {
            interesting_locs.insert(*id);
        }
    }
    for (from, to) in &analysis.transitions {
        if analysis.loc_ids.contains(to) || loc_has_bank_op(request.locs, *to) {
            interesting_locs.insert(*from);
        }
    }

    let (map_count, _total_npc_spawns, npc_hits, loc_hits) =
        scan_maps(request.content_root, &interesting_npcs, &interesting_locs)?;

    let mut unresolved = Vec::new();
    for (reference, ids) in &analysis.unresolved {
        push_issue(
            &mut unresolved,
            CoverageReason::UnresolvedHandler,
            reference,
            ids.len() as u32,
        );
    }
    for id in &analysis.npc_ids {
        if npc_hits.get(id).is_none_or(|hits| hits.is_empty()) {
            let name = npc_ids
                .iter()
                .find_map(|(n, packed)| (*packed == *id).then_some(n.as_str()))
                .unwrap_or("npc");
            push_issue(
                &mut unresolved,
                CoverageReason::MissingNpcPlacements,
                &format!("npc {id} ({name})"),
                1,
            );
        }
    }

    let mut records = Vec::new();
    emit_npc_records(request, &analysis, &npc_cfg, &npc_hits, &mut records)?;
    emit_loc_records(request, &analysis, &loc_cfg, &loc_hits, &mut records)?;
    let labels_level = emit_label_records(request.content_root, &mut records, &mut unresolved)?;

    records.sort_by_key(|record: &PoiRecord| record.key);
    let npc_level = if map_count == 0 {
        CoverageLevel::Unavailable
    } else if npc_hits.is_empty() {
        CoverageLevel::Limited
    } else {
        CoverageLevel::Complete
    };
    let bank_level = if analysis.npc_ids.is_empty() && analysis.loc_ids.is_empty() {
        CoverageLevel::Unavailable
    } else if unresolved
        .iter()
        .any(|(reason, _, _)| *reason != CoverageReason::MissingLabels)
    {
        CoverageLevel::Limited
    } else {
        CoverageLevel::Complete
    };
    let coverage = Coverage {
        npc_placements: npc_level,
        bank_services: bank_level,
        place_labels: labels_level,
        unresolved: Rows::new(unresolved_rows(unresolved))
            .map_err(|e| format!("navpois coverage: {e}"))?,
    };
    let document = ServicePois {
        schema: NAVPOIS_VERSION,
        coverage,
        records: Rows::new(records).map_err(|e| format!("navpois records: {e}"))?,
    };
    document
        .validate()
        .map_err(|e| format!("navpois validate: {e}"))?;
    Ok(document)
}

fn classifies_as_service(
    revision: u16,
    entity: EntityKind,
    name: &str,
    ops: &[Option<String>],
) -> bool {
    let mut keep = false;
    classify_entity(revision, entity, name, ops, false, None, |kind, _| {
        keep |= matches!(kind, PoiKind::Bank | PoiKind::Shop | PoiKind::Altar);
    });
    keep
}

fn client_proves_bank(revision: u16, loc: Option<&LocType>) -> bool {
    let Some(loc) = loc else {
        return false;
    };
    let mut bank = false;
    classify_entity(
        revision,
        EntityKind::Loc,
        loc.name.as_str(),
        &loc.op,
        loc.active,
        mapfunction(loc),
        |kind, evidence| {
            bank |= kind == PoiKind::Bank
                && matches!(
                    evidence,
                    CapabilityEvidence::ClientOperation {
                        capability: Capability::Bank,
                        ..
                    } | CapabilityEvidence::ActiveQuickBooth
                );
        },
    );
    bank
}

fn loc_has_bank_op(locs: &[LocType], id: i32) -> bool {
    let Some(loc) = entity_loc(locs, id) else {
        return false;
    };
    loc.op
        .iter()
        .flatten()
        .any(|op| op.eq_ignore_ascii_case("Bank"))
}

fn classify_entity(
    revision: u16,
    entity: EntityKind,
    name: &str,
    ops: &[Option<String>],
    active: bool,
    mapfunction: Option<u16>,
    emit: impl FnMut(PoiKind, CapabilityEvidence),
) {
    let mut operations = [None; 5];
    for (index, op) in ops.iter().take(5).enumerate() {
        operations[index] = op.as_deref().filter(|value| !value.is_empty());
    }
    classify_definition(
        revision,
        &Definition {
            entity,
            name,
            operations,
            active,
            mapfunction,
        },
        emit,
    );
}

fn emit_npc_records(
    request: &ProduceRequest<'_>,
    analysis: &BankAnalysis,
    npc_cfg: &HashMap<String, NamedConfig>,
    hits: &BTreeMap<i32, Vec<NpcHit>>,
    records: &mut Vec<PoiRecord>,
) -> Result<(), String> {
    for (id, placements) in hits {
        let npc = entity_npc(request.npcs, *id);
        let name = npc
            .map(|row| row.name.as_str())
            .filter(|name| !name.is_empty())
            .or_else(|| {
                npc_cfg.values().find_map(|cfg| {
                    (cfg.packed_id == Some(*id) && !cfg.name.is_empty())
                        .then_some(cfg.name.as_str())
                })
            })
            .unwrap_or("NPC");
        let ops = npc.map(|row| row.op.as_slice()).unwrap_or(&[]);
        let size = npc
            .map(|row| row.size)
            .filter(|size| *size > 0)
            .unwrap_or(1)
            .clamp(1, 64) as u8;
        let mut classified = Vec::new();
        classify_entity(
            request.revision,
            EntityKind::Npc,
            name,
            ops,
            true,
            None,
            |kind, evidence| classified.push((kind, evidence)),
        );
        for hit in placements {
            let mut evidence = classified.clone();
            if let Some(services) = analysis.npc_services.get(id) {
                for service in services {
                    evidence.push((PoiKind::Bank, source_service(service)));
                }
            }
            evidence.sort_by_key(|(kind, _)| kind_rank(*kind));
            evidence.dedup_by(|a, b| evidence_eq(&a.1, &b.1));
            let Some(kind) = evidence
                .iter()
                .map(|(kind, _)| *kind)
                .find(|kind| matches!(kind, PoiKind::Bank | PoiKind::Shop | PoiKind::Altar))
            else {
                continue;
            };
            let kind = if evidence.iter().any(|(k, _)| *k == PoiKind::Bank) {
                PoiKind::Bank
            } else {
                kind
            };
            records.push(poi_record(
                PoiKey {
                    entity: EntityKind::Npc,
                    id: *id as u32,
                    x: hit.x,
                    z: hit.z,
                    source: SourceSpace::ServerGame { plane: hit.plane },
                    shape: 0,
                    rotation: 0,
                },
                name,
                kind,
                Footprint {
                    width: size,
                    length: size,
                },
                evidence,
            )?);
        }
    }
    Ok(())
}

fn emit_loc_records(
    request: &ProduceRequest<'_>,
    analysis: &BankAnalysis,
    loc_cfg: &HashMap<String, NamedConfig>,
    hits: &BTreeMap<i32, Vec<LocHit>>,
    records: &mut Vec<PoiRecord>,
) -> Result<(), String> {
    for (id, placements) in hits {
        let loc = entity_loc(request.locs, *id);
        let name = loc
            .map(|row| row.name.as_str())
            .filter(|name| !name.is_empty())
            .or_else(|| {
                loc_cfg
                    .iter()
                    .find_map(|(_, cfg)| (cfg.packed_id == Some(*id)).then_some(cfg.name.as_str()))
            })
            .filter(|name| !name.is_empty())
            .unwrap_or("Loc");
        let ops = loc.map(|row| row.op.as_slice()).unwrap_or(&[]);
        let active = loc.map(|row| row.active).unwrap_or(false);
        let width = loc
            .map(|row| row.width)
            .filter(|value| *value > 0)
            .unwrap_or(1)
            .clamp(1, 64) as u8;
        let length = loc
            .map(|row| row.length)
            .filter(|value| *value > 0)
            .unwrap_or(1)
            .clamp(1, 64) as u8;
        for hit in placements {
            let mut evidence = Vec::new();
            classify_entity(
                request.revision,
                EntityKind::Loc,
                name,
                ops,
                active,
                loc.and_then(mapfunction),
                |kind, ev| evidence.push((kind, ev)),
            );
            if let Some(services) = analysis.loc_services.get(id) {
                for service in services {
                    evidence.push((PoiKind::Bank, source_service(service)));
                }
            }
            if let Some(targets) = analysis.transitions_from.get(id) {
                for target in targets {
                    if analysis.loc_ids.contains(target) || loc_has_bank_op(request.locs, *target) {
                        let reference = analysis
                            .transition_files
                            .get(&(*id, *target))
                            .cloned()
                            .unwrap_or_else(|| "loc_change".into());
                        evidence.push((
                            PoiKind::Bank,
                            CapabilityEvidence::SourceService {
                                capability: Capability::Bank,
                                trigger: ServiceTrigger::LocVariant {
                                    definition: *target as u32,
                                },
                                eligibility: Eligibility::Conditional,
                                reference: text(&reference)?,
                            },
                        ));
                    }
                }
            }
            evidence.sort_by_key(|(kind, _)| kind_rank(*kind));
            evidence.dedup_by(|a, b| evidence_eq(&a.1, &b.1));
            if !evidence.iter().any(|(kind, _)| *kind == PoiKind::Bank) {
                continue;
            }
            let footprint = Footprint { width, length }
                .rotated(hit.rotation)
                .map_err(|e| format!("navpois loc footprint: {e}"))?;
            records.push(poi_record(
                PoiKey {
                    entity: EntityKind::Loc,
                    id: *id as u32,
                    x: hit.x,
                    z: hit.z,
                    source: SourceSpace::ClientVisual {
                        plane: hit.plane,
                        link_below: hit.link_below,
                    },
                    shape: hit.shape,
                    rotation: hit.rotation,
                },
                name,
                PoiKind::Bank,
                footprint,
                evidence,
            )?);
        }
    }
    Ok(())
}

fn emit_label_records(
    content_root: &Path,
    records: &mut Vec<PoiRecord>,
    unresolved: &mut Vec<(CoverageReason, String, u32)>,
) -> Result<CoverageLevel, String> {
    let path = content_root.join("maps/labels.txt");
    let Ok(bytes) = std::fs::read(&path) else {
        push_issue(
            unresolved,
            CoverageReason::MissingLabels,
            "maps/labels.txt",
            1,
        );
        return Ok(CoverageLevel::Unavailable);
    };
    let text_body = String::from_utf8_lossy(&bytes);
    let mut count = 0u32;
    for (index, raw) in text_body.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(row) = parse_label_line(line) else {
            push_issue(
                unresolved,
                CoverageReason::MissingLabels,
                &format!("maps/labels.txt:{}", index + 1),
                1,
            );
            continue;
        };
        count += 1;
        records.push(poi_record(
            PoiKey {
                entity: EntityKind::Label,
                id: (index as u32).saturating_add(1),
                x: row.x,
                z: row.z,
                source: SourceSpace::ServerGame { plane: 0 },
                shape: 0,
                rotation: 0,
            },
            &row.name,
            PoiKind::Label {
                priority: row.priority,
            },
            Footprint {
                width: 1,
                length: 1,
            },
            vec![(
                PoiKind::Label {
                    priority: row.priority,
                },
                CapabilityEvidence::SourceLabel {
                    reference: text("maps/labels.txt")?,
                },
            )],
        )?);
    }
    Ok(if count == 0 {
        CoverageLevel::Limited
    } else {
        CoverageLevel::Complete
    })
}

struct LabelRow {
    name: String,
    x: i32,
    z: i32,
    priority: u8,
}

fn parse_label_line(line: &str) -> Option<LabelRow> {
    let line = line.strip_prefix('=')?;
    let mut parts = line.rsplitn(4, ',');
    let priority = parts.next()?.trim();
    let z = parts.next()?.trim();
    let x = parts.next()?.trim();
    let name = parts.next()?.trim();
    Some(LabelRow {
        name: name.to_string(),
        x: x.parse().ok()?,
        z: z.parse().ok()?,
        priority: priority.parse().ok()?,
    })
}

fn poi_record(
    key: PoiKey,
    name: &str,
    kind: PoiKind,
    footprint: Footprint,
    evidence: Vec<(PoiKind, CapabilityEvidence)>,
) -> Result<PoiRecord, String> {
    let plane = key
        .source
        .game_plane()
        .map_err(|e| format!("navpois plane: {e}"))?
        .ok_or_else(|| "navpois placement dropped by LINK_BELOW".to_string())?;
    let evidence = Rows::new(
        evidence
            .into_iter()
            .map(|(_, evidence)| evidence)
            .take(8)
            .collect(),
    )
    .map_err(|e| format!("navpois evidence: {e}"))?;
    let record = PoiRecord {
        key,
        name: text(name)?,
        kind,
        effective_plane: plane,
        footprint,
        display: DisplayAnchor {
            x: f64::from(key.x) + 0.5,
            z: f64::from(key.z) + 0.5,
            plane,
        },
        evidence,
        walk_target: None,
    };
    record
        .validate()
        .map_err(|e| format!("navpois record: {e}"))?;
    Ok(record)
}

fn source_service(service: &HandlerService) -> CapabilityEvidence {
    CapabilityEvidence::SourceService {
        capability: Capability::Bank,
        trigger: service.trigger,
        eligibility: service.eligibility,
        reference: Text::new(&service.reference)
            .unwrap_or_else(|_| Text::new("rs2").expect("Static service reference is valid")),
    }
}

fn text(value: &str) -> Result<Text, String> {
    let value = if value.is_empty() { "unknown" } else { value };
    let value = if value.len() > Text::MAX_BYTES {
        &value[..Text::MAX_BYTES]
    } else {
        value
    };
    Text::new(value).map_err(|e| format!("navpois text: {e}"))
}

fn kind_rank(kind: PoiKind) -> u8 {
    match kind {
        PoiKind::Bank => 0,
        PoiKind::Shop => 1,
        PoiKind::Altar => 2,
        PoiKind::Label { .. } => 3,
        PoiKind::MapSymbol { .. } => 4,
        PoiKind::Transport => 5,
        PoiKind::Teleport => 6,
    }
}

fn evidence_eq(a: &CapabilityEvidence, b: &CapabilityEvidence) -> bool {
    a == b
}

fn mapfunction(loc: &LocType) -> Option<u16> {
    (loc.mapfunction >= 0).then_some(loc.mapfunction as u16)
}

fn entity_npc(npcs: &[NpcType], id: i32) -> Option<&NpcType> {
    npcs.get(id as usize)
        .filter(|npc| npc.id == id)
        .or_else(|| npcs.iter().find(|npc| npc.id == id))
}

fn entity_loc(locs: &[LocType], id: i32) -> Option<&LocType> {
    locs.get(id as usize)
        .filter(|loc| loc.id == id)
        .or_else(|| locs.iter().find(|loc| loc.id == id))
}

fn push_issue(
    issues: &mut Vec<(CoverageReason, String, u32)>,
    reason: CoverageReason,
    reference: &str,
    count: u32,
) {
    if let Some(row) = issues
        .iter_mut()
        .find(|(existing, path, _)| *existing == reason && path == reference)
    {
        row.2 += count;
        return;
    }
    issues.push((reason, reference.to_string(), count));
}

fn unresolved_rows(mut issues: Vec<(CoverageReason, String, u32)>) -> Vec<CoverageIssue> {
    issues.sort_by(|a, b| a.1.cmp(&b.1));
    if issues.len() > 128 {
        let extra = issues.len() as u32 - 127;
        issues.truncate(127);
        issues.push((
            CoverageReason::UnresolvedHandler,
            format!("{extra} additional unresolved handlers"),
            extra,
        ));
    }
    issues
        .into_iter()
        .filter_map(|(reason, reference, count)| {
            Some(CoverageIssue {
                reason,
                reference: Text::new(&reference).ok()?,
                count,
            })
        })
        .collect()
}

/// Integer `^name = N` rows under `scripts`. A name with two values is `None`.
fn integer_constants(content_root: &Path) -> HashMap<String, Option<i32>> {
    let mut values = HashMap::new();
    visit_script_tree(
        content_root,
        &content_root.join("scripts"),
        &mut |_rel, path| {
            if path.extension().and_then(|ext| ext.to_str()) != Some("constant") {
                return;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                return;
            };
            for line in text.lines() {
                let Some(rest) = line.trim().strip_prefix('^') else {
                    continue;
                };
                let Some((name, raw)) = rest.split_once('=') else {
                    continue;
                };
                let name = name.trim();
                let mut chars = name.chars();
                let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
                    && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
                let Ok(value) = raw.trim().parse::<i32>() else {
                    continue;
                };
                if !valid {
                    continue;
                }
                values
                    .entry(name.to_string())
                    .and_modify(|slot: &mut Option<i32>| {
                        if *slot != Some(value) {
                            *slot = None;
                        }
                    })
                    .or_insert(Some(value));
            }
        },
    );
    values
}

fn resolve_integer_constant(
    constants: &HashMap<String, Option<i32>>,
    alias: &str,
    field: &str,
    value: &str,
) -> Result<i32, String> {
    let name = value.trim_start_matches('^');
    match constants.get(name) {
        Some(Some(resolved)) => Ok(*resolved),
        Some(None) => Err(format!(
            "hunter NPC {alias} has ambiguous {field} constant {value}"
        )),
        None => Err(format!(
            "hunter NPC {alias} has undefined {field} constant {value}"
        )),
    }
}

fn pack_ids(content_root: &Path, file: &str) -> HashMap<String, i32> {
    let Ok(text) = std::fs::read_to_string(content_root.join("pack").join(file)) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for line in text.lines() {
        let Some((id, name)) = line.split_once('=') else {
            continue;
        };
        let Ok(id) = id.trim().parse::<i32>() else {
            continue;
        };
        let name = name.trim();
        if id >= 0 && !name.is_empty() {
            out.insert(name.to_string(), id);
        }
    }
    out
}

fn bind_pack_ids(cfgs: &mut HashMap<String, NamedConfig>, ids: &HashMap<String, i32>) {
    for (alias, cfg) in cfgs {
        cfg.packed_id = ids.get(alias).copied();
    }
}

#[derive(Default)]
struct NamedConfig {
    name: String,
    ops: [Option<String>; 5],
    category: Option<String>,
    packed_id: Option<i32>,
    huntmode: Option<String>,
    huntrange: Option<String>,
    wanderrange: Option<String>,
    maxrange: Option<String>,
    attackrange: Option<String>,
    moverestrict: Option<String>,
    defaultmode: Option<String>,
    vislevel: Option<String>,
    hunt_type: Option<String>,
    check_nottoostrong: Option<String>,
    check_vis: Option<String>,
    find_newmode: Option<String>,
    loc_collision: hunter_loc_collision::LocCollision,
    loc_params: HashMap<String, String>,
}

fn ingest_named_config(text: &str, out: &mut HashMap<String, NamedConfig>) {
    let mut header: Option<String> = None;
    let mut cur = NamedConfig::default();
    let flush = |header: &mut Option<String>,
                 cur: &mut NamedConfig,
                 out: &mut HashMap<String, NamedConfig>| {
        if let Some(name) = header.take() {
            out.entry(name).or_insert(std::mem::take(cur));
        }
    };
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(name) = named_header(line) {
            flush(&mut header, &mut cur, out);
            header = Some(name.to_string());
            continue;
        }
        if header.is_none() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "name" => cur.name = value.to_string(),
            "category" => cur.category = Some(value.to_string()),
            "huntmode" => cur.huntmode = Some(value.trim().to_string()),
            "huntrange" => cur.huntrange = Some(value.trim().to_string()),
            "wanderrange" => cur.wanderrange = Some(value.trim().to_string()),
            "maxrange" => cur.maxrange = Some(value.trim().to_string()),
            "attackrange" => cur.attackrange = Some(value.trim().to_string()),
            "moverestrict" => cur.moverestrict = Some(value.trim().to_string()),
            "defaultmode" => cur.defaultmode = Some(value.trim().to_string()),
            "vislevel" => cur.vislevel = Some(value.trim().to_string()),
            "type" => cur.hunt_type = Some(value.trim().to_string()),
            "check_nottoostrong" => cur.check_nottoostrong = Some(value.trim().to_string()),
            "check_vis" => cur.check_vis = Some(value.trim().to_string()),
            "find_newmode" => cur.find_newmode = Some(value.trim().to_string()),
            "width" => cur.loc_collision.width = Some(value.trim().to_string()),
            "length" => cur.loc_collision.length = Some(value.trim().to_string()),
            "blockwalk" => cur.loc_collision.blockwalk = value.trim() != "no",
            "blockrange" => cur.loc_collision.blockrange = value.trim() != "no",
            "breakroutefinding" => cur.loc_collision.breakroutefinding = value.trim() == "yes",
            "param" => {
                if let Some((key, value)) = value.split_once(',') {
                    cur.loc_params
                        .insert(key.trim().to_string(), value.trim().to_string());
                }
            }
            key if key.starts_with("op") && key.len() == 3 => {
                if let Some(slot) = key.as_bytes().get(2).and_then(|b| {
                    let n = b.wrapping_sub(b'1');
                    (n < 5).then_some(n as usize)
                }) {
                    cur.ops[slot] = Some(value.to_string());
                }
            }
            _ => {}
        }
    }
    flush(&mut header, &mut cur, out);
}

fn named_header(line: &str) -> Option<&str> {
    line.strip_prefix('[')?.strip_suffix(']')
}

struct ScriptFile {
    rel: String,
    restricted: bool,
    blocks: Vec<ScriptBlock>,
}

struct ScriptBlock {
    kind: String,
    name: String,
    params: Vec<String>,
    labels: Vec<(String, Vec<String>)>,
    proc_calls: Vec<(String, Vec<String>)>,
    gosub_calls: Vec<Vec<String>>,
    mode_changes: Vec<String>,
    loc_changes: Vec<String>,
    loc_deletes: bool,
    loc_adds: Vec<Vec<String>>,
    mentions_openbank: bool,
    has_dialogue: bool,
    has_members: bool,
}

type ScriptBlockIndex<'a> = HashMap<(&'a str, &'a str), Vec<&'a ScriptBlock>>;
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct HunterAttackStyles {
    pub melee: bool,
    pub ap: bool,
}

#[derive(Debug, Clone, Copy)]
enum HunterAttackStyle {
    Melee,
    Ap,
}

impl HunterAttackStyles {
    fn include(&mut self, style: HunterAttackStyle) {
        match style {
            HunterAttackStyle::Melee => self.melee = true,
            HunterAttackStyle::Ap => self.ap = true,
        }
    }
}

struct ScriptTree {
    npc_cfg: HashMap<String, NamedConfig>,
    loc_cfg: HashMap<String, NamedConfig>,
    hunt_cfg: HashMap<String, NamedConfig>,
    files: Vec<ScriptFile>,
}
fn load_script_tree(content_root: &Path) -> Result<ScriptTree, String> {
    let mut npc_cfg = HashMap::new();
    let mut loc_cfg = HashMap::new();
    let mut hunt_cfg = HashMap::new();
    let mut files = Vec::new();
    visit_script_tree(
        content_root,
        &content_root.join("scripts"),
        &mut |rel, path| {
            let ext = path.extension().and_then(|s| s.to_str());
            match ext {
                Some("npc") => {
                    if let Ok(text) = std::fs::read_to_string(&path) {
                        ingest_named_config(&text, &mut npc_cfg);
                    }
                }
                Some("loc") => {
                    if let Ok(text) = std::fs::read_to_string(&path) {
                        ingest_named_config(&text, &mut loc_cfg);
                    }
                }
                Some("hunt") => {
                    if let Ok(text) = std::fs::read_to_string(&path) {
                        ingest_named_config(&text, &mut hunt_cfg);
                    }
                }
                Some("rs2") => {
                    if let Ok(text) = std::fs::read_to_string(&path) {
                        files.push(ScriptFile {
                            restricted: rel.contains("/tutorial/"),
                            blocks: parse_rs2_blocks(&text),
                            rel,
                        });
                    }
                }
                _ => {}
            }
        },
    );
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(ScriptTree {
        npc_cfg,
        loc_cfg,
        hunt_cfg,
        files,
    })
}

/// Engine `MoveRestrict`, by its `.npc` config name (`NpcConfig.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MoveRestrict {
    Normal,
    Blocked,
    BlockedNormal,
    Indoors,
    Outdoors,
    Nomove,
    Passthru,
}

impl MoveRestrict {
    fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "normal" => Self::Normal,
            "blocked" => Self::Blocked,
            "blocked+normal" => Self::BlockedNormal,
            "indoors" => Self::Indoors,
            "outdoors" => Self::Outdoors,
            "nomove" => Self::Nomove,
            "passthru" => Self::Passthru,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct HunterDefinition {
    pub npc_id: i32,
    pub id: String,
    pub display_name: String,
    pub size: i32,
    pub vislevel: i32,
    pub vis_off: bool,
    pub huntrange: i32,
    pub wanderrange: i32,
    pub maxrange: i32,
    pub attackrange: i32,
    pub move_restrict: MoveRestrict,
    pub never_wanders: bool,
    pub check_nottoostrong: String,
    pub check_lineofsight: bool,
    pub find_newmode: String,
    pub attack_styles: HunterAttackStyles,
}

impl HunterDefinition {
    /// `moverestrict=nomove`: the engine never walks this NPC.
    pub fn stationary(&self) -> bool {
        self.move_restrict == MoveRestrict::Nomove
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct HunterSpawn {
    pub npc_id: i32,
    pub x: i32,
    pub z: i32,
    pub level: u8,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct OpenableDoor {
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub shape: u8,
    pub rotation: u8,
}

#[derive(Debug)]
pub(crate) struct HunterBakeInputs {
    pub definitions: Vec<HunterDefinition>,
    pub spawns: Vec<HunterSpawn>,
    pub openable_doors: Vec<OpenableDoor>,
    /// Placements of the open state of a door config: a player can close
    /// them, so their current walls are not permanent either.
    pub opened_doors: Vec<OpenableDoor>,
    pub total_npc_spawns: usize,
}

pub(crate) fn collect_hunter_inputs(
    content_root: &Path,
    npc_types: &[NpcType],
    door_ids: &HashSet<i32>,
    opened_door_ids: &HashSet<i32>,
) -> Result<HunterBakeInputs, String> {
    let mut tree = load_script_tree(content_root)?;
    load_unpacked_zone_configs(content_root, &mut tree)?;
    let npc_ids = pack_ids(content_root, "npc.pack");
    bind_pack_ids(&mut tree.npc_cfg, &npc_ids);

    let mut candidates = Vec::new();
    for (alias, config) in &tree.npc_cfg {
        let Some(npc_id) = config.packed_id else {
            continue;
        };
        let Some(mode_name) = config.huntmode.as_deref() else {
            continue;
        };
        let mode = tree.hunt_cfg.get(mode_name).ok_or_else(|| {
            format!("hunter mode {mode_name} referenced by NPC {alias} is missing")
        })?;
        if mode
            .hunt_type
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("player"))
        {
            candidates.push((npc_id, alias, config, mode));
        }
    }
    candidates.sort_by(|(a_id, a_name, _, _), (b_id, b_name, _, _)| {
        a_id.cmp(b_id).then_with(|| a_name.cmp(b_name))
    });

    let constants = integer_constants(content_root);
    let script_blocks = index_script_blocks(&tree.files);
    let hunter_ai_blocks = index_hunter_ai_blocks(&tree.files);
    let mut definitions = Vec::with_capacity(candidates.len());
    let mut hunter_ids = HashSet::with_capacity(candidates.len());
    let mut seen_ids = HashSet::with_capacity(candidates.len());
    for (npc_id, alias, config, mode) in candidates {
        if !seen_ids.insert(npc_id) {
            return Err(format!(
                "multiple hunter configs resolve to NPC id {npc_id}"
            ));
        }
        let npc = entity_npc(npc_types, npc_id).ok_or_else(|| {
            format!("hunter NPC {alias} ({npc_id}) is absent from the client cache")
        })?;
        if npc.vislevel < 0 {
            return Err(format!(
                "hunter NPC {alias} ({npc_id}) has no client combat level"
            ));
        }
        let range = |field: &str, value: Option<&String>, default| {
            let parsed = match value {
                None => default,
                Some(value) if value.starts_with('^') => {
                    resolve_integer_constant(&constants, alias, field, value)?
                }
                Some(value) => value
                    .parse::<i32>()
                    .map_err(|_| format!("hunter NPC {alias} has invalid {field}={value:?}"))?,
            };
            if !(0..=32_767).contains(&parsed) {
                return Err(format!(
                    "hunter NPC {alias} has out-of-range {field}={parsed}"
                ));
            }
            Ok(parsed)
        };
        let huntrange = range("huntrange", config.huntrange.as_ref(), 0)?;
        let wanderrange = range("wanderrange", config.wanderrange.as_ref(), 5)?;
        let maxrange =
            range("maxrange", config.maxrange.as_ref(), wanderrange + 2)?.max(wanderrange);
        let attackrange = range("attackrange", config.attackrange.as_ref(), 0)?;
        let move_restrict = match config.moverestrict.as_deref() {
            None => MoveRestrict::Normal,
            Some(name) => MoveRestrict::parse(name)
                .ok_or_else(|| format!("hunter NPC {alias} has unsupported moverestrict={name}"))?,
        };
        let never_wanders = move_restrict == MoveRestrict::Nomove
            || config
                .defaultmode
                .as_deref()
                .is_some_and(|mode| mode.eq_ignore_ascii_case("none"));
        let display_name = if npc.name.is_empty() {
            alias.clone()
        } else {
            npc.name.clone()
        };
        let find_newmode = mode.find_newmode.clone().unwrap_or_else(|| "none".into());
        let attack_styles = collect_hunter_attack_styles(
            alias,
            config.category.as_deref(),
            &find_newmode,
            &script_blocks,
            &hunter_ai_blocks,
        );
        definitions.push(HunterDefinition {
            npc_id,
            id: alias.clone(),
            display_name,
            size: npc.size,
            vislevel: npc.vislevel,
            vis_off: config
                .vislevel
                .as_deref()
                .is_some_and(|level| level.eq_ignore_ascii_case("hide")),
            huntrange,
            wanderrange,
            maxrange,
            attackrange,
            move_restrict,
            never_wanders,
            check_nottoostrong: mode
                .check_nottoostrong
                .clone()
                .unwrap_or_else(|| "off".into()),
            check_lineofsight: mode
                .check_vis
                .as_deref()
                .is_some_and(|vis| vis.eq_ignore_ascii_case("lineofsight")),
            find_newmode,
            attack_styles,
        });
        hunter_ids.insert(npc_id);
    }

    let movable =
        hunter_loc_collision::movable_locs(&tree, content_root, door_ids, opened_door_ids);
    let (.., total_npc_spawns, npc_hits, loc_hits) =
        scan_maps(content_root, &hunter_ids, &movable.scanned_ids())?;
    let spawns = npc_hits
        .into_iter()
        .flat_map(|(npc_id, hits)| {
            hits.into_iter().map(move |hit| HunterSpawn {
                npc_id,
                x: hit.x,
                z: hit.z,
                level: hit.plane,
            })
        })
        .collect();
    let mut openable_doors = Vec::new();
    let mut opened_doors = Vec::new();
    for (loc_id, hits) in loc_hits {
        for hit in hits {
            if !movable.contains(loc_id, hit.shape) {
                continue;
            }
            let level = game_plane(i32::from(hit.plane), hit.link_below)
                .ok_or_else(|| "door placement has an invalid game plane".to_string())?;
            let door = OpenableDoor {
                x: hit.x,
                z: hit.z,
                level,
                shape: hit.shape,
                rotation: hit.rotation,
            };
            if movable.closed.contains(&loc_id) {
                openable_doors.push(door);
            } else {
                opened_doors.push(door);
            }
        }
    }
    Ok(HunterBakeInputs {
        definitions,
        spawns,
        openable_doors,
        opened_doors,
        total_npc_spawns,
    })
}

fn index_script_blocks(files: &[ScriptFile]) -> ScriptBlockIndex<'_> {
    let mut blocks = HashMap::new();
    for file in files {
        for block in &file.blocks {
            blocks
                .entry((block.kind.as_str(), block.name.as_str()))
                .or_insert_with(Vec::new)
                .push(block);
        }
    }
    blocks
}

fn index_hunter_ai_blocks(files: &[ScriptFile]) -> HashMap<&str, Vec<&ScriptBlock>> {
    let mut blocks = HashMap::new();
    for file in files {
        for block in &file.blocks {
            if block.kind.starts_with("ai_") {
                blocks
                    .entry(block.name.as_str())
                    .or_insert_with(Vec::new)
                    .push(block);
            }
        }
    }
    blocks
}

fn collect_hunter_attack_styles(
    alias: &str,
    category: Option<&str>,
    initial_mode: &str,
    blocks: &ScriptBlockIndex<'_>,
    ai_blocks: &HashMap<&str, Vec<&ScriptBlock>>,
) -> HunterAttackStyles {
    let mut styles = HunterAttackStyles::default();
    if let Some(style) = hunter_attack_style(&initial_mode.to_ascii_lowercase()) {
        styles.include(style);
    }
    let category_name = category.map(|category| format!("_{category}"));
    let mut reachable: Vec<(&ScriptBlock, HashMap<String, String>)> = Vec::new();
    // Missing type and category triggers fall back to the engine's global `_` handler.
    for name in std::iter::once(alias)
        .chain(category_name.as_deref())
        .chain(std::iter::once("_"))
    {
        if let Some(rows) = ai_blocks.get(name) {
            reachable.extend(rows.iter().map(|block| (*block, HashMap::new())));
        }
    }
    let mut seen_blocks = HashSet::new();

    while let Some((block, bindings)) = reachable.pop() {
        let mut binding_key: Vec<_> = bindings
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        binding_key.sort_unstable();
        let identity = block as *const ScriptBlock;
        if !seen_blocks.insert((identity, binding_key)) {
            continue;
        }
        if let Some(style) = block.kind.strip_prefix("ai_").and_then(hunter_attack_style) {
            styles.include(style);
        }

        for raw_mode in &block.mode_changes {
            let mode = substitute(raw_mode, &bindings);
            let mode = mode.trim().trim_matches('"').to_ascii_lowercase();
            if let Some(style) = hunter_attack_style(&mode) {
                styles.include(style);
            } else if !mode.is_empty() && !is_script_identifier(&mode) {
                // An unresolved expression can select either attack mode.
                styles.melee = true;
                styles.ap = true;
            }
        }

        for (label, _) in &block.labels {
            if let Some(rows) = blocks.get(&("label", label.as_str())) {
                reachable.extend(rows.iter().map(|nested| (*nested, bindings.clone())));
            }
        }
        for (proc, args) in &block.proc_calls {
            push_hunter_proc_blocks(proc, args, &bindings, blocks, &mut reachable);
        }
        for args in &block.gosub_calls {
            let Some(proc) = args.first() else {
                continue;
            };
            let call_args = args.get(1..).unwrap_or_default();
            push_hunter_proc_blocks(proc, call_args, &bindings, blocks, &mut reachable);
            if let Some(rows) = blocks.get(&("label", proc.as_str())) {
                reachable.extend(rows.iter().map(|nested| (*nested, bindings.clone())));
            }
        }
    }
    styles
}

fn hunter_attack_style(mode: &str) -> Option<HunterAttackStyle> {
    if mode.starts_with("opplayer") {
        Some(HunterAttackStyle::Melee)
    } else if mode.starts_with("applayer") {
        Some(HunterAttackStyle::Ap)
    } else {
        None
    }
}

fn is_script_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(ch) if ch.is_ascii_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn push_hunter_proc_blocks<'a>(
    proc: &str,
    args: &[String],
    bindings: &HashMap<String, String>,
    blocks: &ScriptBlockIndex<'a>,
    reachable: &mut Vec<(&'a ScriptBlock, HashMap<String, String>)>,
) {
    let Some(rows) = blocks.get(&("proc", proc)) else {
        return;
    };
    let bound: Vec<String> = args.iter().map(|arg| substitute(arg, bindings)).collect();
    for block in rows {
        reachable.push((*block, bind_params(&block.params, &bound)));
    }
}

fn load_unpacked_zone_configs(content_root: &Path, tree: &mut ScriptTree) -> Result<(), String> {
    fn visit(dir: &Path, tree: &mut ScriptTree) -> Result<(), String> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("scripts {}: {error}", dir.display())),
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name();
                if name == "_test" || name == ".git" {
                    continue;
                }
                visit(&path, tree)?;
                continue;
            }
            let target = match path.extension().and_then(|ext| ext.to_str()) {
                Some("npc") => &mut tree.npc_cfg,
                Some("hunt") => &mut tree.hunt_cfg,
                Some("loc") => &mut tree.loc_cfg,
                _ => continue,
            };
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("config {}: {error}", path.display()))?;
            ingest_named_config(&text, target);
        }
        Ok(())
    }

    visit(&content_root.join("scripts").join("_unpack"), tree)
}

fn parse_rs2_blocks(text: &str) -> Vec<ScriptBlock> {
    let mut blocks = Vec::new();
    let mut header: Option<(String, String, Vec<String>)> = None;
    let mut body = String::new();
    let flush = |header: &mut Option<(String, String, Vec<String>)>,
                 body: &mut String,
                 blocks: &mut Vec<ScriptBlock>| {
        if let Some((kind, name, params)) = header.take() {
            blocks.push(compact_block(kind, name, params, &std::mem::take(body)));
        }
    };
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if let Some((kind, name)) = parse_rs2_header(line) {
            flush(&mut header, &mut body, &mut blocks);
            let rest = line
                .find(']')
                .map(|end| line[end + 1..].trim())
                .unwrap_or("");
            let (params, rest) = split_signature(rest);
            header = Some((kind, name, params));
            if !rest.is_empty() {
                body.push_str(rest);
                body.push('\n');
            }
            continue;
        }
        if header.is_some() {
            body.push_str(line);
            body.push('\n');
        }
    }
    flush(&mut header, &mut body, &mut blocks);
    blocks
}

fn compact_block(kind: String, name: String, params: Vec<String>, body: &str) -> ScriptBlock {
    let mut labels = at_names(body);
    labels.extend(multi_labels(body));
    ScriptBlock {
        kind,
        name,
        params,
        labels,
        proc_calls: extract_proc_calls(body),
        gosub_calls: parsed_call_args(body, "gosub"),
        mode_changes: parsed_call_args(body, "npc_setmode")
            .into_iter()
            .filter_map(|args| args.into_iter().next())
            .collect(),
        loc_changes: all_call_args(body, "loc_change")
            .into_iter()
            .filter_map(|args| args.into_iter().next())
            .collect(),
        loc_deletes: !parsed_call_args(body, "loc_del").is_empty(),
        loc_adds: parsed_call_args(body, "loc_add"),
        mentions_openbank: body_mentions_openbank(body),
        has_dialogue: body_has_dialogue(body),
        has_members: body_has_members(body),
    }
}

fn parsed_call_args(body: &str, call_name: &str) -> Vec<Vec<String>> {
    let bytes = body.as_bytes();
    let mut calls = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            index = skip_quoted_string(bytes, index);
            continue;
        }
        if bytes[index].is_ascii_alphabetic() || bytes[index] == b'_' {
            let start = index;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            if &body[start..index] == call_name {
                let mut open = index;
                while bytes
                    .get(open)
                    .is_some_and(|byte| byte.is_ascii_whitespace())
                {
                    open += 1;
                }
                if bytes.get(open) == Some(&b'(') {
                    if let Some(args) = parse_args(&body[open + 1..]) {
                        calls.push(args);
                    }
                }
            }
            continue;
        }
        index += 1;
    }
    calls
}

fn split_signature(rest: &str) -> (Vec<String>, &str) {
    let rest = rest.trim_start();
    if !rest.starts_with('(') {
        return (Vec::new(), rest);
    }
    let mut depth = 0i32;
    for (index, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    let params = rest[1..index]
                        .split(',')
                        .filter_map(|part| {
                            part.split_whitespace()
                                .find(|token| token.starts_with('$'))
                                .map(str::to_string)
                        })
                        .collect();
                    return (params, rest[index + 1..].trim_start());
                }
            }
            _ => {}
        }
    }
    (Vec::new(), rest)
}

fn parse_rs2_header(line: &str) -> Option<(String, String)> {
    let start = line.strip_prefix('[')?;
    let end = start.find(']')?;
    let inner = &start[..end];
    let mut parts = inner.splitn(2, ',');
    let kind = parts.next()?.trim().to_string();
    let name = parts.next().unwrap_or("").trim().to_string();
    Some((kind, name))
}

fn strip_comment(line: &str) -> &str {
    match line.find("//") {
        Some(index) => &line[..index],
        None => line,
    }
}

struct BankAnalysis {
    npc_ids: BTreeSet<i32>,
    loc_ids: BTreeSet<i32>,
    npc_services: BTreeMap<i32, Vec<HandlerService>>,
    loc_services: BTreeMap<i32, Vec<HandlerService>>,
    transitions: Vec<(i32, i32)>,
    transitions_from: BTreeMap<i32, BTreeSet<i32>>,
    transition_files: BTreeMap<(i32, i32), String>,
    unresolved: BTreeMap<String, Vec<String>>,
}

#[derive(Clone)]
struct HandlerService {
    reference: String,
    trigger: ServiceTrigger,
    eligibility: Eligibility,
}

fn analyse_bank_handlers(
    scripts: &[ScriptFile],
    npc_ids: &HashMap<String, i32>,
    loc_ids: &HashMap<String, i32>,
    npc_cfg: &HashMap<String, NamedConfig>,
    loc_cfg: &HashMap<String, NamedConfig>,
) -> BankAnalysis {
    let mut blocks: HashMap<(&str, &str), Vec<(&ScriptFile, &ScriptBlock)>> = HashMap::new();
    for file in scripts {
        for block in &file.blocks {
            blocks
                .entry((block.kind.as_str(), block.name.as_str()))
                .or_default()
                .push((file, block));
        }
    }
    let mut analysis = BankAnalysis {
        npc_ids: BTreeSet::new(),
        loc_ids: BTreeSet::new(),
        npc_services: BTreeMap::new(),
        loc_services: BTreeMap::new(),
        transitions: Vec::new(),
        transitions_from: BTreeMap::new(),
        transition_files: BTreeMap::new(),
        unresolved: BTreeMap::new(),
    };
    let mut openbank_memo = HashMap::new();
    for file in scripts {
        for block in &file.blocks {
            if let Some(slot) = op_slot(&block.kind) {
                if reaches_openbank(block, &blocks, &mut openbank_memo) {
                    let eligibility = if file.restricted {
                        Eligibility::Restricted
                    } else if block.has_dialogue || block.has_members {
                        Eligibility::Conditional
                    } else {
                        Eligibility::Unknown
                    };
                    let trigger = if eligibility == Eligibility::Conditional && block.has_dialogue {
                        ServiceTrigger::Dialogue
                    } else {
                        ServiceTrigger::Operation {
                            slot: OperationSlot::new(slot).unwrap_or(
                                OperationSlot::new(1).expect("Operation slot 1 is valid"),
                            ),
                        }
                    };
                    let service = HandlerService {
                        reference: format!("{}:{},{}", file.rel, block.kind, block.name),
                        trigger,
                        eligibility,
                    };
                    record_handler(
                        &block.kind,
                        &block.name,
                        service,
                        npc_ids,
                        loc_ids,
                        npc_cfg,
                        loc_cfg,
                        &mut analysis,
                    );
                }
            }
            record_transitions(file, block, loc_ids, &blocks, &mut analysis);
        }
    }
    analysis
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keeps NPC and loc identities and configs explicit while recording a handler."
)]
fn record_handler(
    kind: &str,
    name: &str,
    service: HandlerService,
    npc_ids: &HashMap<String, i32>,
    loc_ids: &HashMap<String, i32>,
    npc_cfg: &HashMap<String, NamedConfig>,
    loc_cfg: &HashMap<String, NamedConfig>,
    analysis: &mut BankAnalysis,
) {
    let npc = kind.contains("npc");
    let ids = if npc { npc_ids } else { loc_ids };
    let cfgs = if npc { npc_cfg } else { loc_cfg };
    let resolved = resolve_targets(name, ids, cfgs);
    if resolved.is_empty() {
        analysis
            .unresolved
            .entry(service.reference)
            .or_default()
            .push(name.to_string());
        return;
    }
    for id in resolved {
        if npc {
            analysis.npc_ids.insert(id);
            analysis
                .npc_services
                .entry(id)
                .or_default()
                .push(service.clone());
        } else {
            analysis.loc_ids.insert(id);
            analysis
                .loc_services
                .entry(id)
                .or_default()
                .push(service.clone());
        }
    }
}

fn resolve_targets(
    name: &str,
    ids: &HashMap<String, i32>,
    cfgs: &HashMap<String, NamedConfig>,
) -> Vec<i32> {
    if let Some(category) = name.strip_prefix('_') {
        return cfgs
            .iter()
            .filter(|(_, cfg)| cfg.category.as_deref() == Some(category))
            .filter_map(|(alias, _)| ids.get(alias).copied())
            .collect();
    }
    if let Some(id) = ids.get(name).copied() {
        return vec![id];
    }
    if let Some(id) = name
        .strip_prefix("loc_")
        .or_else(|| name.strip_prefix("npc_"))
        .and_then(|id| id.parse().ok())
    {
        if ids.values().any(|packed| *packed == id) {
            return vec![id];
        }
    }
    Vec::new()
}

fn record_transitions<'a>(
    file: &'a ScriptFile,
    block: &'a ScriptBlock,
    loc_ids: &HashMap<String, i32>,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    analysis: &mut BankAnalysis,
) {
    if !block.kind.starts_with("oploc") && !block.kind.starts_with("aploc") {
        return;
    }
    let Some(from) = loc_ids.get(&block.name).copied().or_else(|| {
        block
            .name
            .strip_prefix("loc_")
            .and_then(|id| id.parse().ok())
            .filter(|id| loc_ids.values().any(|packed| packed == id))
    }) else {
        return;
    };
    let mut seen = HashSet::new();
    let targets = loc_change_targets(block, &HashMap::new(), blocks, true, &mut seen);
    for target in targets {
        let Some(to) = resolve_loc_name(&target, loc_ids) else {
            continue;
        };
        analysis.transitions.push((from, to));
        analysis
            .transitions_from
            .entry(from)
            .or_default()
            .insert(to);
        analysis
            .transition_files
            .entry((from, to))
            .or_insert_with(|| file.rel.clone());
    }
}

fn loc_change_targets<'a>(
    block: &'a ScriptBlock,
    bindings: &HashMap<String, String>,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    follow_procs: bool,
    seen: &mut HashSet<(&'a str, &'a str)>,
) -> Vec<String> {
    if !seen.insert((block.kind.as_str(), block.name.as_str())) {
        return Vec::new();
    }
    let mut targets = Vec::new();
    for raw in &block.loc_changes {
        targets.push(substitute(raw, bindings));
    }
    for (label, _) in &block.labels {
        if let Some(next) = blocks.get(&("label", label.as_str())) {
            for (_, nested) in next {
                targets.extend(loc_change_targets(nested, bindings, blocks, false, seen));
            }
        }
    }
    if follow_procs {
        for (proc, args) in &block.proc_calls {
            let Some(next) = blocks.get(&("proc", proc.as_str())) else {
                continue;
            };
            for (_, nested) in next {
                let bound: Vec<String> = args.iter().map(|arg| substitute(arg, bindings)).collect();
                let nested_bindings = bind_params(&nested.params, &bound);
                targets.extend(loc_change_targets(
                    nested,
                    &nested_bindings,
                    blocks,
                    false,
                    seen,
                ));
            }
        }
    }
    targets
}

fn bind_params(params: &[String], args: &[String]) -> HashMap<String, String> {
    params
        .iter()
        .zip(args.iter())
        .map(|(param, arg)| (param.clone(), arg.clone()))
        .collect()
}

fn substitute(arg: &str, bindings: &HashMap<String, String>) -> String {
    let mut out = arg.trim().to_string();
    for (param, value) in bindings {
        if out == *param {
            return value.clone();
        }
        out = out.replace(param, value);
    }
    out
}

fn all_call_args(body: &str, func: &str) -> Vec<Vec<String>> {
    let needle = format!("{func}(");
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(pos) = rest.find(&needle) {
        if let Some(args) = parse_args(&rest[pos + needle.len()..]) {
            out.push(args);
        }
        rest = &rest[pos + needle.len()..];
    }
    out
}

fn resolve_loc_name(name: &str, loc_ids: &HashMap<String, i32>) -> Option<i32> {
    let name = name.trim();
    if let Some(id) = loc_ids.get(name) {
        return Some(*id);
    }
    name.strip_prefix("loc_")
        .and_then(|id| id.parse().ok())
        .filter(|id| loc_ids.values().any(|packed| packed == id))
}

fn reaches_openbank<'a>(
    start: &'a ScriptBlock,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    memo: &mut HashMap<(&'a str, &'a str), bool>,
) -> bool {
    reaches_openbank_inner(start, blocks, memo, &mut HashSet::new())
}

fn reaches_openbank_inner<'a>(
    block: &'a ScriptBlock,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    memo: &mut HashMap<(&'a str, &'a str), bool>,
    visiting: &mut HashSet<(&'a str, &'a str)>,
) -> bool {
    let key = (block.kind.as_str(), block.name.as_str());
    if let Some(hit) = memo.get(&key) {
        return *hit;
    }
    if !visiting.insert(key) {
        return false;
    }
    let hit = (block.kind == "label" && block.name == "openbank")
        || block.mentions_openbank
        || block.labels.iter().any(|(label, _)| {
            blocks
                .get(&("label", label.as_str()))
                .into_iter()
                .flatten()
                .any(|(_, nested)| reaches_openbank_inner(nested, blocks, memo, visiting))
        });
    visiting.remove(&key);
    memo.insert(key, hit);
    hit
}

fn body_mentions_openbank(body: &str) -> bool {
    body.contains("@openbank") || body.contains("~openbank(")
}

fn body_has_dialogue(body: &str) -> bool {
    body.contains("~p_choice")
        || body.contains("@multi")
        || body.contains("~chatnpc")
        || body.contains("~chatplayer")
        || body.contains("~chatnpcrange")
}

fn body_has_members(body: &str) -> bool {
    body.contains("map_members")
}

fn op_slot(kind: &str) -> Option<u8> {
    let rest = kind
        .strip_prefix("opnpc")
        .or_else(|| kind.strip_prefix("apnpc"))
        .or_else(|| kind.strip_prefix("oploc"))
        .or_else(|| kind.strip_prefix("aploc"))?;
    rest.parse().ok().filter(|slot| (1..=5).contains(slot))
}

fn skip_quoted_string(bytes: &[u8], mut index: usize) -> usize {
    index += 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = (index + 2).min(bytes.len()),
            b'"' => {
                index += 1;
                break;
            }
            _ => index += 1,
        }
    }
    index
}

fn at_names(body: &str) -> Vec<(String, Vec<String>)> {
    let mut names = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i = skip_quoted_string(bytes, i);
            continue;
        }
        if bytes[i] == b'@' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end > start {
                let args = bytes
                    .get(end)
                    .filter(|byte| **byte == b'(')
                    .and_then(|_| parse_args(&body[end + 1..]))
                    .unwrap_or_default();
                names.push((body[start..end].to_string(), args));
            }
            i = end;
        } else {
            i += 1;
        }
    }
    names
}

fn extract_proc_calls(body: &str) -> Vec<(String, Vec<String>)> {
    let mut calls = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i = skip_quoted_string(bytes, i);
            continue;
        }
        if bytes[i] == b'~' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end > start {
                let mut open = end;
                while bytes
                    .get(open)
                    .is_some_and(|byte| byte.is_ascii_whitespace())
                {
                    open += 1;
                }
                let args = if bytes.get(open) == Some(&b'(') {
                    parse_args(&body[open + 1..]).unwrap_or_default()
                } else {
                    Vec::new()
                };
                calls.push((body[start..end].to_string(), args));
                i = end;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    calls
}

fn multi_labels(body: &str) -> Vec<(String, Vec<String>)> {
    let mut labels = Vec::new();
    for n in 2..=5 {
        let name = format!("@multi{n}");
        if let Some(args) = first_call_args(body, &name) {
            for (index, arg) in args.iter().enumerate() {
                if index % 2 == 1 {
                    let ident = arg.trim();
                    if ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && ident.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    {
                        labels.push((ident.to_string(), Vec::new()));
                    }
                }
            }
        }
    }
    labels
}

fn first_call_args(body: &str, func: &str) -> Option<Vec<String>> {
    let needle = format!("{func}(");
    let pos = body.find(&needle)?;
    parse_args(&body[pos + needle.len()..])
}

fn parse_args(after_open: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut in_str = false;
    for ch in after_open.chars() {
        match ch {
            '"' if !in_str => in_str = true,
            '"' if in_str => in_str = false,
            '(' if !in_str => {
                depth += 1;
                cur.push(ch);
            }
            ')' if !in_str && depth == 0 => {
                let arg = cur.trim();
                if !arg.is_empty() || !args.is_empty() {
                    args.push(arg.to_string());
                }
                return Some(args);
            }
            ')' if !in_str => {
                depth -= 1;
                cur.push(ch);
            }
            ',' if !in_str && depth == 0 => {
                args.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    None
}

struct NpcHit {
    x: i32,
    z: i32,
    plane: u8,
    #[cfg(test)]
    link_below: bool,
}

struct LocHit {
    x: i32,
    z: i32,
    plane: u8,
    shape: u8,
    rotation: u8,
    link_below: bool,
}

#[expect(
    clippy::type_complexity,
    reason = "The scan returns both counters and both content-indexed hit collections."
)]
fn scan_maps(
    content_root: &Path,
    interesting_npcs: &HashSet<i32>,
    interesting_locs: &HashSet<i32>,
) -> Result<
    (
        usize,
        usize,
        BTreeMap<i32, Vec<NpcHit>>,
        BTreeMap<i32, Vec<LocHit>>,
    ),
    String,
> {
    let dir = content_root.join("maps");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) => return Err(format!("maps {}: {e}", dir.display())),
    };
    let mut npc_hits: BTreeMap<i32, Vec<NpcHit>> = BTreeMap::new();
    let mut loc_hits: BTreeMap<i32, Vec<LocHit>> = BTreeMap::new();
    let mut map_count = 0usize;
    let mut total_npc_spawns = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some((mx, mz)) = mapsquare_coords(name) else {
            continue;
        };
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("map {}: {e}", path.display()))?;
        map_count += 1;
        total_npc_spawns += collect_hits_from_map(
            mx,
            mz,
            &text,
            interesting_npcs,
            interesting_locs,
            &mut npc_hits,
            &mut loc_hits,
        );
    }
    for hits in npc_hits.values_mut() {
        hits.sort_by_key(|hit| (hit.plane, hit.x, hit.z));
    }
    for hits in loc_hits.values_mut() {
        hits.sort_by_key(|hit| (hit.plane, hit.x, hit.z, hit.shape, hit.rotation));
    }
    Ok((map_count, total_npc_spawns, npc_hits, loc_hits))
}

fn collect_hits_from_map(
    mx: i32,
    mz: i32,
    text: &str,
    interesting_npcs: &HashSet<i32>,
    interesting_locs: &HashSet<i32>,
    npc_hits: &mut BTreeMap<i32, Vec<NpcHit>>,
    loc_hits: &mut BTreeMap<i32, Vec<LocHit>>,
) -> usize {
    let mut section = None;
    let mut link_below = [0u64; 64];
    let mut pending_npcs = Vec::new();
    let mut pending_locs = Vec::new();
    let mut total_npc_spawns = 0usize;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = section_name(line) {
            section = Some(name);
            continue;
        }
        match section {
            Some("MAP") => {
                if line.as_bytes().first() != Some(&b'1') {
                    continue;
                }
                let Some((level, x, z, flags)) = parse_map_line(line) else {
                    continue;
                };
                if level == 1 && flags & 2 != 0 && x < 64 && z < 64 {
                    link_below[z] |= 1u64 << x;
                }
            }
            Some("NPC") => {
                let Some((plane, lx, lz, id)) = parse_npc_line(line) else {
                    continue;
                };
                total_npc_spawns += 1;
                if interesting_npcs.contains(&id) {
                    pending_npcs.push((plane, lx, lz, id));
                }
            }
            Some("LOC") => {
                if interesting_locs.is_empty() {
                    continue;
                }
                let Some(id) = loc_line_id(line) else {
                    continue;
                };
                if !interesting_locs.contains(&id) {
                    continue;
                }
                let Some((plane, lx, lz, id, shape, rotation)) = parse_loc_line(line) else {
                    continue;
                };
                pending_locs.push((plane, lx, lz, id, shape, rotation));
            }
            _ => {}
        }
    }
    for (plane, lx, lz, id) in pending_npcs {
        #[cfg(test)]
        let linked = link_below[lz as usize] & (1u64 << lx as usize) != 0;
        npc_hits.entry(id).or_default().push(NpcHit {
            x: mx * 64 + lx,
            z: mz * 64 + lz,
            plane,
            #[cfg(test)]
            link_below: linked,
        });
    }
    for (plane, lx, lz, id, shape, rotation) in pending_locs {
        let linked = link_below[lz as usize] & (1u64 << lx as usize) != 0;
        if game_plane(i32::from(plane), linked).is_none() {
            continue;
        }
        loc_hits.entry(id).or_default().push(LocHit {
            x: mx * 64 + lx,
            z: mz * 64 + lz,
            plane,
            shape,
            rotation,
            link_below: linked,
        });
    }
    total_npc_spawns
}

fn loc_line_id(line: &str) -> Option<i32> {
    line.split_once(':')?
        .1
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn mapsquare_coords(name: &str) -> Option<(i32, i32)> {
    let rest = name.strip_prefix('m')?.strip_suffix(".jm2")?;
    let (x, z) = rest.split_once('_')?;
    Some((x.parse().ok()?, z.parse().ok()?))
}

fn section_name(line: &str) -> Option<&str> {
    section(line)
}

fn parse_npc_line(line: &str) -> Option<(u8, i32, i32, i32)> {
    let (coords, data) = line.split_once(':')?;
    let mut c = coords.split_whitespace();
    let plane: i32 = c.next()?.parse().ok()?;
    let lx: i32 = c.next()?.parse().ok()?;
    let lz: i32 = c.next()?.parse().ok()?;
    if c.next().is_some()
        || !(0..=3).contains(&plane)
        || !(0..=63).contains(&lx)
        || !(0..=63).contains(&lz)
    {
        return None;
    }
    let mut d = data.split_whitespace();
    let id: i32 = d.next()?.parse().ok()?;
    if d.next().is_some() || id < 0 {
        return None;
    }
    Some((plane as u8, lx, lz, id))
}

fn parse_loc_line(line: &str) -> Option<(u8, i32, i32, i32, u8, u8)> {
    let loc = parse_loc_fields(line)?;
    if loc.level < 0
        || loc.level > 3
        || loc.shape < 0
        || loc.shape > 22
        || loc.angle < 0
        || loc.angle > 3
    {
        return None;
    }
    Some((
        loc.level as u8,
        loc.x as i32,
        loc.z as i32,
        loc.loc_id,
        loc.shape as u8,
        loc.angle as u8,
    ))
}

fn visit_script_tree(root: &Path, dir: &Path, cb: &mut impl FnMut(String, PathBuf)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "_test" || name == "_unpack" || name == ".git" {
                continue;
            }
            visit_script_tree(root, &path, cb);
        } else if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("npc" | "loc" | "hunt" | "rs2" | "constant")
        ) {
            cb(relative(root, &path), path);
        }
    }
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
#[cfg(test)]
#[path = "services_tests.rs"]
mod tests;
