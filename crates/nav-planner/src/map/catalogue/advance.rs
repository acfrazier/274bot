//! Catalogue cursor phase state machine: one helper per phase, dispatched by
//! group so no single function owns the whole pipeline.

use super::names::{borrowed, poi_name, poi_priority};
use super::quest::{is_woodcut_tree, quest_start_catalog, QuestStartTargetKind};
use super::{CatalogueAction, CatalogueCursor, CataloguePhase, CatalogueResult, RetainedCandidate};
use crate::map::cache_revision;
use crate::map::client_cache::load_config;
use crate::map::formats::{
    ClientPois, Coverage, CoverageIssue, CoverageLevel, CoverageReason, MAX_POIS,
};
use crate::map::identity::CATALOGUE_SCHEMA;
use crate::map::poi::{
    classify_definition, CapabilityEvidence, EntityKind, PoiKey, PoiKind, PoiRecord, SourceSpace,
};
use crate::map::{MapError, Rows, Text};
use client_adapter::map_cache::{LocPlacement, MapIndexEntry, MAP_SQUARE_SIZE};

impl CatalogueCursor {
    pub(super) fn advance(&mut self) -> Result<CatalogueAction, MapError> {
        let phase = std::mem::replace(&mut self.phase, CataloguePhase::Complete);
        match &phase {
            CataloguePhase::Identity
            | CataloguePhase::Config
            | CataloguePhase::LocDefinitions
            | CataloguePhase::NpcDefinitions
            | CataloguePhase::QuestStarts => advance_preparing(self, phase),
            CataloguePhase::ReaderInit
            | CataloguePhase::Reader
            | CataloguePhase::Land
            | CataloguePhase::LocPlacements
            | CataloguePhase::Placement => advance_scanning(self, phase),
            CataloguePhase::MatchInit { .. }
            | CataloguePhase::MatchLand
            | CataloguePhase::MatchLocs
            | CataloguePhase::MatchPlacements
            | CataloguePhase::FinalizeMatches { .. } => {
                super::advance_matching::advance_matching_group(self, phase)
            }
            CataloguePhase::SortRecords
            | CataloguePhase::Stats
            | CataloguePhase::Document
            | CataloguePhase::Complete => advance_finalizing(self, phase),
        }
    }
}

fn advance_preparing(
    cursor: &mut CatalogueCursor,
    phase: CataloguePhase,
) -> Result<CatalogueAction, MapError> {
    match phase {
        CataloguePhase::Identity => advance_identity(cursor),
        CataloguePhase::Config => advance_config(cursor),
        CataloguePhase::LocDefinitions => advance_loc_definitions(cursor),
        CataloguePhase::NpcDefinitions => advance_npc_definitions(cursor),
        CataloguePhase::QuestStarts => advance_quest_starts(cursor),
        _ => Err(MapError::Invalid("catalogue phase")),
    }
}

fn advance_scanning(
    cursor: &mut CatalogueCursor,
    phase: CataloguePhase,
) -> Result<CatalogueAction, MapError> {
    match phase {
        CataloguePhase::ReaderInit => advance_reader_init(cursor),
        CataloguePhase::Reader => advance_reader(cursor),
        CataloguePhase::Land => advance_land(cursor),
        CataloguePhase::LocPlacements => advance_loc_placements(cursor),
        CataloguePhase::Placement => advance_placement(cursor),
        _ => Err(MapError::Invalid("catalogue phase")),
    }
}

fn advance_finalizing(
    cursor: &mut CatalogueCursor,
    phase: CataloguePhase,
) -> Result<CatalogueAction, MapError> {
    match phase {
        CataloguePhase::SortRecords => advance_sort_records(cursor),
        CataloguePhase::Stats => advance_stats(cursor),
        CataloguePhase::Document => advance_document(cursor),
        CataloguePhase::Complete => cursor
            .result
            .take()
            .map(CatalogueAction::Completed)
            .ok_or(MapError::Invalid("missing completed catalogue")),
        _ => Err(MapError::Invalid("catalogue phase")),
    }
}

fn advance_identity(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let input = cursor.input.view();
    cursor.identity = Some(crate::map::producer::catalogue_identity(input));
    cursor.phase = CataloguePhase::Config;
    Ok(CatalogueAction::Unit)
}

fn advance_config(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    cursor.config = Some(load_config(cursor.input.view())?);
    cursor.phase = CataloguePhase::LocDefinitions;
    Ok(CatalogueAction::Unit)
}

fn advance_loc_definitions(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let config = cursor
        .config
        .as_ref()
        .ok_or(MapError::Invalid("missing catalogue config"))?;
    cursor.locs = cache_revision::load_catalogue_locs(cursor.input.revision(), config)?;
    cursor.phase = CataloguePhase::NpcDefinitions;
    Ok(CatalogueAction::Unit)
}

fn advance_npc_definitions(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let config = cursor
        .config
        .as_ref()
        .ok_or(MapError::Invalid("missing catalogue config"))?;
    let decoded_npcs = cache_revision::load_catalogue_npcs(cursor.input.revision(), config)?;
    cursor.stats.npc_definitions = decoded_npcs.len() as u32;
    cursor.stats.npc_service_definitions = count_npc_services(cursor, &decoded_npcs);
    cursor.config = None;
    cursor.phase = CataloguePhase::QuestStarts;
    Ok(CatalogueAction::Unit)
}

fn count_npc_services(
    cursor: &CatalogueCursor,
    npcs: &[crate::map::cache_revision::CatalogueNpcDefinition],
) -> u32 {
    npcs.iter()
        .filter(|npc| npc_is_service(cursor, npc))
        .count() as u32
}

fn npc_is_service(
    cursor: &CatalogueCursor,
    npc: &crate::map::cache_revision::CatalogueNpcDefinition,
) -> bool {
    let definition = crate::map::poi::Definition {
        entity: EntityKind::Npc,
        name: &npc.name,
        operations: std::array::from_fn(|index| npc.operations[index].as_deref()),
        active: true,
        mapfunction: None,
    };
    let mut service = false;
    classify_definition(cursor.input.revision(), &definition, |_, _| service = true);
    service
}

fn advance_quest_starts(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    cursor.quest_starts = quest_start_catalog(cursor.input.view());
    index_quest_loc_targets(cursor);
    cursor.phase = CataloguePhase::ReaderInit;
    Ok(CatalogueAction::Unit)
}

fn index_quest_loc_targets(cursor: &mut CatalogueCursor) {
    let Some(catalog) = cursor.quest_starts.as_ref() else {
        return;
    };
    cursor
        .quest_loc_targets
        .extend(
            catalog
                .entries
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| {
                    (entry.kind == QuestStartTargetKind::Loc).then_some((entry.id, index))
                }),
        );
    cursor.quest_loc_targets.sort_unstable();
}

fn advance_reader_init(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    cursor.reader_cursor = Some(crate::map::client_cache::CacheReaderCursor::new(
        cursor.input.view(),
    ));
    cursor.phase = CataloguePhase::Reader;
    Ok(CatalogueAction::Transition)
}

fn advance_reader(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let cursor_ref = cursor
        .reader_cursor
        .as_mut()
        .ok_or(MapError::Invalid("missing cache reader cursor"))?;
    if let Some(reader) = cursor_ref.advance()? {
        cursor.stats.map_squares = reader.entries.len() as u32;
        cursor.retained_square_ends = Vec::with_capacity(reader.entries.len());
        cursor.reader = Some(reader);
        cursor.reader_cursor = None;
        cursor.phase = CataloguePhase::Land;
    } else {
        cursor.phase = CataloguePhase::Reader;
    }
    Ok(CatalogueAction::Unit)
}

fn advance_land(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let reader = cursor
        .reader
        .as_mut()
        .ok_or(MapError::Invalid("missing cache reader"))?;
    let Some(entry) = reader.entries.get(cursor.entry_index).copied() else {
        cursor.phase = CataloguePhase::MatchInit { record: 0 };
        return Ok(CatalogueAction::Transition);
    };
    cursor.land = Some(reader.read_land(entry)?);
    cursor.phase = CataloguePhase::LocPlacements;
    Ok(CatalogueAction::Unit)
}

fn advance_loc_placements(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let entry = cursor
        .reader
        .as_ref()
        .and_then(|reader| reader.entries.get(cursor.entry_index).copied())
        .ok_or(MapError::Invalid("missing catalogue map square"))?;
    let reader = cursor
        .reader
        .as_mut()
        .ok_or(MapError::Invalid("missing cache reader"))?;
    cursor.placements = reader.read_locs(entry)?;
    cursor.placement_index = 0;
    cursor.phase = CataloguePhase::Placement;
    Ok(CatalogueAction::Unit)
}

fn advance_placement(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let Some(placement) = cursor.placements.get(cursor.placement_index).copied() else {
        finish_square(cursor);
        return Ok(CatalogueAction::Transition);
    };
    let entry = cursor
        .reader
        .as_ref()
        .and_then(|reader| reader.entries.get(cursor.entry_index).copied())
        .ok_or(MapError::Invalid("missing catalogue map square"))?;
    let link_below = cursor
        .land
        .as_ref()
        .ok_or(MapError::Invalid("missing catalogue land square"))?
        .link_below(placement.x, placement.z);
    cursor.placement_index += 1;
    cursor.stats.loc_placements += 1;
    cursor.phase = CataloguePhase::Placement;
    retain_candidate(cursor, placement, link_below)?;
    process_placement(cursor, placement, entry, link_below)?;
    Ok(CatalogueAction::Unit)
}

fn finish_square(cursor: &mut CatalogueCursor) {
    if let Some(candidates) = &cursor.retained_candidates {
        cursor.retained_square_ends.push(candidates.len());
    }
    cursor.squares_completed = cursor.squares_completed.saturating_add(1);
    cursor.entry_index += 1;
    cursor.land = None;
    cursor.placements.clear();
    cursor.placement_index = 0;
    cursor.phase = CataloguePhase::Land;
}

fn retain_candidate(
    cursor: &mut CatalogueCursor,
    placement: LocPlacement,
    link_below: bool,
) -> Result<(), MapError> {
    let Some(candidates) = &mut cursor.retained_candidates else {
        return Ok(());
    };
    let definition = cursor
        .locs
        .get(placement.id as usize)
        .ok_or(MapError::Invalid("location definition id"))?;
    let quest_id =
        i32::try_from(placement.id).map_err(|_| MapError::Invalid("quest-start location id"))?;
    let quest = cursor
        .quest_loc_targets
        .binary_search_by_key(&quest_id, |(id, _)| *id)
        .is_ok();
    if !is_woodcut_tree(definition) && !quest {
        return Ok(());
    }
    if candidates.len() == candidates.capacity() {
        cursor.retained_candidates = None;
        cursor.retained_square_ends = Vec::new();
    } else {
        candidates.push(RetainedCandidate {
            placement,
            link_below,
        });
    }
    Ok(())
}

fn advance_sort_records(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    cursor.records.sort_unstable_by_key(|record| record.key);
    cursor.phase = CataloguePhase::Stats;
    Ok(CatalogueAction::Unit)
}

fn advance_stats(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    cursor.stats.retained_records = cursor.records.len() as u32;
    cursor.stats.physical_service_records = cursor
        .records
        .iter()
        .filter(|record| record.key.entity == EntityKind::Loc)
        .count() as u32;
    cursor.stats.max_record_bytes = cursor
        .reader
        .as_ref()
        .ok_or(MapError::Invalid("missing cache reader"))?
        .max_buffer_bytes();
    cursor.phase = CataloguePhase::Document;
    Ok(CatalogueAction::Unit)
}

fn advance_document(cursor: &mut CatalogueCursor) -> Result<CatalogueAction, MapError> {
    let identity = cursor
        .identity
        .ok_or(MapError::Invalid("missing catalogue identity"))?;
    let mut unresolved = base_coverage_issues(cursor)?;
    if cursor.unknown_mapfunctions != 0 {
        unresolved.push(CoverageIssue {
            reason: CoverageReason::UnknownMapFunction,
            reference: Text::new("unmapped client mapfunction categories remain generic")?,
            count: cursor.unknown_mapfunctions,
        });
    }
    let document = ClientPois {
        schema: CATALOGUE_SCHEMA,
        identity,
        coverage: Coverage {
            npc_placements: CoverageLevel::Unavailable,
            bank_services: CoverageLevel::Limited,
            place_labels: CoverageLevel::Unavailable,
            unresolved: Rows::new(unresolved)?,
        },
        records: Rows::new(std::mem::take(&mut cursor.records))?,
    };
    document.validate()?;
    cursor.result = Some(CatalogueResult {
        pois: document,
        stats: cursor.stats,
    });
    cursor.phase = CataloguePhase::Complete;
    Ok(CatalogueAction::Unit)
}

fn base_coverage_issues(cursor: &CatalogueCursor) -> Result<Vec<CoverageIssue>, MapError> {
    Ok(vec![
        CoverageIssue {
            reason: CoverageReason::MissingNpcPlacements,
            reference: Text::new("npc.dat contains definitions but no static world placements")?,
            count: cursor.stats.npc_service_definitions,
        },
        CoverageIssue {
            reason: CoverageReason::MissingLabels,
            reference: Text::new("ordinary client cache has no world place-label placements")?,
            count: 1,
        },
    ])
}

fn process_placement(
    cursor: &mut CatalogueCursor,
    placement: LocPlacement,
    entry: MapIndexEntry,
    link_below: bool,
) -> Result<(), MapError> {
    let Some(definition) = cursor.locs.get(placement.id as usize) else {
        return Err(MapError::Invalid("location definition id"));
    };
    let source = SourceSpace::ClientVisual {
        plane: placement.plane,
        link_below,
    };
    let Some(effective_plane) = source.game_plane()? else {
        return Ok(());
    };
    let footprint = definition.footprint(placement.rotation)?;
    let world_x = i32::from(entry.square_x) * i32::from(MAP_SQUARE_SIZE) + i32::from(placement.x);
    let world_z = i32::from(entry.square_z) * i32::from(MAP_SQUARE_SIZE) + i32::from(placement.z);
    let Some(name) = poi_name(cursor.input.revision(), definition)? else {
        return Ok(());
    };
    let mut classification = PlacementClassification::default();
    classify_definition(
        cursor.input.revision(),
        &borrowed(definition),
        |kind, evidence| classification.record(kind, evidence),
    );
    let context = PlacementContext {
        placement,
        world_x,
        world_z,
        source,
        effective_plane,
        footprint,
    };
    push_physical_record(cursor, &context, &name, &classification)?;
    push_annotation_record(cursor, context, name, &classification)?;
    Ok(())
}

fn push_physical_record(
    cursor: &mut CatalogueCursor,
    context: &PlacementContext,
    name: &Text,
    classification: &PlacementClassification,
) -> Result<(), MapError> {
    let Some(kind) = classification.physical_kind else {
        return Ok(());
    };
    if cursor.records.len() == MAX_POIS {
        return Err(MapError::Limit("POI count"));
    }
    cursor.records.push(make_record(RecordBlueprint {
        entity: EntityKind::Loc,
        placement: context.placement,
        world_x: context.world_x,
        world_z: context.world_z,
        source: context.source,
        effective_plane: context.effective_plane,
        footprint: context.footprint,
        name: name.clone(),
        kind,
        evidence: classification.physical_evidence.clone(),
    })?);
    Ok(())
}

fn push_annotation_record(
    cursor: &mut CatalogueCursor,
    context: PlacementContext,
    name: Text,
    classification: &PlacementClassification,
) -> Result<(), MapError> {
    let Some((kind, evidence)) = classification.annotation.clone() else {
        return Ok(());
    };
    if cursor.records.len() == MAX_POIS {
        return Err(MapError::Limit("POI count"));
    }
    if matches!(kind, PoiKind::MapSymbol { symbol } if symbol != super::quest::RARE_TREES_SYMBOL) {
        cursor.unknown_mapfunctions += 1;
    }
    cursor.records.push(make_record(RecordBlueprint {
        entity: EntityKind::MapFunction,
        placement: context.placement,
        world_x: context.world_x,
        world_z: context.world_z,
        source: context.source,
        effective_plane: context.effective_plane,
        footprint: context.footprint,
        name,
        kind,
        evidence: vec![evidence],
    })?);
    cursor.stats.mapfunction_records += 1;
    Ok(())
}

struct PlacementContext {
    placement: LocPlacement,
    world_x: i32,
    world_z: i32,
    source: SourceSpace,
    effective_plane: u8,
    footprint: crate::map::poi::Footprint,
}

#[derive(Default)]
struct PlacementClassification {
    physical_kind: Option<PoiKind>,
    physical_evidence: Vec<CapabilityEvidence>,
    annotation: Option<(PoiKind, CapabilityEvidence)>,
}

impl PlacementClassification {
    fn record(&mut self, kind: PoiKind, evidence: CapabilityEvidence) {
        if matches!(evidence, CapabilityEvidence::MapFunction { .. }) {
            self.annotation = Some((kind, evidence));
            return;
        }
        let better = self
            .physical_kind
            .is_none_or(|current| poi_priority(kind) < poi_priority(current));
        if better {
            self.physical_kind = Some(kind);
        }
        self.physical_evidence.push(evidence);
    }
}

struct RecordBlueprint {
    entity: EntityKind,
    placement: LocPlacement,
    world_x: i32,
    world_z: i32,
    source: SourceSpace,
    effective_plane: u8,
    footprint: crate::map::poi::Footprint,
    name: Text,
    kind: PoiKind,
    evidence: Vec<CapabilityEvidence>,
}

fn make_record(blueprint: RecordBlueprint) -> Result<PoiRecord, MapError> {
    Ok(PoiRecord {
        key: PoiKey {
            entity: blueprint.entity,
            id: blueprint.placement.id,
            x: blueprint.world_x,
            z: blueprint.world_z,
            source: blueprint.source,
            shape: blueprint.placement.shape,
            rotation: blueprint.placement.rotation,
        },
        name: blueprint.name,
        kind: blueprint.kind,
        effective_plane: blueprint.effective_plane,
        footprint: blueprint.footprint,
        display: crate::map::poi::DisplayAnchor {
            x: f64::from(blueprint.world_x) + f64::from(blueprint.footprint.width) / 2.0,
            z: f64::from(blueprint.world_z) + f64::from(blueprint.footprint.length) / 2.0,
            plane: blueprint.effective_plane,
        },
        evidence: Rows::new(blueprint.evidence)?,
        walk_target: None,
    })
}
