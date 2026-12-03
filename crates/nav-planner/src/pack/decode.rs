use std::io::{BufReader, Read, Seek, SeekFrom, Take};

use api::selected::FactStrings;
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::reachability::ReachabilityAtlas;
use crate::transport::{EdgeFacts, TransportGraph};

use super::edges::{read_edges, read_requirements, validate_sequences};
use super::state;
use super::{
    multiway, reach, read_bank_stands, read_i32, read_u32, read_wilderness_rules,
    validate_takeoff_admission, zones, BankStand, BoundedReader, PackError, PackRead, PackTable,
    SectionEntry, SectionId as Id, KNOWN_SECTIONS, MAX_GRID,
};

pub(super) type DecodedPack = (
    WorldCollision,
    TransportGraph,
    Vec<BankStand>,
    ReachabilityAtlas,
);

type SectionBody<'a, 'r, R> = BoundedReader<'a, BufReader<Take<&'r mut R>>>;

/// Reuse one read buffer, but cap read-ahead at the end of each section.
struct SectionReader<'a, R> {
    reader: BufReader<Take<&'a mut R>>,
    position: Option<u64>,
}

impl<'a, R: Read + Seek> SectionReader<'a, R> {
    fn new(reader: &'a mut R) -> Self {
        Self {
            reader: BufReader::new(reader.take(0)),
            position: None,
        }
    }

    fn read<T>(
        &mut self,
        entry: &SectionEntry,
        decode: impl FnOnce(&mut SectionBody<'_, 'a, R>) -> Result<T, PackError>,
    ) -> Result<T, PackError> {
        let length_error = || PackError::SectionLength { id: entry.id };
        let len = usize::try_from(entry.length).map_err(|_| length_error())?;
        let input = self.reader.get_mut();
        if self.position != Some(entry.offset) {
            input
                .get_mut()
                .seek(SeekFrom::Start(entry.offset))
                .map_err(PackError::Io)?;
        }
        input.set_limit(entry.length);
        let mut body = BoundedReader::new(&mut self.reader, len);
        let value = decode(&mut body).map_err(|error| match error {
            PackError::Truncated => length_error(),
            other => other,
        })?;
        if body.remaining() != 0 {
            return Err(length_error());
        }
        self.position = Some(entry.offset + entry.length);
        Ok(value)
    }
}

#[derive(Clone, Copy)]
struct Geometry {
    origin: WorldTile,
    width: usize,
    height: usize,
}

impl Geometry {
    fn cells(self) -> usize {
        // read_geometry checks both dimensions against MAX_GRID.
        self.width * self.height * 4
    }
}

fn read_geometry<R: PackRead>(r: &mut R) -> Result<Geometry, PackError> {
    let origin = WorldTile {
        x: read_i32(r)?,
        z: read_i32(r)?,
        level: read_i32(r)?,
    };
    let width = read_u32(r)? as usize;
    let height = read_u32(r)? as usize;
    if !(1..=MAX_GRID).contains(&width) || !(1..=MAX_GRID).contains(&height) {
        return Err(PackError::BadLength(format!(
            "grid {width}x{height} exceeds the {MAX_GRID} tile cap"
        )));
    }
    Ok(Geometry {
        origin,
        width,
        height,
    })
}

const MAX_CELLS: usize = MAX_GRID * MAX_GRID * 4;

fn read_walk<R: PackRead>(r: &mut R, geometry: Option<Geometry>) -> Result<Vec<u8>, PackError> {
    let len = r.remaining();
    if len > MAX_CELLS || geometry.is_some_and(|geom| len != geom.cells()) {
        return Err(PackError::SectionLength { id: Id::WALK });
    }
    let mut walk = vec![0; len];
    r.read_bytes_exact(&mut walk)?;
    Ok(walk)
}

fn read_blocked<R: PackRead>(r: &mut R, geometry: Option<Geometry>) -> Result<Vec<u64>, PackError> {
    let len = r.remaining();
    let word_count = len / 8;
    if !len.is_multiple_of(8)
        || word_count > MAX_CELLS.div_ceil(64)
        || geometry.is_some_and(|geom| word_count != geom.cells().div_ceil(64))
    {
        return Err(PackError::SectionLength { id: Id::BLKD });
    }
    let mut blocked = Vec::with_capacity(word_count);
    let mut chunk = [0; 8192];
    while r.remaining() != 0 {
        let count = chunk.len().min(r.remaining());
        r.read_bytes_exact(&mut chunk[..count])?;
        blocked.extend(
            chunk[..count]
                .as_chunks::<8>()
                .0
                .iter()
                .copied()
                .map(u64::from_le_bytes),
        );
    }
    Ok(blocked)
}

fn validate_and_index(
    collision: &WorldCollision,
    graph: &mut TransportGraph,
) -> Result<(), PackError> {
    for index in 0..graph.edge_count() {
        let edge = graph.edge(index).expect("edge index in range");
        if let Some(takeoff) = edge.takeoff() {
            if edge.sequence().is_some() {
                if !collision.standable(takeoff) || takeoff.level != edge.at().level {
                    return Err(PackError::SequenceInvalid {
                        fault: super::SequenceFault::PathStand,
                    });
                }
            } else {
                validate_takeoff_admission(collision, edge, takeoff, graph.approach(index))?;
            }
        }
    }
    for edge in graph.teleports() {
        if let Some(takeoff) = edge.takeoff() {
            validate_takeoff_admission(collision, edge, takeoff, None)?;
        }
    }
    graph.rebuild_index(collision);
    Ok(())
}

pub(super) fn read_world<R: Read + Seek>(
    reader: &mut R,
    table: &PackTable,
) -> Result<DecodedPack, PackError> {
    table.check(&KNOWN_SECTIONS)?;
    let mut sections = SectionReader::new(reader);
    let mut keys = FactStrings::default();
    let (mut geometry, mut walk, mut blocked) = (None, None, None);
    let (mut requirements, mut edges) = (None, None);
    let (mut stat, mut acts) = (None, None);
    let (mut banks, mut wilderness, mut zone_rows, mut threats, mut multiway) =
        (None, None, None, None, None);
    let mut atlas = reach::empty_atlas();
    for entry in table.entries() {
        match entry.id {
            Id::GEOM => geometry = Some(sections.read(entry, |body| read_geometry(body))?),
            Id::WALK => walk = Some(sections.read(entry, |body| read_walk(body, geometry))?),
            Id::BLKD => blocked = Some(sections.read(entry, |body| read_blocked(body, geometry))?),
            Id::REQS => {
                requirements =
                    Some(sections.read(entry, |body| read_requirements(body, &mut keys))?)
            }
            Id::EDGE => edges = Some(sections.read(entry, |body| read_edges(body))?),
            Id::BANK => banks = Some(sections.read(entry, |body| read_bank_stands(body))?),
            Id::WILD => {
                wilderness = Some(sections.read(entry, |body| read_wilderness_rules(body))?)
            }
            Id::ZONE => {
                zone_rows = Some(sections.read(entry, |body| zones::read_table(body, &mut keys))?)
            }
            Id::THRT => threats = Some(sections.read(entry, |body| zones::read_threats(body))?),
            Id::MWAY => {
                multiway = Some(sections.read(entry, |body| multiway::decode_multiway_keys(body))?)
            }
            Id::STAT => stat = Some(sections.read(entry, |body| state::read_stat(body))?),
            Id::ACTS => acts = Some(sections.read(entry, |body| state::read_acts(body))?),
            Id::RLAB | Id::RGRA | Id::RPLC | Id::RSTD => {
                sections.read(entry, |body| {
                    reach::read_section(body, entry.id, &mut atlas)
                })?;
            }
            _ => {} // Unknown optional sections are intentionally unread.
        }
    }
    let geometry = required(geometry, Id::GEOM)?;
    let walk = required(walk, Id::WALK)?;
    let blocked = required(blocked, Id::BLKD)?;
    if walk.len() != geometry.cells() {
        return Err(PackError::SectionLength { id: Id::WALK });
    }
    if blocked.len() != geometry.cells().div_ceil(64) {
        return Err(PackError::SectionLength { id: Id::BLKD });
    }
    let collision = WorldCollision {
        origin: geometry.origin,
        width: geometry.width,
        height: geometry.height,
        walk,
        blocked,
        flags: None, // Raw flags remain in the separate debug-paint sidecar.
    };
    let state_tables = state::finish_state(stat, acts)?;
    let mut graph =
        required(edges, Id::EDGE)?.expand(required(requirements, Id::REQS)?, state_tables)?;
    graph.wilderness = required(wilderness, Id::WILD)?;
    graph.zones = Some(required(zone_rows, Id::ZONE)?.finish(
        geometry.origin,
        geometry.width as u32,
        geometry.height as u32,
        &graph.wilderness,
        required(threats, Id::THRT)?,
    )?);
    graph.multiway = required(multiway, Id::MWAY)?;
    validate_sequences(&collision, &graph)?;
    validate_and_index(&collision, &mut graph)?;
    atlas.validate(&collision, &graph)?;
    Ok((collision, graph, required(banks, Id::BANK)?, atlas))
}

fn required<T>(value: Option<T>, id: Id) -> Result<T, PackError> {
    value.ok_or(PackError::MissingSection { id })
}

/// Decode only graph owners for the allocation tripwire. Collision and all
/// other world data stay outside the measurement.
#[cfg(test)]
pub(crate) fn decode_transport<R: Read + Seek>(
    reader: &mut R,
    file_len: u64,
    collision: &WorldCollision,
) -> Result<TransportGraph, PackError> {
    let table = PackTable::read(reader, file_len)?;
    table.check(&KNOWN_SECTIONS)?;
    let mut sections = SectionReader::new(reader);
    let mut keys = FactStrings::default();
    let (mut requirements, mut edges) = (None, None);
    let (mut stat, mut acts) = (None, None);
    for entry in table.entries() {
        match entry.id {
            Id::REQS => {
                requirements =
                    Some(sections.read(entry, |body| read_requirements(body, &mut keys))?)
            }
            Id::EDGE => edges = Some(sections.read(entry, |body| read_edges(body))?),
            Id::STAT => stat = Some(sections.read(entry, |body| state::read_stat(body))?),
            Id::ACTS => acts = Some(sections.read(entry, |body| state::read_acts(body))?),
            _ => {}
        }
    }
    let state_tables = state::finish_state(stat, acts)?;
    let mut graph =
        required(edges, Id::EDGE)?.expand(required(requirements, Id::REQS)?, state_tables)?;
    validate_sequences(collision, &graph)?;
    validate_and_index(collision, &mut graph)?;
    Ok(graph)
}
