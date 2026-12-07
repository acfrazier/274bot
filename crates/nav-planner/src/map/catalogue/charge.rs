//! Pure upper-bound work charge for the catalogue cursor.

use super::bounds::{
    game_data_initializer_peak_bound, game_data_retained_owner_bound, game_data_source_bounds,
    VECTOR_CAPACITY_HEADROOM,
};
use super::quest::{QuestStartEntry, QuestStartPlacement};
use super::{CatalogueCursor, CatalogueResult, MapMarkerMatch, MAX_RETAINED_CANDIDATES};
use crate::map::cache_revision::CatalogueLocDefinition as LocDefinition;
use crate::map::formats::{CoverageIssue, MAX_POIS};
use crate::map::poi::{CapabilityEvidence, PoiRecord};
use crate::map::producer::{charge_product, charge_sum, make_work_charge, ClientMapInput};
use crate::map::records::{
    RecordOffset, MAX_MAP_LOC_PLACEMENTS_PER_RECORD, MAX_MAP_RECORDS, MAX_MAP_RECORD_BYTES,
};
use crate::map::{MapError, Text};
use api_read::work::WorkCharge;
use client_data::map_cache::{LocPlacement, MapIndexEntry, MAP_PLANES, MAP_SQUARE_SIZE};

impl CatalogueCursor {
    /// Pure upper bound for the cursor charge. It does not inspect the
    /// process-global OnceLock: every job reserves the cold initializer peak.
    pub fn work_charge(input: ClientMapInput<'_>) -> Result<WorkCharge, MapError> {
        let input = ClientMapInput::new(input.revision, input.jag_dir, input.snapshot_dir)?;
        let source = game_data_source_bounds(input.revision)?;
        let max_definitions = u16::MAX as usize;
        let game_data_owner = game_data_retained_owner_bound(source)?;
        let game_data_peak = game_data_initializer_peak_bound(source)?;
        let game_data_scratch = game_data_peak
            .checked_sub(game_data_owner)
            .ok_or(MapError::Limit("producer work charge"))?;
        let input_bytes = charge_input_bytes(&input, max_definitions, source)?;
        let scratch_bytes = charge_scratch_bytes(source, game_data_scratch)?;
        let result_bytes = charge_result_bytes()?;
        make_work_charge(input_bytes, scratch_bytes, result_bytes)
    }
}

fn charge_input_bytes(
    input: &ClientMapInput<'_>,
    max_definitions: usize,
    source: super::bounds::GameDataSourceBounds,
) -> Result<usize, MapError> {
    let input_path_bytes = charge_input_paths(input)?;
    let loc_definition_bytes = charge_sum([
        charge_product(max_definitions, std::mem::size_of::<LocDefinition>())?,
        charge_product(2, crate::map::client_cache::MAX_JAG_UNPACKED_BYTES as usize)?,
    ])?;
    let quest_catalog_bytes = charge_quest_catalog(source)?;
    let marker_matching_bytes = charge_marker_matching(source)?;
    let retained_candidate_bytes = charge_retained_candidates()?;
    let cache_reader_bytes = charge_cache_reader()?;
    let placement_capacity = charge_product(
        2 * MAX_MAP_LOC_PLACEMENTS_PER_RECORD,
        std::mem::size_of::<LocPlacement>(),
    )?;
    let land_capacity = charge_land_capacity()?;
    charge_sum([
        std::mem::size_of::<CatalogueCursor>(),
        input_path_bytes,
        loc_definition_bytes,
        quest_catalog_bytes,
        marker_matching_bytes,
        retained_candidate_bytes,
        cache_reader_bytes,
        charge_product(2, placement_capacity)?,
        charge_product(2, land_capacity)?,
        game_data_owner_of(source)?,
    ])
}

fn game_data_owner_of(source: super::bounds::GameDataSourceBounds) -> Result<usize, MapError> {
    game_data_retained_owner_bound(source)
}

fn charge_input_paths(input: &ClientMapInput<'_>) -> Result<usize, MapError> {
    charge_sum([
        charge_product(
            2,
            charge_sum([
                input.jag_dir.as_os_str().len(),
                input.snapshot_dir.as_os_str().len(),
            ])?,
        )?,
        charge_sum([input.jag_dir.as_os_str().len(), "versionlist".len()])?,
        charge_sum([input.snapshot_dir.as_os_str().len(), "maps.bin".len()])?,
    ])
}

fn charge_quest_catalog(source: super::bounds::GameDataSourceBounds) -> Result<usize, MapError> {
    charge_sum([
        charge_product(
            2 * source.quest_start_rows,
            std::mem::size_of::<QuestStartEntry>(),
        )?,
        charge_product(
            2 * source.npc_placement_rows,
            std::mem::size_of::<QuestStartPlacement>(),
        )?,
        charge_product(2, source.string_bytes)?,
    ])
}

fn charge_marker_matching(source: super::bounds::GameDataSourceBounds) -> Result<usize, MapError> {
    let marker_capacity = charge_product(VECTOR_CAPACITY_HEADROOM, MAX_POIS)?;
    let quest_match_capacity = charge_product(
        VECTOR_CAPACITY_HEADROOM,
        charge_product(MAX_POIS, source.quest_start_rows)?,
    )?;
    let quest_target_index_capacity =
        charge_product(VECTOR_CAPACITY_HEADROOM, source.quest_start_rows)?;
    charge_sum([
        charge_product(marker_capacity, std::mem::size_of::<MapMarkerMatch>())?,
        charge_product(quest_match_capacity, std::mem::size_of::<u8>())?,
        charge_product(
            quest_target_index_capacity,
            std::mem::size_of::<(i32, usize)>(),
        )?,
    ])
}

fn charge_retained_candidates() -> Result<usize, MapError> {
    charge_sum([
        charge_product(
            MAX_RETAINED_CANDIDATES,
            std::mem::size_of::<super::RetainedCandidate>(),
        )?,
        charge_product(
            crate::map::client_cache::MAX_MAP_INDEX_ROWS,
            std::mem::size_of::<usize>(),
        )?,
    ])
}

fn charge_cache_reader() -> Result<usize, MapError> {
    charge_sum([
        charge_product(
            crate::map::client_cache::MAX_MAP_INDEX_ROWS,
            std::mem::size_of::<MapIndexEntry>(),
        )?,
        charge_product(MAX_MAP_RECORDS, std::mem::size_of::<RecordOffset>())?,
        MAX_MAP_RECORD_BYTES,
        crate::map::client_cache::MAX_JAG_ARCHIVE_RETAINED_BYTES as usize,
    ])
}

fn charge_land_capacity() -> Result<usize, MapError> {
    charge_product(
        usize::from(MAP_PLANES) * usize::from(MAP_SQUARE_SIZE) * usize::from(MAP_SQUARE_SIZE),
        std::mem::size_of::<crate::map::client_cache::GroundCell>(),
    )
}

fn charge_scratch_bytes(
    source: super::bounds::GameDataSourceBounds,
    game_data_scratch: usize,
) -> Result<usize, MapError> {
    let definition_rows = charge_product(
        u16::MAX as usize,
        crate::map::cache_revision::CATALOGUE_DECODED_DEFINITION_ROW_BYTES,
    )?;
    let jag_open_scratch = (crate::map::client_cache::MAX_JAG_READ_PEAK_BYTES
        - crate::map::client_cache::MAX_JAG_ARCHIVE_RETAINED_BYTES)
        as usize;
    let jag_member_scratch = charge_sum([
        (crate::map::client_cache::MAX_JAG_MEMBER_PEAK_BYTES
            - crate::map::client_cache::MAX_JAG_ARCHIVE_RETAINED_BYTES) as usize,
        definition_rows,
    ])?;
    let quest_matching_scratch = charge_sum([
        charge_product(
            2 * source.quest_start_rows,
            std::mem::size_of::<String>() + 3 * std::mem::size_of::<usize>(),
        )?,
        charge_product(2, source.string_bytes)?,
    ])?;
    let placement_scratch = charge_sum([
        charge_product(
            2 * MAX_MAP_LOC_PLACEMENTS_PER_RECORD,
            std::mem::size_of::<LocPlacement>(),
        )?,
        charge_land_capacity()?,
        Text::MAX_BYTES,
    ])?;
    [
        game_data_scratch,
        jag_open_scratch,
        jag_member_scratch,
        quest_matching_scratch,
        placement_scratch,
    ]
    .into_iter()
    .max()
    .ok_or(MapError::Limit("producer work charge"))
}

fn charge_result_bytes() -> Result<usize, MapError> {
    let poi_rows = charge_product(2 * MAX_POIS, std::mem::size_of::<PoiRecord>())?;
    let evidence_rows =
        charge_product(2 * MAX_POIS * 8, std::mem::size_of::<CapabilityEvidence>())?;
    let record_text = charge_product(MAX_POIS, 2 * 9 * Text::MAX_BYTES)?;
    let unresolved = charge_product(
        128,
        std::mem::size_of::<CoverageIssue>() + 2 * Text::MAX_BYTES,
    )?;
    charge_sum([
        std::mem::size_of::<CatalogueResult>(),
        poi_rows,
        evidence_rows,
        record_text,
        unresolved,
    ])
}
