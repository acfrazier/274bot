//! Client-only POI derivation, isolated from terrain policy so catalogue-only
//! classifier changes do not invalidate already-baked imagery.

mod advance;
mod advance_matching;
mod bounds;
mod charge;
mod names;
mod quest;

use self::quest::MapMarkerKind;
use super::cache_revision::CatalogueLocDefinition as LocDefinition;
use super::client_cache::{CacheReader, CacheReaderCursor, LandSquare};
use super::formats::ClientPois;
use super::identity::CatalogueIdentity;
use super::poi::PoiRecord;
use super::producer::{ClientMapInput, OwnedClientMapInput, ProducerStep};
use super::MapError;
use api::work::{Checkpoint, StepContext, WorkPhase};
use client_adapter::map_cache::LocPlacement;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, Default)]
pub struct CatalogueStats {
    pub map_squares: u32,
    pub loc_placements: u64,
    pub retained_records: u32,
    pub mapfunction_records: u32,
    pub physical_service_records: u32,
    pub npc_definitions: u32,
    pub npc_service_definitions: u32,
    pub max_record_bytes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogueStage {
    Preparing,
    Indexing,
    Scanning,
    Matching,
    Finalizing,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatalogueProgress {
    pub stage: CatalogueStage,
    pub units_completed: u64,
    pub map_squares_completed: u32,
    pub map_squares_total: Option<u32>,
    pub loc_placements_processed: u64,
    pub poi_records_ready: u32,
    pub poi_records_total: Option<u32>,
}

#[derive(Debug)]
pub struct CatalogueResult {
    pub pois: ClientPois,
    pub stats: CatalogueStats,
}

enum CataloguePhase {
    Identity,
    Config,
    LocDefinitions,
    NpcDefinitions,
    QuestStarts,
    ReaderInit,
    Reader,
    Land,
    LocPlacements,
    Placement,
    MatchInit {
        record: usize,
    },
    MatchLand,
    MatchLocs,
    MatchPlacements,
    FinalizeMatches {
        marker: usize,
        entry: usize,
        target: usize,
        names: BTreeSet<String>,
    },
    SortRecords,
    Stats,
    Document,
    Complete,
}

enum CatalogueAction {
    Transition,
    Unit,
    Completed(CatalogueResult),
}

/// Cheap placement work shares one admission unit. Every operation still
/// checks the live deadline and cancellation before it starts.
const PLACEMENT_OPERATIONS_PER_UNIT: u32 = 64;

/// The real-content census found 14,844 candidates in 274 and 15,059 in
/// 289. Round twice the larger count up to a power of two: 32,768 slots,
/// or 117.6% headroom. Overflow uses the unchanged second scan, not refusal.
/// See TRACK-T5/T5W/map-bake/candidate-census-r2/command.log.
const MAX_RETAINED_CANDIDATES: usize = 32_768;

#[derive(Clone, Copy)]
struct RetainedCandidate {
    placement: LocPlacement,
    link_below: bool,
}

#[derive(Debug, Clone, Copy)]
struct MapMarkerMatch {
    record: usize,
    kind: MapMarkerKind,
    rare_tree_best: Option<(f64, u32)>,
}

/// Resumable client catalogue producer. Native calls remain invocation-local.
/// Placement and matching operations share bounded work units, with a live
/// checkpoint before every operation.
pub struct CatalogueCursor {
    input: OwnedClientMapInput,
    phase: CataloguePhase,
    identity: Option<CatalogueIdentity>,
    config: Option<client_adapter::io::JagFile>,
    locs: Vec<LocDefinition>,
    quest_starts: Option<quest::QuestStartCatalog>,
    reader_cursor: Option<CacheReaderCursor>,
    reader: Option<CacheReader>,
    entry_index: usize,
    land: Option<LandSquare>,
    placements: Vec<LocPlacement>,
    placement_index: usize,
    /// None means retention overflowed. No candidate allocation grows.
    retained_candidates: Option<Vec<RetainedCandidate>>,
    retained_square_ends: Vec<usize>,
    matching_squares_completed: u32,
    marker_matches: Vec<MapMarkerMatch>,
    quest_loc_matches: Vec<u8>,
    /// Sorted by loc id so each candidate checks only matching quest rows.
    quest_loc_targets: Vec<(i32, usize)>,
    quest_start_entries: usize,
    matching_square: usize,
    matching_placement: usize,
    matching_marker: usize,
    matching_quest_entry: usize,
    matching_quest_target_end: usize,
    needs_map_match: bool,
    squares_completed: u32,
    records: Vec<PoiRecord>,
    unknown_mapfunctions: u32,
    stats: CatalogueStats,
    units_completed: u64,
    result: Option<CatalogueResult>,
    completed: bool,
}

impl CatalogueCursor {
    pub fn new(input: ClientMapInput<'_>) -> Result<Self, MapError> {
        Ok(Self {
            input: OwnedClientMapInput::copy(input)?,
            phase: CataloguePhase::Identity,
            identity: None,
            config: None,
            locs: Vec::new(),
            quest_starts: None,
            reader_cursor: None,
            reader: None,
            entry_index: 0,
            land: None,
            placements: Vec::new(),
            placement_index: 0,
            retained_candidates: Some(Vec::with_capacity(MAX_RETAINED_CANDIDATES)),
            retained_square_ends: Vec::new(),
            matching_squares_completed: 0,
            marker_matches: Vec::new(),
            quest_loc_matches: Vec::new(),
            quest_loc_targets: Vec::new(),
            quest_start_entries: 0,
            matching_square: 0,
            matching_placement: 0,
            matching_marker: 0,
            matching_quest_entry: 0,
            matching_quest_target_end: 0,
            needs_map_match: false,
            squares_completed: 0,
            records: Vec::new(),
            unknown_mapfunctions: 0,
            stats: CatalogueStats::default(),
            units_completed: 0,
            result: None,
            completed: false,
        })
    }

    pub fn progress(&self) -> CatalogueProgress {
        let stage = match &self.phase {
            CataloguePhase::Identity
            | CataloguePhase::Config
            | CataloguePhase::LocDefinitions
            | CataloguePhase::NpcDefinitions
            | CataloguePhase::QuestStarts => CatalogueStage::Preparing,
            CataloguePhase::ReaderInit | CataloguePhase::Reader => CatalogueStage::Indexing,
            CataloguePhase::Land | CataloguePhase::LocPlacements | CataloguePhase::Placement => {
                CatalogueStage::Scanning
            }
            CataloguePhase::MatchInit { .. }
            | CataloguePhase::MatchLand
            | CataloguePhase::MatchLocs
            | CataloguePhase::MatchPlacements
            | CataloguePhase::FinalizeMatches { .. } => CatalogueStage::Matching,
            CataloguePhase::SortRecords | CataloguePhase::Stats | CataloguePhase::Document => {
                CatalogueStage::Finalizing
            }
            CataloguePhase::Complete => CatalogueStage::Complete,
        };
        let map_squares_total = self
            .reader
            .as_ref()
            .map(|reader| reader.entries.len() as u32);
        let map_squares_completed = if stage == CatalogueStage::Matching {
            self.matching_squares_completed
        } else {
            self.squares_completed
        };
        let poi_records_total =
            matches!(stage, CatalogueStage::Matching | CatalogueStage::Finalizing)
                .then_some(self.records.len() as u32);
        CatalogueProgress {
            stage,
            units_completed: self.units_completed,
            map_squares_completed,
            map_squares_total,
            loc_placements_processed: self.stats.loc_placements,
            poi_records_ready: self.records.len() as u32,
            poi_records_total,
        }
    }

    pub fn step<P: WorkPhase>(
        &mut self,
        context: &mut StepContext<'_, P>,
    ) -> Result<ProducerStep<CatalogueResult>, MapError> {
        if self.completed {
            return Err(MapError::Invalid("catalogue cursor complete"));
        }
        let mut placement_operations = 0;
        loop {
            if let Some(step) = stop_step(context.checkpoint()) {
                return Ok(step);
            }
            let batch_placement = matches!(
                self.phase,
                CataloguePhase::Placement | CataloguePhase::MatchPlacements
            );
            match self.advance()? {
                CatalogueAction::Transition => {}
                CatalogueAction::Unit => {
                    placement_operations += 1;
                    if batch_placement && placement_operations < PLACEMENT_OPERATIONS_PER_UNIT {
                        continue;
                    }
                    placement_operations = 0;
                    self.units_completed = self.units_completed.saturating_add(1);
                    if let Some(step) = stop_step(context.consume_unit()) {
                        return Ok(step);
                    }
                }
                CatalogueAction::Completed(result) => {
                    return self.complete_step(result, context);
                }
            }
        }
    }

    fn complete_step<P: WorkPhase>(
        &mut self,
        result: CatalogueResult,
        context: &mut StepContext<'_, P>,
    ) -> Result<ProducerStep<CatalogueResult>, MapError> {
        match context.checkpoint() {
            Checkpoint::Continue => {
                self.completed = true;
                Ok(ProducerStep::Completed(result))
            }
            Checkpoint::Yield => {
                self.result = Some(result);
                Ok(ProducerStep::Yielded)
            }
            Checkpoint::Cancel(_) => Ok(ProducerStep::Cancelled),
        }
    }
}

fn stop_step(checkpoint: Checkpoint) -> Option<ProducerStep<CatalogueResult>> {
    match checkpoint {
        Checkpoint::Continue => None,
        Checkpoint::Yield => Some(ProducerStep::Yielded),
        Checkpoint::Cancel(_) => Some(ProducerStep::Cancelled),
    }
}
