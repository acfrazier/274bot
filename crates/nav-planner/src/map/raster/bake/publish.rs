//! Manifest publication and pause-checkpoint phases: receipt collection,
//! manifest construction, durable publication and pause resumption.

use super::{ImageBakeCursor, RasterBakeAction, RasterBakePhase};
use crate::map::cache::{BakeStage, UnitKey};
use crate::map::formats::{ColorFormat, ImageManifest, TileReceipt};
use crate::map::identity::IMAGE_SCHEMA;
use crate::map::raster::codec::{atomic_write, metrics_from, write_checkpoint};
use crate::map::raster::types::ImageBakeReport;
use crate::map::raster::{RasterProgress, RasterStage};
use crate::map::spatial::{TILE_GUTTER, TILE_INTERIOR};
use crate::map::MapError;
use crate::map::Rows;

pub(super) fn advance_manifest_receipts(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    if cursor.receipts.len() >= cursor.completed.len() {
        cursor.phase = RasterBakePhase::ManifestBuild;
        return Ok(RasterBakeAction::Transition);
    }
    let unit = cursor.completed[cursor.receipts.len()];
    let UnitKey::Terrain { tile } = unit.key else {
        return Err(MapError::Invalid("image checkpoint unit"));
    };
    cursor.receipts.push(TileReceipt {
        key: tile,
        payload: unit.payload,
    });
    cursor.phase = RasterBakePhase::ManifestReceipts;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_manifest_build(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    let plan = cursor.plan.as_ref().ok_or(MapError::NotReady)?;
    if cursor.completed.len() != plan.tiles.len() {
        return Err(MapError::Invalid("incomplete image plan"));
    }
    cursor.progress = RasterProgress {
        stage: RasterStage::Publishing,
        completed_tiles: cursor.progress.total_tiles,
        total_tiles: cursor.progress.total_tiles,
        planning_squares_completed: 0,
        planning_squares_total: None,
    };
    let identity = plan.identity;
    cursor.manifest = Some(ImageManifest {
        schema: IMAGE_SCHEMA,
        identity,
        key: identity.key()?,
        extent: plan.extent,
        planes: Rows::new(plan.planes.clone())?,
        max_lod: plan.max_lod,
        interior: TILE_INTERIOR,
        gutter: TILE_GUTTER,
        color: ColorFormat::Rgba8Unorm,
        tiles: Rows::new(std::mem::take(&mut cursor.receipts))?,
    });
    cursor.phase = RasterBakePhase::ManifestWrite;
    Ok(RasterBakeAction::Unit)
}

pub(super) fn advance_manifest_write<K>(
    cursor: &mut ImageBakeCursor,
    keep_running: &mut K,
) -> Result<RasterBakeAction, MapError>
where
    K: FnMut(RasterProgress) -> bool,
{
    cursor.progress = RasterProgress {
        stage: RasterStage::Publishing,
        completed_tiles: cursor.progress.total_tiles,
        total_tiles: cursor.progress.total_tiles,
        planning_squares_completed: 0,
        planning_squares_total: None,
    };
    let manifest = cursor
        .manifest
        .as_ref()
        .ok_or(MapError::Invalid("missing image manifest"))?;
    let manifest_bytes = manifest.encode()?;
    let retained_bytes = cursor.observe_memory();
    cursor
        .tracker
        .observe(retained_bytes + manifest_bytes.capacity() as u64);
    if cursor.checkpoint_enabled {
        publish_manifest(cursor, &manifest_bytes)?;
    }
    let _ = keep_running(cursor.progress);
    cursor.result = Some(ImageBakeReport {
        manifest: cursor
            .manifest
            .take()
            .ok_or(MapError::Invalid("missing image manifest"))?,
        metrics: metrics_from(
            &cursor.completed,
            cursor.plan_stats,
            cursor.tracker.peak,
            cursor.started.elapsed(),
        ),
    });
    cursor.phase = RasterBakePhase::Complete;
    Ok(RasterBakeAction::Unit)
}

fn publish_manifest(cursor: &ImageBakeCursor, manifest_bytes: &[u8]) -> Result<(), MapError> {
    atomic_write(&cursor.directory.join("manifest.json"), manifest_bytes)?;
    write_checkpoint(
        &cursor.directory,
        cursor.identity,
        BakeStage::Publishing,
        cursor.progress.total_tiles,
        &cursor.completed,
    )
}

pub(super) fn advance_pause_checkpoint(
    cursor: &mut ImageBakeCursor,
) -> Result<RasterBakeAction, MapError> {
    let Some(stage) = cursor.checkpoint_stage.take() else {
        return Err(MapError::Invalid("missing image pause stage"));
    };
    if cursor.checkpoint_enabled {
        write_checkpoint(
            &cursor.directory,
            cursor.identity,
            stage,
            cursor.progress.total_tiles,
            &cursor.completed,
        )?;
    }
    cursor.phase = match stage {
        BakeStage::BaseTerrain => RasterBakePhase::StartBaseGroup,
        BakeStage::Downsample => RasterBakePhase::DownsampleScan,
        BakeStage::Catalogue | BakeStage::Publishing => {
            return Err(MapError::Invalid("invalid image pause stage"));
        }
    };
    Ok(RasterBakeAction::Paused)
}
