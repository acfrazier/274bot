//! Tile PNG codec, durable tile writes, checkpoint publication and the
//! bounded byte accounting shared by the image-bake cursor.

use super::types::ImageTileSink;
use super::types::{LodReceipt, PlanStats, RasterMetrics, CHECKPOINT_BATCH_TILES};
use crate::map::cache::{
    ArtifactIdentity, BakeStage, Checkpoint, CompletedUnit, UnitKey, CHECKPOINT_SCHEMA,
};
use crate::map::formats::{PayloadReceipt, TileReceipt, MAX_IMAGE_BYTES, MAX_PNG_BYTES};
use crate::map::identity::{Digest, ImageIdentity};
use crate::map::spatial::{TileKey, TILE_PIXELS, TILE_RGBA_BYTES};
use crate::map::{MapError, Rows};
use png::{BitDepth, ColorType, Compression, Decoder, Encoder, Filter};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::time::Duration;

#[derive(Default)]
pub(super) struct MemoryTracker {
    pub(super) peak: u64,
}

impl MemoryTracker {
    pub(super) fn observe(&mut self, bytes: u64) {
        self.peak = self.peak.max(bytes);
    }
}

pub(super) struct AtomicImageTileSink<'a> {
    directory: &'a Path,
}

impl<'a> AtomicImageTileSink<'a> {
    pub(super) fn new(directory: &'a Path) -> Self {
        Self { directory }
    }
}

impl ImageTileSink for AtomicImageTileSink<'_> {
    type Error = MapError;

    fn write_tile(&mut self, key: TileKey, png: &[u8]) -> Result<bool, Self::Error> {
        atomic_write(&self.directory.join(key.relative_path()?), png)?;
        Ok(true)
    }
}

pub(super) fn encode_png(rgba: &[u8]) -> Result<Vec<u8>, MapError> {
    if rgba.len() != TILE_RGBA_BYTES {
        return Err(MapError::Invalid("RGBA tile length"));
    }
    let mut bytes = Vec::new();
    {
        let mut encoder = Encoder::new(&mut bytes, TILE_PIXELS, TILE_PIXELS);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(BitDepth::Eight);
        encoder.set_compression(Compression::High);
        encoder.set_filter(Filter::Adaptive);
        let mut writer = encoder
            .write_header()
            .map_err(|_| MapError::Invalid("PNG encode header"))?;
        writer
            .write_image_data(rgba)
            .map_err(|_| MapError::Invalid("PNG encode data"))?;
    }
    if bytes.len() > MAX_PNG_BYTES as usize {
        return Err(MapError::Limit("compressed PNG bytes"));
    }
    Ok(bytes)
}

pub(super) fn decode_png(bytes: &[u8]) -> Result<Vec<u8>, MapError> {
    let mut output = Vec::new();
    decode_png_into(bytes, &mut output)?;
    Ok(output)
}

fn open_tile_decoder(bytes: &[u8]) -> Result<png::Reader<Cursor<&[u8]>>, MapError> {
    let mut options = png::DecodeOptions::default();
    options.set_ignore_crc(false);
    options.set_ignore_adler32(false);
    let decoder = Decoder::new_with_options(Cursor::new(bytes), options);
    decoder
        .read_info()
        .map_err(|_| MapError::Invalid("PNG decode header"))
}

fn validate_tile_info(info: &png::Info) -> Result<(), MapError> {
    if info.width != TILE_PIXELS
        || info.height != TILE_PIXELS
        || info.color_type != ColorType::Rgba
        || info.bit_depth != BitDepth::Eight
    {
        return Err(MapError::Invalid("PNG child format"));
    }
    Ok(())
}

/// Decode one 258×258 RGBA8 tile into `output`, reusing its allocation.
/// Chunk CRCs and the zlib Adler-32 are checked, and the stream must reach
/// IEND, so a truncated or damaged file is an error.
pub(super) fn decode_png_into(bytes: &[u8], output: &mut Vec<u8>) -> Result<(), MapError> {
    let mut reader = open_tile_decoder(bytes)?;
    validate_tile_info(reader.info())?;
    let size = reader
        .output_buffer_size()
        .ok_or(MapError::Limit("PNG decode bytes"))?;
    if size != TILE_RGBA_BYTES {
        return Err(MapError::Invalid("PNG decoded length"));
    }
    output.resize(size, 0);
    let frame = reader
        .next_frame(output)
        .map_err(|_| MapError::Invalid("PNG decode data"))?;
    if frame.buffer_size() != TILE_RGBA_BYTES {
        return Err(MapError::Invalid("PNG frame length"));
    }
    reader
        .finish()
        .map_err(|_| MapError::Invalid("PNG trailing chunks"))?;
    Ok(())
}

fn ensure_payload_size(len: usize) -> Result<(), MapError> {
    if len == 0 {
        return Err(MapError::Invalid("empty payload"));
    }
    if len > MAX_PNG_BYTES as usize {
        return Err(MapError::Limit("payload bytes"));
    }
    Ok(())
}

fn ensure_projected_bytes(current: u64, added: u64) -> Result<u64, MapError> {
    let projected = current
        .checked_add(added)
        .ok_or(MapError::Limit("image bytes"))?;
    if projected > MAX_IMAGE_BYTES {
        return Err(MapError::Limit("image bytes"));
    }
    Ok(projected)
}

pub(super) fn ensure_tile_can_write(
    key: TileKey,
    png: &[u8],
    completed_keys: &BTreeSet<TileKey>,
    completed_bytes: u64,
) -> Result<(), MapError> {
    key.bounds()?;
    if completed_keys.contains(&key) {
        return Err(MapError::Duplicate("completed tile"));
    }
    ensure_payload_size(png.len())?;
    ensure_projected_bytes(completed_bytes, png.len() as u64)?;
    Ok(())
}

pub(super) fn complete_tile(
    key: TileKey,
    png: &[u8],
    completed: &mut Vec<CompletedUnit>,
    completed_keys: &mut BTreeSet<TileKey>,
    completed_bytes: &mut u64,
) -> Result<(), MapError> {
    let payload = PayloadReceipt {
        bytes: png.len() as u32,
        sha256: Digest::of(png),
    };
    let projected_bytes = ensure_projected_bytes(*completed_bytes, u64::from(payload.bytes))?;
    TileReceipt::validate_png_bytes(key, png)?;
    if completed_keys.contains(&key) {
        return Err(MapError::Duplicate("completed tile"));
    }
    completed.push(CompletedUnit {
        key: UnitKey::Terrain { tile: key },
        payload,
    });
    completed.sort_unstable_by_key(|unit| unit.key);
    completed_keys.insert(key);
    *completed_bytes = projected_bytes;
    Ok(())
}

pub(super) fn write_checkpoint_if_batch(
    directory: &Path,
    identity: ImageIdentity,
    stage: BakeStage,
    planned_units: u32,
    completed: &[CompletedUnit],
) -> Result<(), MapError> {
    if completed.len().is_multiple_of(CHECKPOINT_BATCH_TILES) {
        write_checkpoint(directory, identity, stage, planned_units, completed)?;
    }
    Ok(())
}

pub(super) fn write_checkpoint(
    directory: &Path,
    identity: ImageIdentity,
    stage: BakeStage,
    planned_units: u32,
    completed: &[CompletedUnit],
) -> Result<(), MapError> {
    let checkpoint = Checkpoint {
        schema: CHECKPOINT_SCHEMA,
        identity: ArtifactIdentity::Image(identity),
        stage,
        planned_units,
        completed: Rows::new(completed.to_vec())?,
    };
    atomic_write(&directory.join("checkpoint.json"), &checkpoint.encode()?)
}

pub(super) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), MapError> {
    let parent = path.parent().ok_or(MapError::Path)?;
    fs::create_dir_all(parent)?;
    let file_name = path.file_name().ok_or(MapError::Path)?.to_string_lossy();
    let temporary = parent.join(format!(".{file_name}.tmp"));
    let mut file = File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)?;
    Ok(())
}

pub(super) fn read_bounded(
    path: &Path,
    limit: usize,
    buffer: &mut Vec<u8>,
) -> Result<(), MapError> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if length == 0 || length > limit as u64 {
        return Err(MapError::Limit("generated tile bytes"));
    }
    buffer.resize(length as usize, 0);
    file.read_exact(buffer)?;
    Ok(())
}

pub(super) fn metrics_from(
    completed: &[CompletedUnit],
    plan: PlanStats,
    peak_tracked_bytes: u64,
    elapsed: Duration,
) -> RasterMetrics {
    let mut by_lod = BTreeMap::<(u8, u8), LodReceipt>::new();
    let mut total = 0u64;
    for unit in completed {
        if let UnitKey::Terrain { tile } = unit.key {
            let receipt = by_lod.entry((tile.plane, tile.lod)).or_insert(LodReceipt {
                plane: tile.plane,
                lod: tile.lod,
                ..LodReceipt::default()
            });
            receipt.tiles += 1;
            receipt.compressed_bytes += u64::from(unit.payload.bytes);
            total += u64::from(unit.payload.bytes);
        }
    }
    RasterMetrics {
        plan,
        lods: by_lod.into_values().collect(),
        total_compressed_bytes: total,
        peak_tracked_bytes,
        elapsed,
    }
}
