//! Host-owned charges added to a bake cursor's independently measured reservation.

use crate::map_cache::bake_job::MapBakeJob;
use crate::map_cache::census::{ArtifactRootSummary, CensusDirectory, KindDirectoryEntry};
use crate::map_cache::error::MapCacheError;
use crate::map_cache::job::ActiveJob;
use crate::map_cache::profile::ArtifactKind;
use crate::map_cache::ready::{ReadyCatalogue, ReadyImages, ReadyMap};
use crate::map_cache::request::{BakeRequest, MapBakeInput, MapBakeResult};
use crate::map_cache::{
    MAP_BAKE_PATH_NODE_BYTES, MAP_BAKE_PATH_OWNER_COUNT, MAP_BAKE_PATH_SUFFIX_RESERVE_BYTES,
    MAP_BAKE_REQUIRED_PATH_NODE_COUNT, MAX_ARTIFACT_ROOT_ENTRIES, MAX_CACHE_ARTIFACT_ROOTS,
    MAX_CENSUS_NAME_BYTES, MAX_CENSUS_PATH_BYTES,
};
use api::work::WorkCharge;
use nav_planner::map::cache::{
    Checkpoint, CompletedUnit, ReadyCatalogue as NavReadyCatalogue, ReadyImages as NavReadyImages,
};
use nav_planner::map::formats::{TileReceipt, MAX_IMAGE_TILES, MAX_JSON_BYTES, MAX_PNG_BYTES};
use nav_planner::map::MapError;
use std::ffi::OsString;

fn map_bake_limit() -> MapCacheError {
    MapCacheError::Map(MapError::Limit("map-bake work charge"))
}

fn checked_total(values: impl IntoIterator<Item = usize>) -> Result<usize, MapCacheError> {
    values
        .into_iter()
        .try_fold(0usize, |sum, bytes| sum.checked_add(bytes))
        .ok_or_else(map_bake_limit)
}

fn checked_product_total(
    terms: impl IntoIterator<Item = (usize, usize)>,
) -> Result<usize, MapCacheError> {
    terms
        .into_iter()
        .try_fold(0usize, |sum, (size, count)| {
            sum.checked_add(size.checked_mul(count)?)
        })
        .ok_or_else(map_bake_limit)
}

/// Add host-owned job, path, checkpoint and file-backed ready-state costs to
/// the navigation cursor's independently measured reservation.
pub(super) fn host_map_bake_charge(
    request: &BakeRequest,
    producer: WorkCharge,
) -> Result<WorkCharge, MapCacheError> {
    let input_bytes = host_input_bytes(request, producer.input_bytes())?;
    let scratch_bytes = host_scratch_bytes(&producer)?;
    let result_bytes = host_result_bytes(producer.result_bytes())?;
    let operation_handles = producer
        .operation_handles()
        .checked_add(4)
        .ok_or_else(map_bake_limit)?
        .max(4);
    Ok(WorkCharge::new(
        input_bytes,
        scratch_bytes,
        result_bytes,
        operation_handles,
    ))
}

fn host_input_bytes(request: &BakeRequest, producer_input: usize) -> Result<usize, MapCacheError> {
    let path_bytes = request
        .partial_dir_arc()
        .capacity()
        .checked_add(MAP_BAKE_PATH_SUFFIX_RESERVE_BYTES)
        .and_then(|bytes| bytes.checked_mul(MAP_BAKE_PATH_OWNER_COUNT))
        .ok_or_else(map_bake_limit)?;
    let checkpoint_bytes = MAX_IMAGE_TILES
        .checked_mul(std::mem::size_of::<CompletedUnit>())
        .ok_or_else(map_bake_limit)?;
    let host = checked_total([
        std::mem::size_of::<MapBakeInput>(),
        std::mem::size_of::<MapBakeJob>(),
        std::mem::size_of::<ActiveJob>(),
        std::mem::size_of::<Checkpoint>(),
        // Decoded rows can retain <2*MAX capacity while verified rows grow to MAX.
        checkpoint_bytes.checked_mul(3).ok_or_else(map_bake_limit)?,
        path_bytes,
        census_input_bytes()?,
        MAP_BAKE_PATH_NODE_BYTES * MAP_BAKE_REQUIRED_PATH_NODE_COUNT,
    ])?;
    host.checked_add(producer_input).ok_or_else(map_bake_limit)
}

fn census_input_bytes() -> Result<usize, MapCacheError> {
    checked_product_total([
        (std::mem::size_of::<u16>(), MAX_CACHE_ARTIFACT_ROOTS),
        (
            std::mem::size_of::<(u16, ArtifactKind)>(),
            2 * MAX_CACHE_ARTIFACT_ROOTS,
        ),
        (
            std::mem::size_of::<KindDirectoryEntry>(),
            MAX_ARTIFACT_ROOT_ENTRIES,
        ),
        (
            std::mem::size_of::<ArtifactRootSummary>(),
            MAX_CACHE_ARTIFACT_ROOTS,
        ),
        (
            std::mem::size_of::<CensusDirectory>(),
            2 * MAX_ARTIFACT_ROOT_ENTRIES,
        ),
        (std::mem::size_of::<usize>(), 4 * MAX_ARTIFACT_ROOT_ENTRIES),
        (
            std::mem::size_of::<OsString>(),
            2 * MAX_ARTIFACT_ROOT_ENTRIES,
        ),
        (
            1,
            MAX_CENSUS_NAME_BYTES * MAX_ARTIFACT_ROOT_ENTRIES + 2 * MAX_CENSUS_PATH_BYTES,
        ),
    ])
}

fn host_scratch_bytes(producer: &WorkCharge) -> Result<usize, MapCacheError> {
    let identity_read_scratch_bytes = MAX_JSON_BYTES.checked_add(1).ok_or_else(map_bake_limit)?;
    let census_scratch_bytes = checked_total([
        64 * 1024,
        256,
        2 * MAX_CENSUS_PATH_BYTES + MAP_BAKE_PATH_SUFFIX_RESERVE_BYTES,
        identity_read_scratch_bytes,
    ])?;
    let verification_scratch_bytes = MAX_JSON_BYTES
        .max(MAX_PNG_BYTES as usize)
        .checked_add(1)
        .ok_or_else(map_bake_limit)?;
    let serialization_scratch_bytes = MAX_JSON_BYTES
        .checked_mul(2)
        .and_then(|bytes| bytes.checked_add(1))
        .ok_or_else(map_bake_limit)?;
    // Census reads, resumed-payload verification, producer cursor work, and
    // JSON finalization occupy separate stages. The cursor is discarded
    // before finalization so its scratch cannot overlap those JSON buffers.
    [
        census_scratch_bytes,
        verification_scratch_bytes,
        producer.scratch_bytes(),
        serialization_scratch_bytes,
    ]
    .into_iter()
    .max()
    .ok_or_else(map_bake_limit)
}

fn host_result_bytes(producer_result: usize) -> Result<usize, MapCacheError> {
    let ready_image_bytes = MAX_IMAGE_TILES
        .checked_mul(std::mem::size_of::<TileReceipt>())
        .ok_or_else(map_bake_limit)?;
    let host = checked_total([
        std::mem::size_of::<MapBakeResult>(),
        std::mem::size_of::<NavReadyCatalogue>(),
        std::mem::size_of::<NavReadyImages>(),
        std::mem::size_of::<ReadyMap>(),
        std::mem::size_of::<ReadyCatalogue>(),
        std::mem::size_of::<ReadyImages>(),
        MAX_JSON_BYTES,
        ready_image_bytes,
    ])?;
    host.checked_add(producer_result).ok_or_else(map_bake_limit)
}
