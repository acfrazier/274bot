//! Runtime decoders for the whole-world 274V pack and legacy 274N grid.
//! The `nav-bake` crate owns pack/grid encoding and content construction.
//!
//! Grid format (274N): magic `b"274N"`, version `u8` 1, origin
//! `(x, z, level)` i32le, width/height u32le, one walk byte per tile
//! (row-major z then x, 1 = walkable, same indexing as [`StepGrid`]),
//! door count u32le, then per door `(loc_x, loc_z, loc_level, loc_id,
//! from_x, from_z, from_level, to_x, to_z, to_level)` all i32le. Door loc
//! ids come from the Server `content/scripts/doors/configs/*.loc` blocks.
//! The parser lives in `nav-bake::pack`. Blocking loc footprints come from
//! `[loc_N]` `blockwalk` (default yes).
//!
//! Pack format (274V): a V21 header and table followed by bounded sections.
//! Transport rows refer to interned bodies and requirement sets on disk.
//! The decoded graph retains one edge per row in its original order.

use std::fmt;
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek};
use std::path::Path;

use api::query::loc_approach::LocApproach;
use api::selected::{FactKey, FactStrings};
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::grid::{DoorEdge, StepGrid};
use crate::tile::Tile;
use crate::transport::{EdgeFacts, TransportEdge, TransportGraph, TransportKind};

mod banks;
mod coord;
mod decode;
mod edge_attributes;
mod edge_rows;
mod edge_terms;
mod mapsquare;
mod multiway;
mod reach;
mod requirements;
mod sidecars;
mod state;
mod table;
mod term_kinds;
mod zones;
use banks::read_bank_stands;
pub use banks::{BankAccess, BankStand};
pub use coord::{pack_tile_key, unpack_tile_key, KEY_COORD_MAX, KEY_LEVELS};
pub use edge_attributes::{EdgeAttribute, MAX_EDGE_ATTRIBUTE_WORDS};
pub use edge_rows::validate_approach;
pub use mapsquare::walkable_dots;
pub use multiway::{
    decode_multiway_section, encode_multiway_keys, keys_from_tiles, validate_multiway_keys,
};
pub use reach::encode_atlas_sections;
pub use sidecars::{
    decode_canlight_sidecar, decode_flags_sidecar, decode_flags_sidecar_arc, decode_reach_sidecar,
    read_canlight_sidecar, read_flags_sidecar, read_reach_sidecar, read_reach_sidecar_header,
    sha256_from_hex, sha256_hex, CanlightSidecar, CanlightSidecarLoad, FlagsSidecarLoad,
    ReachSidecar, ReachSidecarHeader, ReachSidecarLoad, FLAGS_HEADER_LEN, MAGIC_CANLIGHT,
    MAGIC_FLAGS, MAGIC_REACH, VERSION_CANLIGHT, VERSION_FLAGS, VERSION_REACH,
};
pub use state::SequenceFault;
pub use table::{
    KnownSection, PackTable, SectionEntry, SectionId, TableFault, ENTRY_BYTES, HEADER_BYTES,
    KNOWN_SECTIONS, MAX_SECTIONS, OPTIONAL_SECTIONS, REQUIRED, REQUIRED_SECTIONS,
};
pub use term_kinds::TermKind;
pub use zones::MAX_PACKED_INDEX;

/// Grid (274N) format version: boolean walk bytes + doors.
pub const VERSION_GRID: u8 = 1;

/// Grid (274N) file magic.
pub const MAGIC_GRID: &[u8; 4] = b"274N";

/// Whole-file container version. Individual sections version independently.
pub const VERSION: u8 = 21;

/// Current pack file magic.
pub const MAGIC: &[u8; 4] = b"274V";

/// Pack format identity as it appears in bundled navigation identities.
pub const FORMAT_ID: &str = "274V21";

/// Bytes per door entry.
pub const DOOR_BYTES: usize = 40;

/// Largest grid side a pack may decode (16384×16384 tiles ≈ 256 MB of walk
/// bytes; the whole-world bbox is 1792×9088, comfortably under).
pub const MAX_GRID: usize = 16384;

/// Errors loading, writing, or baking a nav pack.
#[derive(Debug)]
pub enum PackError {
    /// Filesystem read/write failure.
    Io(io::Error),
    /// File does not start with the `b"274N"` or `b"274V"` magic.
    BadMagic,
    /// Pack version is not the expected one for its magic.
    BadVersion(u8),
    /// File ended before the declared contents.
    Truncated,
    /// Declared grid or door count is inconsistent.
    BadLength(String),
    TableInvalid {
        reason: TableFault,
    },
    MissingSection {
        id: SectionId,
    },
    SectionVersion {
        id: SectionId,
        found: u16,
        expected: u16,
    },
    UnknownRequiredSection {
        id: SectionId,
    },
    SectionLength {
        id: SectionId,
    },
    UnknownTermKind {
        name: Box<str>,
    },
    StringIndex {
        kind: Box<str>,
        index: u32,
    },
    UnknownEdgeAttribute {
        name: Box<str>,
    },
    UnknownStateKind {
        name: Box<str>,
    },
    SequenceInvalid {
        fault: SequenceFault,
    },
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackError::Io(e) => write!(f, "io error: {e}"),
            PackError::BadMagic => f.write_str("bad pack magic (expected b\"274N\" or b\"274V\")"),
            PackError::BadVersion(v) => {
                write!(f, "unsupported pack version {v}; rebake it with nav-pack")
            }
            PackError::Truncated => f.write_str("pack file truncated"),
            PackError::BadLength(m) => write!(f, "inconsistent pack: {m}"),
            PackError::TableInvalid { reason } => {
                write!(f, "invalid pack table ({reason:?}); rebake it with nav-pack")
            }
            PackError::MissingSection { id } => {
                write!(f, "missing pack section {id}; rebake it with nav-pack")
            }
            PackError::SectionVersion { id, found, expected } => write!(
                f,
                "unsupported {id} section version {found} (expected {expected}); rebake it with nav-pack"
            ),
            PackError::SectionLength { id } => {
                write!(f, "incorrect {id} section length; rebake it with nav-pack")
            }
            error => write_rebake_fault(error, f),
        }
    }
}

fn write_rebake_fault(error: &PackError, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match error {
        PackError::Io(_)
        | PackError::BadMagic
        | PackError::BadVersion(_)
        | PackError::Truncated
        | PackError::BadLength(_)
        | PackError::TableInvalid { .. }
        | PackError::MissingSection { .. }
        | PackError::SectionVersion { .. }
        | PackError::SectionLength { .. } => {
            unreachable!("Display::fmt handles every container variant")
        }
        PackError::UnknownRequiredSection { id } => {
            write!(f, "unknown required section {id}; rebake it with nav-pack")
        }
        PackError::UnknownTermKind { name } => {
            write!(
                f,
                "unknown term kind or shape {name:?}; rebake it with nav-pack"
            )
        }
        PackError::StringIndex { kind, index } => write!(
            f,
            "string index {index} for term {kind:?} is out of range; rebake it with nav-pack"
        ),
        PackError::UnknownEdgeAttribute { name } => {
            write!(
                f,
                "unknown edge attribute or shape {name:?}; rebake it with nav-pack"
            )
        }
        PackError::UnknownStateKind { name } => {
            write!(f, "unknown state kind {name:?}; rebake it with nav-pack")
        }
        PackError::SequenceInvalid { fault } => {
            write!(
                f,
                "invalid state sequence ({fault}); rebake it with nav-pack"
            )
        }
    }
}

impl std::error::Error for PackError {}

/// Bounded input shared by the byte-slice and streaming decoders.
pub(crate) trait PackRead {
    fn remaining(&self) -> usize;
    fn read_bytes_exact(&mut self, buf: &mut [u8]) -> Result<(), PackError>;

    /// Stream keys are borrowed while contiguous in the buffer; a crossing
    /// key needs one temporary allocation. Cursor keys keep their borrowed
    /// interning fast path.
    fn read_fact_key(&mut self, keys: &mut FactStrings) -> Result<FactKey, PackError>
    where
        Self: Sized,
    {
        let len = read_u32(self)? as usize;
        if len > self.remaining() {
            return Err(PackError::Truncated);
        }
        let mut bytes = vec![0; len];
        self.read_bytes_exact(&mut bytes)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| PackError::BadLength("quest gate key is not UTF-8".into()))?;
        Ok(FactKey(keys.intern(text)))
    }
}

fn map_stream_error(error: io::Error) -> PackError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        PackError::Truncated
    } else {
        PackError::Io(error)
    }
}

impl PackRead for Cursor<&[u8]> {
    fn remaining(&self) -> usize {
        self.get_ref()
            .len()
            .saturating_sub(self.position() as usize)
    }

    fn read_bytes_exact(&mut self, buf: &mut [u8]) -> Result<(), PackError> {
        Read::read_exact(self, buf).map_err(|_| PackError::Truncated)
    }

    fn read_fact_key(&mut self, keys: &mut FactStrings) -> Result<FactKey, PackError> {
        let len = read_u32(self)? as usize;
        let start = self.position() as usize;
        let end = start.checked_add(len).ok_or(PackError::Truncated)?;
        let text = self.get_ref().get(start..end).ok_or(PackError::Truncated)?;
        let text = std::str::from_utf8(text)
            .map_err(|_| PackError::BadLength("quest gate key is not UTF-8".into()))?;
        self.set_position(end as u64);
        Ok(FactKey(keys.intern(text)))
    }
}

impl<T: PackRead> PackRead for &mut T {
    fn remaining(&self) -> usize {
        (**self).remaining()
    }

    fn read_bytes_exact(&mut self, buf: &mut [u8]) -> Result<(), PackError> {
        (**self).read_bytes_exact(buf)
    }

    fn read_fact_key(&mut self, keys: &mut FactStrings) -> Result<FactKey, PackError> {
        (**self).read_fact_key(keys)
    }
}

/// A reader whose reads and preallocation bounds cannot pass `length`.
pub(super) struct BoundedReader<'a, R> {
    reader: &'a mut R,
    remaining: usize,
}

impl<'a, R: BufRead> BoundedReader<'a, R> {
    pub(super) fn new(reader: &'a mut R, length: usize) -> Self {
        Self {
            reader,
            remaining: length,
        }
    }

    pub(super) fn drain_remaining(&mut self) -> Result<(), PackError> {
        let mut chunk = [0u8; 4096];
        while self.remaining > 0 {
            let n = self.remaining.min(chunk.len());
            self.read_bytes_exact(&mut chunk[..n])?;
        }
        Ok(())
    }
}

impl<R: BufRead> PackRead for BoundedReader<'_, R> {
    fn remaining(&self) -> usize {
        self.remaining
    }

    fn read_bytes_exact(&mut self, buf: &mut [u8]) -> Result<(), PackError> {
        if buf.len() > self.remaining {
            return Err(PackError::Truncated);
        }
        self.reader.read_exact(buf).map_err(map_stream_error)?;
        self.remaining -= buf.len();
        Ok(())
    }

    fn read_fact_key(&mut self, keys: &mut FactStrings) -> Result<FactKey, PackError> {
        let len = read_u32(self)? as usize;
        if len > self.remaining {
            return Err(PackError::Truncated);
        }
        let buffered_key = {
            let buffered = self.reader.fill_buf().map_err(map_stream_error)?;
            if buffered.len() >= len {
                let text = std::str::from_utf8(&buffered[..len])
                    .map_err(|_| PackError::BadLength("quest gate key is not UTF-8".into()))?;
                Some(FactKey(keys.intern(text)))
            } else {
                None
            }
        };
        if let Some(key) = buffered_key {
            self.reader.consume(len);
            self.remaining -= len;
            return Ok(key);
        }

        let mut bytes = vec![0; len];
        self.read_bytes_exact(&mut bytes)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| PackError::BadLength("quest gate key is not UTF-8".into()))?;
        Ok(FactKey(keys.intern(text)))
    }
}

/// Deserialize a 274N grid, validating magic, version, and lengths.
pub fn decode_grid(bytes: &[u8]) -> Result<StepGrid, PackError> {
    let mut r = Cursor::new(bytes);
    read_magic(&mut r, MAGIC_GRID)?;
    decode_grid_body(r)
}

fn decode_grid_body<R: PackRead>(mut r: R) -> Result<StepGrid, PackError> {
    let version = read_u8(&mut r)?;
    if version != VERSION_GRID {
        return Err(PackError::BadVersion(version));
    }
    let origin = Tile {
        x: read_i32(&mut r)?,
        z: read_i32(&mut r)?,
        level: read_i32(&mut r)?,
    };
    let width = read_u32(&mut r)? as usize;
    let height = read_u32(&mut r)? as usize;
    let cells = checked_grid_cells(width, height)?;
    if cells > r.remaining() {
        return Err(PackError::Truncated);
    }
    let mut walk = vec![0u8; cells];
    r.read_bytes_exact(&mut walk)?;
    let doors = read_grid_doors(&mut r)?;
    Ok(StepGrid::from_parts(origin, width, height, walk, doors))
}

/// Grid dimensions must be nonzero, within [`MAX_GRID`], and their product
/// must not overflow.
fn checked_grid_cells(width: usize, height: usize) -> Result<usize, PackError> {
    if width == 0 || height == 0 || width > MAX_GRID || height > MAX_GRID {
        return Err(PackError::BadLength(format!(
            "grid {width}x{height} exceeds the {MAX_GRID} tile cap"
        )));
    }
    width
        .checked_mul(height)
        .ok_or_else(|| PackError::BadLength("grid size overflows".into()))
}

fn read_grid_doors<R: PackRead>(r: &mut R) -> Result<Vec<DoorEdge>, PackError> {
    let n_doors = read_u32(r)? as usize;
    // Cap the preallocation at what the remaining bytes can hold; the reads
    // themselves still fail with Truncated past the real end.
    let remaining = r.remaining();
    let mut doors = Vec::with_capacity(n_doors.min(remaining / DOOR_BYTES));
    for _ in 0..n_doors {
        doors.push(DoorEdge {
            loc: read_grid_tile(r)?,
            loc_id: read_i32(r)?,
            from: read_grid_tile(r)?,
            to: read_grid_tile(r)?,
        });
    }
    Ok(doors)
}

fn read_grid_tile<R: PackRead>(r: &mut R) -> Result<Tile, PackError> {
    Ok(Tile {
        x: read_i32(r)?,
        z: read_i32(r)?,
        level: read_i32(r)?,
    })
}

/// Dispatch by magic. Only the legacy grid accepts trailing bytes.
pub(super) fn decode_any_reader<R: Read + Seek, T>(
    reader: &mut R,
    length: usize,
    from_pack: impl FnOnce(
        WorldCollision,
        TransportGraph,
        Vec<BankStand>,
        crate::reachability::ReachabilityAtlas,
    ) -> T,
    from_grid: impl FnOnce(StepGrid) -> T,
) -> Result<(T, Option<PackTable>), PackError> {
    if length < MAGIC.len() {
        return Err(PackError::Truncated);
    }
    reader.rewind().map_err(PackError::Io)?;
    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic).map_err(map_stream_error)?;
    if &magic == MAGIC {
        let table = PackTable::read_after_magic(reader, length as u64)?;
        let (collision, graph, banks, atlas) = decode::read_world(reader, &table)?;
        Ok((from_pack(collision, graph, banks, atlas), Some(table)))
    } else if &magic == MAGIC_GRID {
        let remaining = length - MAGIC_GRID.len();
        let mut reader = BufReader::new(reader.take(remaining as u64));
        let mut r = BoundedReader::new(&mut reader, remaining);
        let grid = decode_grid_body(&mut r)?;
        r.drain_remaining()?;
        Ok((from_grid(grid), None))
    } else {
        Err(PackError::BadMagic)
    }
}

fn read_magic<R: PackRead>(r: &mut R, expected: &[u8; 4]) -> Result<(), PackError> {
    let mut magic = [0u8; 4];
    r.read_bytes_exact(&mut magic)?;
    if &magic == expected {
        Ok(())
    } else {
        Err(PackError::BadMagic)
    }
}

/// Read and decode the 274N grid at `path`.
pub fn load_grid(path: &Path) -> Result<StepGrid, PackError> {
    let bytes = std::fs::read(path).map_err(PackError::Io)?;
    decode_grid(&bytes)
}

/// Deserialize the whole-world pack, validating magic, version, and lengths.
/// The `at` and zone bucket indices are rebuilt from their packed tables.
/// Older whole-world streams return [`PackError::BadVersion`].
pub fn decode(bytes: &[u8]) -> Result<(WorldCollision, TransportGraph, Vec<BankStand>), PackError> {
    let (collision, graph, banks, _) = decode_full(bytes)?;
    Ok((collision, graph, banks))
}

/// Decode a V21 pack including its reachability atlas.
pub fn decode_full(bytes: &[u8]) -> Result<decode::DecodedPack, PackError> {
    let mut reader = Cursor::new(bytes);
    let table = PackTable::read(&mut reader, bytes.len() as u64)?;
    decode::read_world(&mut reader, &table)
}

/// Wire byte → [`TransportKind`], rejecting unknown values.
fn kind_from_u8(b: u8) -> Result<TransportKind, PackError> {
    match b {
        0 => Ok(TransportKind::Door),
        1 => Ok(TransportKind::Ladder),
        2 => Ok(TransportKind::Stairs),
        3 => Ok(TransportKind::Boat),
        4 => Ok(TransportKind::Teleport),
        5 => Ok(TransportKind::AgilityShortcut),
        6 => Ok(TransportKind::Glider),
        7 => Ok(TransportKind::SpiritTree),
        8 => Ok(TransportKind::Npc),
        _ => Err(PackError::BadLength(format!("unknown transport kind {b}"))),
    }
}

/// Validate item requirement counts and the replacement-after-consumption invariant.
pub fn validate_resource_requirements(edge: &TransportEdge) -> Result<(), PackError> {
    for (field, requirements) in [
        ("item_req", &edge.item_req),
        ("consumed_req", &edge.consumed_req),
        ("item_returns", &edge.item_returns),
    ] {
        if requirements.iter().any(|(_, count)| *count <= 0) {
            return Err(PackError::BadLength(format!(
                "{field} counts must be positive"
            )));
        }
    }
    if !edge.item_returns.is_empty() && edge.consumed_req.is_empty() {
        return Err(PackError::BadLength(
            "item_returns require a consumed_req".into(),
        ));
    }
    Ok(())
}

fn validate_takeoff(at: WorldTile, takeoff: WorldTile) -> Result<(), PackError> {
    if !(0..4).contains(&takeoff.level) || takeoff.level != at.level {
        return Err(PackError::BadLength(format!(
            "transport takeoff plane {} does not match valid anchor plane {}",
            takeoff.level, at.level
        )));
    }
    Ok(())
}
/// Validate the exact takeoff against pack collision and edge geometry.
pub fn validate_takeoff_admission<'a>(
    collision: &WorldCollision,
    edge: impl EdgeFacts<'a>,
    takeoff: WorldTile,
    approach: Option<LocApproach>,
) -> Result<(), PackError> {
    validate_takeoff(edge.at(), takeoff)?;
    if !collision.standable(takeoff) {
        return Err(PackError::BadLength(format!(
            "transport takeoff {takeoff:?} is not standable"
        )));
    }
    if edge.kind() == TransportKind::Teleport {
        return Ok(());
    }
    let at = edge.at();
    let admissible = approach.map_or_else(
        || takeoff.x.abs_diff(at.x).max(takeoff.z.abs_diff(at.z)) <= 1,
        |shape| {
            shape.can_operate(
                at,
                takeoff,
                collision.walkable_word(takeoff.x, takeoff.z, takeoff.level) as i32,
            )
        },
    );
    if !admissible {
        return Err(PackError::BadLength(format!(
            "transport takeoff {takeoff:?} is not an admissible stand for {:?} at {:?}",
            edge.kind(),
            at
        )));
    }
    Ok(())
}

/// Read a length-prefixed UTF-8 fact key through the decode's interner.
fn read_key<R: PackRead>(r: &mut R, keys: &mut FactStrings) -> Result<FactKey, PackError> {
    r.read_fact_key(keys)
}

fn read_wilderness_rules<R: PackRead>(
    r: &mut R,
) -> Result<crate::transport::WildernessRules, PackError> {
    let n = read_u32(r)? as usize;
    if n > r.remaining().saturating_sub(8) / 28 {
        return Err(PackError::Truncated);
    }
    let mut zones = Vec::with_capacity(n);
    for _ in 0..n {
        zones.push(crate::transport::WildernessZone {
            x1: read_i32(r)?,
            z1: read_i32(r)?,
            x2: read_i32(r)?,
            z2: read_i32(r)?,
            level1: read_i32(r)?,
            level2: read_i32(r)?,
            origin_z: read_i32(r)?,
        });
    }
    Ok(crate::transport::WildernessRules {
        zones,
        divisor: read_i32(r)?,
        offset: read_i32(r)?,
    })
}

fn read_i32<R: PackRead>(r: &mut R) -> Result<i32, PackError> {
    let mut b = [0u8; 4];
    r.read_bytes_exact(&mut b)?;
    Ok(i32::from_le_bytes(b))
}

fn read_u8<R: PackRead>(r: &mut R) -> Result<u8, PackError> {
    let mut b = [0u8; 1];
    r.read_bytes_exact(&mut b)?;
    Ok(b[0])
}

fn read_u16<R: PackRead>(r: &mut R) -> Result<u16, PackError> {
    let mut b = [0u8; 2];
    r.read_bytes_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}

fn read_u32<R: PackRead>(r: &mut R) -> Result<u32, PackError> {
    let mut b = [0u8; 4];
    r.read_bytes_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64<R: PackRead>(r: &mut R) -> Result<u64, PackError> {
    let mut b = [0u8; 8];
    r.read_bytes_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}
