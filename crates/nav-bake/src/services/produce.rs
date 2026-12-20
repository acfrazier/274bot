//! The navpois document producer: request types, the document build order
//! (pack ids → script tree → bank analysis → map scan → record emission →
//! coverage), and the entity classification the emitters share.
use client_adapter::config::{LocType, NpcType};
use nav_planner::map::formats::{
    Coverage, CoverageLevel, CoverageReason, ServicePois, NAVPOIS_VERSION,
};
use nav_planner::map::poi::{
    classify_definition, kind_rank, Capability, CapabilityEvidence, Definition, EntityKind,
    Footprint, PoiKey, PoiKind, PoiRecord, ServiceTrigger, SourceSpace,
};
use nav_planner::map::Rows;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use super::bank::{analyse_bank_handlers, BankAnalysis};
use super::config::{bind_pack_ids, pack_ids, NamedConfig};
use super::maps::{scan_maps_parsed, LocHit, NpcHit};
use super::pois::{
    emit_label_records, entity_loc, entity_npc, evidence_eq, mapfunction, poi_record, push_issue,
    source_service, text, unresolved_rows,
};
use super::scripts::load_script_tree;
use crate::pack::ParsedMapSquare;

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
    let squares = ParsedMapSquare::load_services(&request.content_root.join("maps"))
        .map_err(|detail| crate::GenerationError::PoisSourceInvalid { detail })?;
    produce_navpois_parsed(request, &squares)
}

pub(crate) fn produce_navpois_parsed(
    request: &ProduceRequest<'_>,
    squares: &[ParsedMapSquare],
) -> Result<ProducedPois, crate::GenerationError> {
    let document = build_document(request, squares)
        .map_err(|detail| crate::GenerationError::PoisSourceInvalid { detail })?;
    let bytes = document
        .encode_navpois()
        .map_err(|source| crate::GenerationError::PoisEncodeFailed { source })?;
    Ok(ProducedPois {
        coverage: document.coverage,
        bytes,
    })
}

fn build_document(
    request: &ProduceRequest<'_>,
    squares: &[ParsedMapSquare],
) -> Result<ServicePois, String> {
    let npc_ids = pack_ids(request.content_root, "npc.pack");
    let loc_ids = pack_ids(request.content_root, "loc.pack");
    let tree = load_script_tree(request.content_root)?;
    let mut npc_cfg = tree.npc_cfg;
    let mut loc_cfg = tree.loc_cfg;
    bind_pack_ids(&mut npc_cfg, &npc_ids);
    bind_pack_ids(&mut loc_cfg, &loc_ids);
    let analysis = analyse_bank_handlers(&tree.files, &npc_ids, &loc_ids, &npc_cfg, &loc_cfg);
    drop(tree.files);

    let interesting_npcs = interesting_npc_ids(request, &analysis);
    let interesting_locs = interesting_loc_ids(request, &analysis);
    let (map_count, _total_npc_spawns, npc_hits, loc_hits) =
        scan_maps_parsed(squares, &interesting_npcs, &interesting_locs)?;

    let mut unresolved = unresolved_issues(&analysis, &npc_ids, &npc_hits);
    let mut records = Vec::new();
    emit_npc_records(request, &analysis, &npc_cfg, &npc_hits, &mut records)?;
    emit_loc_records(request, &analysis, &loc_cfg, &loc_hits, &mut records)?;
    let labels_level = emit_label_records(request.content_root, &mut records, &mut unresolved)?;

    records.sort_by_key(|record: &PoiRecord| record.key);
    finalize_service_pois(
        map_count,
        &npc_hits,
        &analysis,
        unresolved,
        labels_level,
        records,
    )
}

/// Coverage, record rows, and validation of the finished document.
fn finalize_service_pois(
    map_count: usize,
    npc_hits: &BTreeMap<i32, Vec<NpcHit>>,
    analysis: &BankAnalysis,
    unresolved: Vec<(CoverageReason, String, u32)>,
    labels_level: CoverageLevel,
    records: Vec<PoiRecord>,
) -> Result<ServicePois, String> {
    let coverage = Coverage {
        npc_placements: npc_placement_level(map_count, npc_hits),
        bank_services: bank_service_level(analysis, &unresolved),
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

/// NPCs the client cache classifies as services plus every handler-proven
/// bank NPC.
fn interesting_npc_ids(request: &ProduceRequest<'_>, analysis: &BankAnalysis) -> HashSet<i32> {
    let mut interesting = HashSet::new();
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
            interesting.insert(npc.id);
        }
    }
    interesting.extend(analysis.npc_ids.iter().copied());
    interesting
}

/// Locs the client does not already prove as banks, plus the sources of
/// bank-proven `loc_change` transitions.
fn interesting_loc_ids(request: &ProduceRequest<'_>, analysis: &BankAnalysis) -> HashSet<i32> {
    let mut interesting = HashSet::new();
    for id in &analysis.loc_ids {
        if !client_proves_bank(request.revision, entity_loc(request.locs, *id)) {
            interesting.insert(*id);
        }
    }
    for (from, to) in &analysis.transitions {
        if analysis.loc_ids.contains(to) || loc_has_bank_op(request.locs, *to) {
            interesting.insert(*from);
        }
    }
    interesting
}

/// Handler-unresolved references and handler NPCs with no map placement.
fn unresolved_issues(
    analysis: &BankAnalysis,
    npc_ids: &HashMap<String, i32>,
    npc_hits: &BTreeMap<i32, Vec<NpcHit>>,
) -> Vec<(CoverageReason, String, u32)> {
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
    unresolved
}

fn npc_placement_level(map_count: usize, npc_hits: &BTreeMap<i32, Vec<NpcHit>>) -> CoverageLevel {
    if map_count == 0 {
        CoverageLevel::Unavailable
    } else if npc_hits.is_empty() {
        CoverageLevel::Limited
    } else {
        CoverageLevel::Complete
    }
}

fn bank_service_level(
    analysis: &BankAnalysis,
    unresolved: &[(CoverageReason, String, u32)],
) -> CoverageLevel {
    if analysis.npc_ids.is_empty() && analysis.loc_ids.is_empty() {
        CoverageLevel::Unavailable
    } else if unresolved
        .iter()
        .any(|(reason, _, _)| *reason != CoverageReason::MissingLabels)
    {
        CoverageLevel::Limited
    } else {
        CoverageLevel::Complete
    }
}

fn classifies_as_service(
    revision: u16,
    entity: EntityKind,
    name: &str,
    ops: &[Option<String>],
) -> bool {
    let mut keep = false;
    classify_entity(
        &EntityQuery {
            revision,
            entity,
            name,
            ops,
            active: false,
            mapfunction: None,
        },
        |kind, _| {
            keep |= matches!(kind, PoiKind::Bank | PoiKind::Shop | PoiKind::Altar);
        },
    );
    keep
}

fn client_proves_bank(revision: u16, loc: Option<&LocType>) -> bool {
    let Some(loc) = loc else {
        return false;
    };
    let mut bank = false;
    classify_entity(
        &EntityQuery {
            revision,
            entity: EntityKind::Loc,
            name: loc.name.as_str(),
            ops: &loc.op,
            active: loc.active,
            mapfunction: mapfunction(loc),
        },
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

/// The client-cache fields one entity classification reads.
struct EntityQuery<'a> {
    revision: u16,
    entity: EntityKind,
    name: &'a str,
    ops: &'a [Option<String>],
    active: bool,
    mapfunction: Option<u16>,
}

fn classify_entity(query: &EntityQuery<'_>, emit: impl FnMut(PoiKind, CapabilityEvidence)) {
    let mut operations = [None; 5];
    for (index, op) in query.ops.iter().take(5).enumerate() {
        operations[index] = op.as_deref().filter(|value| !value.is_empty());
    }
    classify_definition(
        query.revision,
        &Definition {
            entity: query.entity,
            name: query.name,
            operations,
            active: query.active,
            mapfunction: query.mapfunction,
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
        let name = npc_display_name(npc, npc_cfg, *id);
        let ops = npc.map(|row| row.op.as_slice()).unwrap_or(&[]);
        let size = npc
            .map(|row| row.size)
            .filter(|size| *size > 0)
            .unwrap_or(1)
            .clamp(1, 64) as u8;
        let mut classified = Vec::new();
        classify_entity(
            &EntityQuery {
                revision: request.revision,
                entity: EntityKind::Npc,
                name,
                ops,
                active: true,
                mapfunction: None,
            },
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
            let Some(kind) = service_kind(&evidence) else {
                continue;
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

/// The client name first, then any packed config name, else the placeholder.
fn npc_display_name<'a>(
    npc: Option<&'a NpcType>,
    npc_cfg: &'a HashMap<String, NamedConfig>,
    id: i32,
) -> &'a str {
    if let Some(npc) = npc {
        if !npc.name.is_empty() {
            return npc.name.as_str();
        }
    }
    for cfg in npc_cfg.values() {
        if cfg.packed_id == Some(id) && !cfg.name.is_empty() {
            return cfg.name.as_str();
        }
    }
    "NPC"
}

/// First service-kind evidence wins; a bank evidence upgrades to Bank.
fn service_kind(evidence: &[(PoiKind, CapabilityEvidence)]) -> Option<PoiKind> {
    let kind = evidence
        .iter()
        .map(|(kind, _)| *kind)
        .find(|kind| matches!(kind, PoiKind::Bank | PoiKind::Shop | PoiKind::Altar))?;
    if evidence.iter().any(|(k, _)| *k == PoiKind::Bank) {
        return Some(PoiKind::Bank);
    }
    Some(kind)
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
        let name = loc_display_name(loc, loc_cfg, *id);
        let ops = loc.map(|row| row.op.as_slice()).unwrap_or(&[]);
        let active = loc.map(|row| row.active).unwrap_or(false);
        let width = clamped_extent(loc, |row| row.width);
        let length = clamped_extent(loc, |row| row.length);
        for hit in placements {
            let mut evidence = Vec::new();
            classify_entity(
                &EntityQuery {
                    revision: request.revision,
                    entity: EntityKind::Loc,
                    name,
                    ops,
                    active,
                    mapfunction: loc.and_then(mapfunction),
                },
                |kind, ev| evidence.push((kind, ev)),
            );
            if let Some(services) = analysis.loc_services.get(id) {
                for service in services {
                    evidence.push((PoiKind::Bank, source_service(service)));
                }
            }
            transition_evidence(request, analysis, *id, &mut evidence)?;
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

/// Client extent clamped into the navpois footprint domain, default 1.
fn clamped_extent(loc: Option<&LocType>, extent: impl Fn(&LocType) -> i32) -> u8 {
    loc.map(extent)
        .filter(|value| *value > 0)
        .unwrap_or(1)
        .clamp(1, 64) as u8
}

/// The client name first, then the first packed config name (even when it is
/// empty, matching the original filter-after-lookup order), else the placeholder.
fn loc_display_name<'a>(
    loc: Option<&'a LocType>,
    loc_cfg: &'a HashMap<String, NamedConfig>,
    id: i32,
) -> &'a str {
    if let Some(loc) = loc {
        if !loc.name.is_empty() {
            return loc.name.as_str();
        }
    }
    let cfg_name = loc_cfg
        .iter()
        .find(|(_, cfg)| cfg.packed_id == Some(id))
        .map(|(_, cfg)| cfg.name.as_str());
    if let Some(name) = cfg_name {
        if !name.is_empty() {
            return name;
        }
    }
    "Loc"
}

/// Bank evidence from `loc_change` transitions whose target is itself a bank
/// loc or carries a bank op.
fn transition_evidence(
    request: &ProduceRequest<'_>,
    analysis: &BankAnalysis,
    id: i32,
    evidence: &mut Vec<(PoiKind, CapabilityEvidence)>,
) -> Result<(), String> {
    let Some(targets) = analysis.transitions_from.get(&id) else {
        return Ok(());
    };
    for target in targets {
        if analysis.loc_ids.contains(target) || loc_has_bank_op(request.locs, *target) {
            let reference = analysis
                .transition_files
                .get(&(id, *target))
                .cloned()
                .unwrap_or_else(|| "loc_change".into());
            evidence.push((
                PoiKind::Bank,
                CapabilityEvidence::SourceService {
                    capability: Capability::Bank,
                    trigger: ServiceTrigger::LocVariant {
                        definition: *target as u32,
                    },
                    eligibility: nav_planner::map::poi::Eligibility::Conditional,
                    reference: text(&reference)?,
                },
            ));
        }
    }
    Ok(())
}
