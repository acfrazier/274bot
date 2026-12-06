use std::io::{BufReader, Read, Seek, SeekFrom, Take};

use api::selected::FactStrings;
use api::snapshot::WorldTile;

use crate::collision::WorldCollision;
use crate::reachability::ReachabilityAtlas;
use crate::transport::{EdgeFacts, TransportGraph};

use super::edge_rows::{read_edges, validate_sequences};
use super::edge_terms::read_requirements;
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

/// One decoded section slot, filled when the table presents the section.
struct Slot<T> {
    value: Option<T>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self { value: None }
    }
}

impl<T> Slot<T> {
    fn take(&mut self) -> Option<T> {
        self.value.take()
    }
}

/// Every section body `read_world` collects, one slot per known section.
#[derive(Default)]
struct WorldSlots {
    geometry: Slot<Geometry>,
    walk: Slot<Vec<u8>>,
    blocked: Slot<Vec<u64>>,
    requirements: Slot<super::requirements::Requirements>,
    edges: Slot<super::edge_rows::Edges>,
    bank: Slot<Vec<BankStand>>,
    wilderness: Slot<crate::transport::WildernessRules>,
    zone_rows: Slot<zones::ZoneRows>,
    threats: Slot<Vec<crate::zones::ThreatEnvelope>>,
    multiway: Slot<Box<[u32]>>,
    stat: Slot<Vec<std::sync::Arc<crate::transport::StateVar>>>,
    acts: Slot<state::RawActs>,
}

pub(super) fn read_world<R: Read + Seek>(
    reader: &mut R,
    table: &PackTable,
) -> Result<DecodedPack, PackError> {
    table.check(&KNOWN_SECTIONS)?;
    let mut sections = SectionReader::new(reader);
    let mut slots = WorldSlots::default();
    let mut keys = FactStrings::default();
    let mut atlas = reach::empty_atlas();
    for entry in table.entries() {
        read_world_entry(&mut sections, entry, &mut keys, &mut slots, &mut atlas)?;
    }
    let collision = finish_collision(&mut slots)?;
    let state_tables = state::finish_state(slots.stat.take(), slots.acts.take())?;
    let mut graph = assemble_graph(&mut slots, state_tables)?;
    validate_sequences(&collision, &graph)?;
    validate_and_index(&collision, &mut graph)?;
    atlas.validate(&collision, &graph)?;
    Ok((
        collision,
        graph,
        required(slots.bank.take(), Id::BANK)?,
        atlas,
    ))
}

fn read_world_entry<R: Read + Seek>(
    sections: &mut SectionReader<'_, R>,
    entry: &SectionEntry,
    keys: &mut FactStrings,
    slots: &mut WorldSlots,
    atlas: &mut ReachabilityAtlas,
) -> Result<(), PackError> {
    match entry.id {
        Id::GEOM => slots.geometry.value = Some(sections.read(entry, |body| read_geometry(body))?),
        Id::WALK => {
            let geometry = slots.geometry.value;
            slots.walk.value = Some(sections.read(entry, |body| read_walk(body, geometry))?)
        }
        Id::BLKD => {
            let geometry = slots.geometry.value;
            slots.blocked.value = Some(sections.read(entry, |body| read_blocked(body, geometry))?)
        }
        Id::REQS => {
            slots.requirements.value =
                Some(sections.read(entry, |body| read_requirements(body, keys))?)
        }
        Id::EDGE => slots.edges.value = Some(sections.read(entry, |body| read_edges(body))?),
        Id::BANK => slots.bank.value = Some(sections.read(entry, |body| read_bank_stands(body))?),
        Id::WILD => {
            slots.wilderness.value = Some(sections.read(entry, |body| read_wilderness_rules(body))?)
        }
        id => read_optional_entry(sections, entry, id, keys, slots, atlas)?,
    }
    Ok(())
}

fn read_optional_entry<R: Read + Seek>(
    sections: &mut SectionReader<'_, R>,
    entry: &SectionEntry,
    id: Id,
    keys: &mut FactStrings,
    slots: &mut WorldSlots,
    atlas: &mut ReachabilityAtlas,
) -> Result<(), PackError> {
    match id {
        Id::ZONE => {
            slots.zone_rows.value =
                Some(sections.read(entry, |body| zones::read_table(body, keys))?)
        }
        Id::THRT => {
            slots.threats.value = Some(sections.read(entry, |body| zones::read_threats(body))?)
        }
        Id::MWAY => {
            slots.multiway.value =
                Some(sections.read(entry, |body| multiway::decode_multiway_keys(body))?)
        }
        Id::STAT => slots.stat.value = Some(sections.read(entry, |body| state::read_stat(body))?),
        Id::ACTS => slots.acts.value = Some(sections.read(entry, |body| state::read_acts(body))?),
        Id::RLAB | Id::RGRA | Id::RPLC | Id::RSTD => {
            sections.read(entry, |body| reach::read_section(body, entry.id, atlas))?;
        }
        _ => {} // Unknown optional sections are intentionally unread.
    }
    Ok(())
}

fn finish_collision(slots: &mut WorldSlots) -> Result<WorldCollision, PackError> {
    let geometry = required(slots.geometry.take(), Id::GEOM)?;
    let walk = required(slots.walk.take(), Id::WALK)?;
    let blocked = required(slots.blocked.take(), Id::BLKD)?;
    if walk.len() != geometry.cells() {
        return Err(PackError::SectionLength { id: Id::WALK });
    }
    if blocked.len() != geometry.cells().div_ceil(64) {
        return Err(PackError::SectionLength { id: Id::BLKD });
    }
    Ok(WorldCollision {
        origin: geometry.origin,
        width: geometry.width,
        height: geometry.height,
        walk,
        blocked,
        flags: None, // Raw flags remain in the separate debug-paint sidecar.
    })
}

fn assemble_graph(
    slots: &mut WorldSlots,
    state_tables: Option<crate::transport::StateTables>,
) -> Result<TransportGraph, PackError> {
    let geometry = slots.geometry.value.expect("finish_collision checked GEOM");
    let mut graph = required(slots.edges.take(), Id::EDGE)?
        .expand(required(slots.requirements.take(), Id::REQS)?, state_tables)?;
    graph.wilderness = required(slots.wilderness.take(), Id::WILD)?;
    let zone_rows = required(slots.zone_rows.take(), Id::ZONE)?;
    let threats = required(slots.threats.take(), Id::THRT)?;
    graph.zones = Some(zone_rows.finish(
        geometry.origin,
        geometry.width as u32,
        geometry.height as u32,
        &graph.wilderness,
        threats,
    )?);
    graph.multiway = required(slots.multiway.take(), Id::MWAY)?;
    Ok(graph)
}

fn required<T>(value: Option<T>, id: Id) -> Result<T, PackError> {
    value.ok_or(PackError::MissingSection { id })
}
