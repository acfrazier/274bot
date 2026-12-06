//! The counting bake cursor: one catalogue unit, or one terrain tile per step.

use std::path::PathBuf;
use std::sync::Arc;

use api::work::{Checkpoint as WorkCheckpoint, MapBakePhase, StepContext};
use nav_planner::map::cache::{BakeStage, CompletedUnit, UnitKey};
use nav_planner::map::formats::{
    ClientPois, ColorFormat, Coverage, CoverageLevel, ImageManifest, PlaneBounds, TileReceipt,
};
use nav_planner::map::identity::{CATALOGUE_SCHEMA, IMAGE_SCHEMA};
use nav_planner::map::poi::PoiRecord;
use nav_planner::map::spatial::{WorldBounds, TILE_GUTTER, TILE_INTERIOR};
use nav_planner::map::Rows;

use super::{fixture_png, CountingMapProducer};
use crate::map_cache::{
    ArtifactKind, BakePlan, BakeRequest, BakeWriter, MapBakeCursor, MapBakeCursorOutput,
    MapBakeCursorStep, MapCacheError, MapProgressSnapshot, MapStage,
};

pub(super) struct CountingCursor {
    artifact: ArtifactKind,
    catalogue_identity: nav_planner::map::identity::CatalogueIdentity,
    image_identity: nav_planner::map::identity::ImageIdentity,
    partial_dir: Arc<PathBuf>,
    plan: BakePlan,
    progress: MapProgressSnapshot,
    next_tile: usize,
    tiles: Vec<TileReceipt>,
    completed: Vec<CompletedUnit>,
}

impl CountingCursor {
    pub(super) fn new(request: &BakeRequest, partial_dir: Arc<PathBuf>) -> Self {
        let artifact = request.artifact();
        let (plan, progress) = match artifact {
            ArtifactKind::Catalogue => (
                BakePlan {
                    planned_units: 1,
                    stage: BakeStage::Catalogue,
                },
                MapProgressSnapshot {
                    stage: MapStage::DerivingPois,
                    completed: 0,
                    total: Some(1),
                },
            ),
            ArtifactKind::Images => (
                BakePlan {
                    planned_units: CountingMapProducer::TILES.len() as u32,
                    stage: BakeStage::BaseTerrain,
                },
                MapProgressSnapshot {
                    stage: MapStage::BakingPlane,
                    completed: 0,
                    total: Some(CountingMapProducer::TILES.len() as u32),
                },
            ),
        };
        Self {
            artifact,
            catalogue_identity: request.descriptor().catalogue_identity(),
            image_identity: request.descriptor().image_identity(),
            partial_dir,
            plan,
            progress,
            next_tile: 0,
            tiles: Vec::with_capacity(CountingMapProducer::TILES.len()),
            completed: Vec::with_capacity(1),
        }
    }

    fn catalogue(&self) -> Result<ClientPois, MapCacheError> {
        Ok(ClientPois {
            schema: CATALOGUE_SCHEMA,
            identity: self.catalogue_identity,
            coverage: Coverage {
                npc_placements: CoverageLevel::Unavailable,
                bank_services: CoverageLevel::Limited,
                place_labels: CoverageLevel::Unavailable,
                unresolved: Rows::new(Vec::new())?,
            },
            records: Rows::<PoiRecord, 4096>::new(Vec::new())?,
        })
    }

    fn manifest(&mut self) -> Result<ImageManifest, MapCacheError> {
        let bounds = WorldBounds {
            west: 3200,
            south: 3200,
            east: 3328,
            north: 3328,
        };
        Ok(ImageManifest {
            schema: IMAGE_SCHEMA,
            identity: self.image_identity,
            key: self.image_identity.key()?,
            extent: bounds,
            planes: Rows::new(vec![PlaneBounds { plane: 0, bounds }])?,
            max_lod: 1,
            interior: TILE_INTERIOR,
            gutter: TILE_GUTTER,
            color: ColorFormat::Rgba8Unorm,
            tiles: Rows::new(std::mem::take(&mut self.tiles))?,
        })
    }

    fn step_catalogue(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
    ) -> Result<MapBakeCursorStep, MapCacheError> {
        let pois = self.catalogue()?;
        self.progress.completed = 1;
        if matches!(context.consume_unit(), WorkCheckpoint::Cancel(_)) {
            return Ok(MapBakeCursorStep::Cancelled);
        }
        Ok(MapBakeCursorStep::Completed(
            MapBakeCursorOutput::Catalogue(pois),
        ))
    }

    fn step_image(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        writer: Option<&mut BakeWriter>,
    ) -> Result<MapBakeCursorStep, MapCacheError> {
        let Some(writer) = writer else {
            return Ok(MapBakeCursorStep::Yielded);
        };
        if writer.directory() != self.partial_dir.as_path() {
            return Err(MapCacheError::Map(nav_planner::map::MapError::Path));
        }
        let key = CountingMapProducer::TILES[self.next_tile];
        let unit = UnitKey::Terrain { tile: key };
        let receipt = match writer.completed_receipt(unit) {
            Some(receipt) => receipt,
            None => {
                let png = fixture_png(self.next_tile as u8 + 1);
                let receipt = writer.write_image_tile(unit, &png)?;
                self.completed.push(CompletedUnit {
                    key: unit,
                    payload: receipt,
                });
                receipt
            }
        };
        self.tiles.push(TileReceipt {
            key,
            payload: receipt,
        });
        self.next_tile += 1;
        self.progress.completed = self.next_tile as u32;
        if matches!(context.consume_unit(), WorkCheckpoint::Cancel(_)) {
            return Ok(MapBakeCursorStep::Cancelled);
        }
        if self.next_tile == CountingMapProducer::TILES.len() {
            Ok(MapBakeCursorStep::Completed(MapBakeCursorOutput::Images(
                self.manifest()?,
            )))
        } else {
            Ok(MapBakeCursorStep::Yielded)
        }
    }
}

impl MapBakeCursor for CountingCursor {
    fn plan(&self) -> Option<BakePlan> {
        Some(self.plan)
    }

    fn step(
        &mut self,
        context: &mut StepContext<'_, MapBakePhase>,
        writer: Option<&mut BakeWriter>,
    ) -> Result<MapBakeCursorStep, MapCacheError> {
        match context.checkpoint() {
            WorkCheckpoint::Cancel(_) => Ok(MapBakeCursorStep::Cancelled),
            WorkCheckpoint::Yield => Ok(MapBakeCursorStep::Yielded),
            WorkCheckpoint::Continue => match self.artifact {
                ArtifactKind::Catalogue => self.step_catalogue(context),
                ArtifactKind::Images => self.step_image(context, writer),
            },
        }
    }

    fn progress(&self) -> MapProgressSnapshot {
        self.progress
    }

    fn take_completed_units(&mut self) -> Vec<CompletedUnit> {
        std::mem::take(&mut self.completed)
    }
}
