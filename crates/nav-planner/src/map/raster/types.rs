//! Public raster vocabulary: plans, progress, receipts, outcomes and the
//! durable tile-writing seam shared by every image-bake entry point.

use crate::map::formats::{ImageManifest, PlaneBounds};
use crate::map::identity::ImageIdentity;
use crate::map::identity::{BakePolicy, EncoderLibrary};
use crate::map::producer::ClientMapInput;
use crate::map::spatial::{TileKey, WorldBounds};
use crate::map::{MapError, Rows, Text};
use std::time::Duration;

/// Tile receipts share one durable checkpoint after this many completed tiles.
pub const CHECKPOINT_BATCH_TILES: usize = 64;

#[derive(Debug, Clone)]
pub struct ImagePlan {
    pub identity: ImageIdentity,
    pub extent: WorldBounds,
    pub planes: Vec<PlaneBounds>,
    pub max_lod: u8,
    pub(super) tiles: Vec<TileKey>,
    pub(super) base_tiles: Vec<TileKey>,
}

impl ImagePlan {
    pub fn tiles(&self) -> impl ExactSizeIterator<Item = TileKey> + '_ {
        self.tiles.iter().copied()
    }

    pub fn base_tiles(&self) -> impl ExactSizeIterator<Item = TileKey> + '_ {
        self.base_tiles.iter().copied()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PlanStats {
    pub map_squares: u32,
    pub loc_placements: u64,
    pub base_tiles: u32,
    pub pyramid_tiles: u32,
    pub max_record_bytes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RasterStage {
    ReadingCache,
    BaseTerrain { plane: u8 },
    Downsample { plane: u8, lod: u8 },
    Publishing,
}

#[derive(Debug, Clone, Copy)]
pub struct RasterProgress {
    pub stage: RasterStage,
    pub completed_tiles: u32,
    pub total_tiles: u32,
    pub planning_squares_completed: u32,
    pub planning_squares_total: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LodReceipt {
    pub plane: u8,
    pub lod: u8,
    pub tiles: u32,
    pub compressed_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct RasterMetrics {
    pub plan: PlanStats,
    pub lods: Vec<LodReceipt>,
    pub total_compressed_bytes: u64,
    pub peak_tracked_bytes: u64,
    pub elapsed: Duration,
}

#[derive(Debug, Clone)]
pub struct ImageBakeReport {
    pub manifest: ImageManifest,
    pub metrics: RasterMetrics,
}

/// Durable tile-writing seam for owned image bakes.
pub trait ImageTileSink {
    type Error: std::error::Error + 'static;

    /// `Ok(false)` means backpressure and MUST leave the tile unwritten.
    /// `Ok(true)` means the PNG was installed. Implementations MUST finish and
    /// release the write operation before returning, so no handle or lock can
    /// survive a cursor yield.
    fn write_tile(&mut self, key: TileKey, png: &[u8]) -> Result<bool, Self::Error>;
}

#[derive(Debug, thiserror::Error)]
pub enum ImageBakeError<E: std::error::Error + 'static> {
    /// The native image bake failed.
    #[error(transparent)]
    Native(#[from] MapError),
    /// The tile sink failed.
    #[error("image tile sink failed: {0}")]
    Sink(#[source] E),
}

impl ImageBakeError<MapError> {
    pub(super) fn into_map_error(self) -> MapError {
        match self {
            Self::Native(error) | Self::Sink(error) => error,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ImageBakeOutcome {
    Complete(ImageBakeReport),
    Paused(RasterMetrics),
}

pub fn bake_policy() -> BakePolicy {
    BakePolicy {
        algorithm: Text::new("native-sparse-terrain-v2").expect("static policy text"),
        encoder: EncoderLibrary {
            name: Text::new("png").expect("static encoder name"),
            version: Text::new(env!("NAV_PNG_VERSION")).expect("locked encoder version"),
        },
        libraries: Rows::new(vec![
            EncoderLibrary {
                name: Text::new("crc32fast").expect("static library name"),
                version: Text::new(env!("NAV_CRC32FAST_VERSION"))
                    .expect("locked crc32fast version"),
            },
            EncoderLibrary {
                name: Text::new("fdeflate").expect("static library name"),
                version: Text::new(env!("NAV_FDEFLATE_VERSION")).expect("locked fdeflate version"),
            },
            EncoderLibrary {
                name: Text::new("flate2").expect("static library name"),
                version: Text::new(env!("NAV_FLATE2_VERSION")).expect("locked flate2 version"),
            },
            EncoderLibrary {
                name: Text::new("miniz_oxide").expect("static library name"),
                version: Text::new(env!("NAV_MINIZ_OXIDE_VERSION"))
                    .expect("locked miniz_oxide version"),
            },
        ])
        .expect("static libraries are canonical"),
        options: Text::new("rgba8;258x258;gutter=1;compression=high;filter=adaptive")
            .expect("static encoder options"),
    }
}

pub fn image_identity(input: ClientMapInput<'_>) -> Result<ImageIdentity, MapError> {
    Ok(ImageIdentity {
        revision: input.revision,
        policy: bake_policy().identity()?,
    })
}
