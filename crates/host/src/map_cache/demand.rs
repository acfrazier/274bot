//! Demand and status vocabulary for map bake requests.

use crate::map_cache::error::MapCacheError;
use nav_planner::map::cache::BakeStage;
use nav_planner::map::formats::MAX_IMAGE_TILES;
use nav_planner::map::MapError;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapDemand {
    CatalogueOnly,
    /// Catalogue plus terrain, baking terrain locally when it is not ready.
    Images,
    /// Catalogue plus already-published terrain only: the worker derives a
    /// missing catalogue but never starts a terrain bake. When the terrain is
    /// gone by the image stage the demand settles Ready without images.
    ReadyImages,
}

impl MapDemand {
    pub(in crate::map_cache) fn wants_images(self) -> bool {
        matches!(self, Self::Images | Self::ReadyImages)
    }

    /// Worker demand flag: what the image stage may do.
    pub(in crate::map_cache) fn flag(self) -> usize {
        match self {
            Self::CatalogueOnly => DEMAND_CATALOGUE,
            Self::Images => DEMAND_BAKE_IMAGES,
            Self::ReadyImages => DEMAND_ADOPT_IMAGES,
        }
    }
}

pub(super) const DEMAND_CATALOGUE: usize = 0;
pub(super) const DEMAND_BAKE_IMAGES: usize = 1;
pub(in crate::map_cache) const DEMAND_ADOPT_IMAGES: usize = 2;

pub(super) fn upgrade_demand(flag: &AtomicUsize, demand: MapDemand) {
    match demand {
        MapDemand::Images => flag.store(DEMAND_BAKE_IMAGES, AtomicOrdering::Release),
        MapDemand::ReadyImages => {
            let _ = flag.compare_exchange(
                DEMAND_CATALOGUE,
                DEMAND_ADOPT_IMAGES,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            );
        }
        MapDemand::CatalogueOnly => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapStage {
    ReadingCache,
    DerivingPois,
    BakingPlane,
    BuildingZoomLevels,
    Publishing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapProgress {
    pub stage: MapStage,
    pub completed: u32,
    pub total: u32,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapJobStatus {
    Queued,
    Running(MapProgress),
    Ready,
    Paused,
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BakePlan {
    pub planned_units: u32,
    pub stage: BakeStage,
}

impl BakePlan {
    pub fn checked(self) -> Result<Self, MapCacheError> {
        if self.planned_units == 0 || self.planned_units as usize > MAX_IMAGE_TILES {
            return Err(MapCacheError::Map(MapError::Limit("bake unit count")));
        }
        Ok(self)
    }
}

/// The plan of a catalogue cursor: one unit once its output is ready.
pub fn catalogue_plan<T>(output: Option<&T>) -> Option<BakePlan> {
    output.map(|_| BakePlan {
        planned_units: 1,
        stage: BakeStage::Catalogue,
    })
}
