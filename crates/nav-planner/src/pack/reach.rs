//! Reachability section bodies: labels, graph, placements, and stands.

use crate::reachability::{
    check_base_tables, check_cell_runs, check_chunk, check_closure_run, check_coverage_rows,
    check_csr_shape, check_geometry_constants, check_geometry_shape, check_placement_rows,
    AtlasGeometry, CellRun, Chunk, ClosureRun, ConditionalJoin, CoverageRow, ExceptionalTransition,
    PlacementRow, ReachabilityAtlas, SessionTemplate, StandRow, TeleportTemplate,
};

use super::coord::unpack_tile_key;
use super::{PackError, PackRead, SectionId};

const LABELS_KINDS: [u32; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
const GRAPH_KINDS: [u32; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
const ONE_KIND: [u32; 1] = [1];
const LABELS_STRIDES: [u32; 8] = [24, 20, 4, 1, 8, 16, 8, 8];
const GRAPH_STRIDES: [u32; 10] = [4, 4, 4, 8, 4, 8, 4, 8, 12, 28];
const PLACEMENT_STRIDE: [u32; 1] = [24];
const STAND_STRIDE: [u32; 1] = [8];

#[derive(Clone, Copy)]
struct DirEnt {
    offset: u32,
    count: u32,
    stride: u32,
}

fn u32_slice(bytes: &[u8]) -> Result<u32, PackError> {
    let slice = bytes.get(..4).ok_or(PackError::Truncated)?;
    let mut arr = [0u8; 4];
    arr.copy_from_slice(slice);
    Ok(u32::from_le_bytes(arr))
}

fn i32_slice(bytes: &[u8]) -> Result<i32, PackError> {
    let slice = bytes.get(..4).ok_or(PackError::Truncated)?;
    let mut arr = [0u8; 4];
    arr.copy_from_slice(slice);
    Ok(i32::from_le_bytes(arr))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, PackError> {
    u32_slice(bytes.get(at..).ok_or(PackError::Truncated)?)
}

fn i32_at(bytes: &[u8], at: usize) -> Result<i32, PackError> {
    i32_slice(bytes.get(at..).ok_or(PackError::Truncated)?)
}

/// Encode the reachability sections in RLAB, RGRA, RPLC, RSTD order.
pub fn encode_atlas_sections(atlas: &ReachabilityAtlas) -> Result<[Vec<u8>; 4], PackError> {
    Ok([
        encode_labels(atlas)?,
        encode_graph(atlas)?,
        encode_placements(atlas)?,
        encode_stands(atlas)?,
    ])
}

pub(super) fn empty_atlas() -> ReachabilityAtlas {
    ReachabilityAtlas {
        geometry: AtlasGeometry {
            origin_x: 0,
            origin_z: 0,
            width: 0,
            height: 0,
            planes: 0,
            chunk_side: 0,
        },
        chunks: Box::from([]),
        palette: Box::from([]),
        indexes: Box::from([]),
        coverage: Box::from([]),
        exceptional: Box::from([]),
        legacy_paint: Box::from([]),
        scatter: Box::from([]),
        base_to_condensed: Box::from([]),
        base_sizes: Box::from([]),
        movement_offsets: Box::from([]),
        movement_runs: Box::from([]),
        transport_offsets: Box::from([]),
        transport_runs: Box::from([]),
        conditional_offsets: Box::from([]),
        conditional_joins: Box::from([]),
        teleports: Box::from([]),
        sessions: Box::from([]),
        placements: Box::from([]),
        stands: Box::from([]),
    }
}

pub(super) fn read_section(
    reader: &mut impl PackRead,
    id: SectionId,
    atlas: &mut ReachabilityAtlas,
) -> Result<(), PackError> {
    let mut body = vec![0; reader.remaining()];
    reader.read_bytes_exact(&mut body)?;
    match id {
        SectionId::RLAB => decode_labels(&body, atlas),
        SectionId::RGRA => decode_graph(&body, atlas),
        SectionId::RPLC => decode_placements(&body, atlas),
        SectionId::RSTD => decode_stands(&body, atlas),
        _ => Err(PackError::BadLength(format!(
            "{id} is not a reachability section"
        ))),
    }
}

fn encode_section(kinds: &[u32], tables: &[(u32, Vec<u8>)]) -> Result<Vec<u8>, PackError> {
    if kinds.len() != tables.len() {
        return Err(PackError::BadLength(
            "reach directory kind count does not match tables".into(),
        ));
    }
    let n = u32::try_from(tables.len())
        .map_err(|_| PackError::BadLength("reach subtable count exceeds u32".into()))?;
    let dir_bytes = 4u32
        .checked_add(
            n.checked_mul(16)
                .ok_or_else(|| PackError::BadLength("reach directory size overflows".into()))?,
        )
        .ok_or_else(|| PackError::BadLength("reach directory size overflows".into()))?;
    let mut offset = dir_bytes;
    let mut directory = Vec::new();
    directory.extend_from_slice(&n.to_le_bytes());
    for (i, &(stride, ref bytes)) in tables.iter().enumerate() {
        let (entry, next) = directory_entry(kinds[i], stride, bytes, offset)?;
        directory.extend_from_slice(&entry);
        offset = next;
    }
    let mut out = directory;
    for (_, bytes) in tables {
        out.extend_from_slice(bytes);
    }
    Ok(out)
}

fn directory_entry(
    kind: u32,
    stride: u32,
    bytes: &[u8],
    offset: u32,
) -> Result<([u8; 16], u32), PackError> {
    if stride == 0 {
        return Err(PackError::BadLength("reach table stride is zero".into()));
    }
    let len = bytes.len();
    if !len.is_multiple_of(stride as usize) {
        return Err(PackError::BadLength(
            "reach table length is not a multiple of stride".into(),
        ));
    }
    let count = u32::try_from(len / stride as usize)
        .map_err(|_| PackError::BadLength("reach table count exceeds u32".into()))?;
    let next = offset
        .checked_add(
            u32::try_from(len)
                .map_err(|_| PackError::BadLength("reach table length exceeds u32".into()))?,
        )
        .ok_or_else(|| PackError::BadLength("reach table offset overflows".into()))?;
    let mut entry = [0u8; 16];
    entry[0..4].copy_from_slice(&kind.to_le_bytes());
    entry[4..8].copy_from_slice(&offset.to_le_bytes());
    entry[8..12].copy_from_slice(&count.to_le_bytes());
    entry[12..16].copy_from_slice(&stride.to_le_bytes());
    Ok((entry, next))
}

fn decode_directory(
    payload: &[u8],
    id: SectionId,
    expected: &[u32],
    expected_strides: &[u32],
) -> Result<(Vec<DirEnt>, usize), PackError> {
    if payload.len() < 4 {
        return Err(PackError::Truncated);
    }
    let n = u32_at(payload, 0)? as usize;
    if n != expected.len() {
        return Err(PackError::BadLength(format!(
            "reach directory has {n} tables, expected {}",
            expected.len()
        )));
    }
    let dir_end = 4usize
        .checked_add(
            n.checked_mul(16)
                .ok_or_else(|| PackError::BadLength("reach directory size overflows".into()))?,
        )
        .ok_or_else(|| PackError::BadLength("reach directory size overflows".into()))?;
    if payload.len() < dir_end {
        return Err(PackError::Truncated);
    }
    let ents = directory_entries(payload, expected, expected_strides)?;
    let cursor = check_table_contiguity(&ents, payload, dir_end)?;
    if cursor as usize != payload.len() {
        return Err(PackError::SectionLength { id });
    }
    Ok((ents, dir_end))
}

fn directory_entries(
    payload: &[u8],
    expected: &[u32],
    expected_strides: &[u32],
) -> Result<Vec<DirEnt>, PackError> {
    let mut ents = Vec::with_capacity(expected.len());
    let mut seen = Vec::new();
    for (i, &expected_kind) in expected.iter().enumerate() {
        let at = 4 + i * 16;
        let kind = u32_at(payload, at)?;
        let offset = u32_at(payload, at + 4)?;
        let count = u32_at(payload, at + 8)?;
        let stride = u32_at(payload, at + 12)?;
        if kind != expected_kind {
            return Err(PackError::BadLength(format!(
                "reach table {i} has kind {kind}, expected {expected_kind}"
            )));
        }
        if seen.contains(&kind) {
            return Err(PackError::BadLength(format!(
                "reach directory repeats kind {kind}"
            )));
        }
        seen.push(kind);
        if stride != expected_strides[i] {
            return Err(PackError::BadLength(format!(
                "reach table {i} has stride {stride}, expected {}",
                expected_strides[i]
            )));
        }
        ents.push(DirEnt {
            offset,
            count,
            stride,
        });
    }
    Ok(ents)
}

fn check_table_contiguity(
    ents: &[DirEnt],
    payload: &[u8],
    dir_end: usize,
) -> Result<u32, PackError> {
    let mut cursor = dir_end as u32;
    for ent in ents {
        if ent.offset != cursor {
            return Err(PackError::BadLength(
                "reach tables are not contiguous after the directory".into(),
            ));
        }
        let bytes = (ent.count as u64)
            .checked_mul(ent.stride as u64)
            .ok_or_else(|| PackError::BadLength("reach table size overflows".into()))?;
        let end = (ent.offset as u64)
            .checked_add(bytes)
            .ok_or_else(|| PackError::BadLength("reach table end overflows".into()))?;
        if end > payload.len() as u64 {
            return Err(PackError::Truncated);
        }
        cursor = u32::try_from(end)
            .map_err(|_| PackError::BadLength("reach table end exceeds u32".into()))?;
    }
    Ok(cursor)
}

fn table_bytes(payload: &[u8], ent: DirEnt) -> Result<&[u8], PackError> {
    let start = ent.offset as usize;
    let len = (ent.count as usize)
        .checked_mul(ent.stride as usize)
        .ok_or_else(|| PackError::BadLength("reach table size overflows".into()))?;
    payload.get(start..start + len).ok_or(PackError::Truncated)
}

fn encode_labels(atlas: &ReachabilityAtlas) -> Result<Vec<u8>, PackError> {
    let g = &atlas.geometry;
    check_geometry_constants(g)?;
    encode_section(
        &LABELS_KINDS,
        &[
            (24, encode_geometry(g)),
            (20, encode_chunks(&atlas.chunks)),
            (4, encode_u32_table(&atlas.palette)),
            (1, atlas.indexes.to_vec()),
            (
                8,
                encode_u32_pairs(&atlas.coverage, |r| r.tile, |r| r.reason),
            ),
            (16, encode_exceptional(&atlas.exceptional)),
            (
                8,
                encode_u32_pairs(&atlas.legacy_paint, |r| r.first, |r| r.count),
            ),
            (
                8,
                encode_u32_pairs(&atlas.scatter, |r| r.first, |r| r.count),
            ),
        ],
    )
}

fn encode_geometry(g: &AtlasGeometry) -> Vec<u8> {
    let mut out = Vec::with_capacity(24);
    out.extend_from_slice(&g.origin_x.to_le_bytes());
    out.extend_from_slice(&g.origin_z.to_le_bytes());
    out.extend_from_slice(&g.width.to_le_bytes());
    out.extend_from_slice(&g.height.to_le_bytes());
    out.extend_from_slice(&g.planes.to_le_bytes());
    out.extend_from_slice(&g.chunk_side.to_le_bytes());
    out
}

fn encode_chunks(chunks: &[Chunk]) -> Vec<u8> {
    let mut out = Vec::new();
    for chunk in chunks {
        out.extend_from_slice(&chunk.palette_start.to_le_bytes());
        out.extend_from_slice(&chunk.palette_count.to_le_bytes());
        out.extend_from_slice(&chunk.index_start.to_le_bytes());
        out.extend_from_slice(&chunk.index_len.to_le_bytes());
        out.push(chunk.bit_width);
        out.extend_from_slice(&[0, 0, 0]);
    }
    out
}

fn encode_u32_pairs<T>(
    rows: &[T],
    first: impl Fn(&T) -> u32,
    second: impl Fn(&T) -> u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(rows.len() * 8);
    for row in rows {
        out.extend_from_slice(&first(row).to_le_bytes());
        out.extend_from_slice(&second(row).to_le_bytes());
    }
    out
}

fn encode_exceptional(rows: &[ExceptionalTransition]) -> Vec<u8> {
    let mut out = Vec::new();
    for row in rows {
        out.extend_from_slice(&row.source.to_le_bytes());
        out.extend_from_slice(&row.destination.to_le_bytes());
        out.extend_from_slice(&row.edge.to_le_bytes());
        out.extend_from_slice(&row.reason.to_le_bytes());
    }
    out
}

fn decode_labels(payload: &[u8], atlas: &mut ReachabilityAtlas) -> Result<(), PackError> {
    let (ents, _) = decode_directory(payload, SectionId::RLAB, &LABELS_KINDS, &LABELS_STRIDES)?;
    let geometry = decode_geometry(payload, ents[0])?;
    let chunks = decode_chunks(payload, &ents, &geometry)?;
    let palette = decode_palette(payload, ents[2])?;
    let indexes = table_bytes(payload, ents[3])?.to_vec();
    for chunk in &chunks {
        check_chunk(chunk, &palette, &indexes)?;
    }
    atlas.geometry = geometry;
    atlas.chunks = chunks.into_boxed_slice();
    atlas.palette = palette.into_boxed_slice();
    atlas.indexes = indexes.into_boxed_slice();
    atlas.coverage = read_coverage(table_bytes(payload, ents[4])?)?;
    atlas.exceptional = read_exceptional(table_bytes(payload, ents[5])?)?;
    atlas.legacy_paint = read_runs(table_bytes(payload, ents[6])?)?;
    atlas.scatter = read_runs(table_bytes(payload, ents[7])?)?;
    Ok(())
}

fn decode_geometry(payload: &[u8], ent: DirEnt) -> Result<AtlasGeometry, PackError> {
    let row = table_bytes(payload, ent)?;
    if row.len() != 24 {
        return Err(PackError::BadLength(
            "atlas geometry table must have one 24-byte row".into(),
        ));
    }
    Ok(AtlasGeometry {
        origin_x: i32_at(row, 0)?,
        origin_z: i32_at(row, 4)?,
        width: u32_at(row, 8)?,
        height: u32_at(row, 12)?,
        planes: u32_at(row, 16)?,
        chunk_side: u32_at(row, 20)?,
    })
}

fn decode_chunks(
    payload: &[u8],
    ents: &[DirEnt],
    geometry: &AtlasGeometry,
) -> Result<Vec<Chunk>, PackError> {
    let chunk_bytes = table_bytes(payload, ents[1])?;
    check_geometry_shape(geometry, ents[1].count as usize)?;
    let mut chunks = Vec::with_capacity(ents[1].count as usize);
    for row in chunk_bytes.as_chunks::<20>().0 {
        if row[17] != 0 || row[18] != 0 || row[19] != 0 {
            return Err(PackError::BadLength(
                "atlas chunk reserved bytes must be zero".into(),
            ));
        }
        chunks.push(Chunk {
            palette_start: u32_at(row, 0)?,
            palette_count: u32_at(row, 4)?,
            index_start: u32_at(row, 8)?,
            index_len: u32_at(row, 12)?,
            bit_width: row[16],
        });
    }
    Ok(chunks)
}

fn decode_palette(payload: &[u8], ent: DirEnt) -> Result<Vec<u32>, PackError> {
    let palette_bytes = table_bytes(payload, ent)?;
    let mut palette = Vec::with_capacity(ent.count as usize);
    for row in palette_bytes.as_chunks::<4>().0 {
        palette.push(u32_slice(row)?);
    }
    Ok(palette)
}

fn read_coverage(bytes: &[u8]) -> Result<Box<[CoverageRow]>, PackError> {
    let mut rows = Vec::with_capacity(bytes.len() / 8);
    for row in bytes.as_chunks::<8>().0 {
        rows.push(CoverageRow {
            tile: u32_at(row, 0)?,
            reason: u32_at(row, 4)?,
        });
    }
    check_coverage_rows(&rows)?;
    Ok(rows.into_boxed_slice())
}

fn read_exceptional(bytes: &[u8]) -> Result<Box<[ExceptionalTransition]>, PackError> {
    let mut rows = Vec::with_capacity(bytes.len() / 16);
    for row in bytes.as_chunks::<16>().0 {
        let source = u32_at(row, 0)?;
        let destination = u32_at(row, 4)?;
        unpack_tile_key(source)?;
        unpack_tile_key(destination)?;
        rows.push(ExceptionalTransition {
            source,
            destination,
            edge: u32_at(row, 8)?,
            reason: u32_at(row, 12)?,
        });
    }
    Ok(rows.into_boxed_slice())
}

fn read_runs(bytes: &[u8]) -> Result<Box<[CellRun]>, PackError> {
    let mut rows = Vec::with_capacity(bytes.len() / 8);
    for row in bytes.as_chunks::<8>().0 {
        rows.push(CellRun {
            first: u32_at(row, 0)?,
            count: u32_at(row, 4)?,
        });
    }
    check_cell_runs(&rows)?;
    Ok(rows.into_boxed_slice())
}

fn encode_u32_table(values: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

fn encode_graph(atlas: &ReachabilityAtlas) -> Result<Vec<u8>, PackError> {
    encode_section(
        &GRAPH_KINDS,
        &[
            (4, encode_u32_table(&atlas.base_to_condensed)),
            (4, encode_u32_table(&atlas.base_sizes)),
            (4, encode_u32_table(&atlas.movement_offsets)),
            (
                8,
                encode_u32_pairs(&atlas.movement_runs, |r| r.first, |r| r.count),
            ),
            (4, encode_u32_table(&atlas.transport_offsets)),
            (
                8,
                encode_u32_pairs(&atlas.transport_runs, |r| r.first, |r| r.count),
            ),
            (4, encode_u32_table(&atlas.conditional_offsets)),
            (
                8,
                encode_u32_pairs(&atlas.conditional_joins, |r| r.destination, |r| r.edge),
            ),
            (12, encode_teleports(&atlas.teleports)),
            (28, encode_sessions(&atlas.sessions)),
        ],
    )
}

fn encode_teleports(rows: &[TeleportTemplate]) -> Vec<u8> {
    let mut out = Vec::new();
    for row in rows {
        out.extend_from_slice(&row.teleport.to_le_bytes());
        out.extend_from_slice(&row.landing_base.to_le_bytes());
        out.extend_from_slice(&row.reason.to_le_bytes());
    }
    out
}

fn encode_sessions(rows: &[SessionTemplate]) -> Vec<u8> {
    let mut out = Vec::new();
    for row in rows {
        out.extend_from_slice(&row.kind.to_le_bytes());
        out.extend_from_slice(&row.source_base.to_le_bytes());
        out.extend_from_slice(&row.landing_base.to_le_bytes());
        out.extend_from_slice(&row.source_tile.to_le_bytes());
        out.extend_from_slice(&row.landing_tile.to_le_bytes());
        out.extend_from_slice(&row.selector.to_le_bytes());
        out.extend_from_slice(&row.reason.to_le_bytes());
    }
    out
}

fn decode_u32_table(bytes: &[u8]) -> Result<Box<[u32]>, PackError> {
    if !bytes.len().is_multiple_of(4) {
        return Err(PackError::BadLength(
            "reach u32 table length is not aligned".into(),
        ));
    }
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|row| u32_slice(row))
        .collect::<Result<Vec<_>, _>>()?
        .into_boxed_slice())
}

fn decode_graph(payload: &[u8], atlas: &mut ReachabilityAtlas) -> Result<(), PackError> {
    let (ents, _) = decode_directory(payload, SectionId::RGRA, &GRAPH_KINDS, &GRAPH_STRIDES)?;
    atlas.base_to_condensed = decode_u32_table(table_bytes(payload, ents[0])?)?;
    atlas.base_sizes = decode_u32_table(table_bytes(payload, ents[1])?)?;
    check_base_tables(&atlas.base_to_condensed, &atlas.base_sizes)?;
    atlas.movement_offsets = decode_u32_table(table_bytes(payload, ents[2])?)?;
    atlas.movement_runs = read_closure_runs(table_bytes(payload, ents[3])?)?;
    atlas.transport_offsets = decode_u32_table(table_bytes(payload, ents[4])?)?;
    atlas.transport_runs = read_closure_runs(table_bytes(payload, ents[5])?)?;
    atlas.conditional_offsets = decode_u32_table(table_bytes(payload, ents[6])?)?;
    atlas.conditional_joins = read_joins(table_bytes(payload, ents[7])?)?;
    atlas.teleports = read_teleports(table_bytes(payload, ents[8])?)?;
    atlas.sessions = read_sessions(table_bytes(payload, ents[9])?)?;
    check_graph_csr_shapes(atlas)
}

fn check_graph_csr_shapes(atlas: &ReachabilityAtlas) -> Result<(), PackError> {
    let base_count = atlas.base_to_condensed.len();
    let condensed = atlas.condensed_count() as usize;
    check_csr_shape(
        &atlas.movement_offsets,
        atlas.movement_runs.len(),
        base_count,
        "movement",
    )?;
    check_csr_shape(
        &atlas.transport_offsets,
        atlas.transport_runs.len(),
        condensed,
        "transport",
    )?;
    check_csr_shape(
        &atlas.conditional_offsets,
        atlas.conditional_joins.len(),
        condensed,
        "conditional",
    )?;
    Ok(())
}

fn read_closure_runs(bytes: &[u8]) -> Result<Box<[ClosureRun]>, PackError> {
    let mut rows = Vec::with_capacity(bytes.len() / 8);
    for row in bytes.as_chunks::<8>().0 {
        let run = ClosureRun {
            first: u32_at(row, 0)?,
            count: u32_at(row, 4)?,
        };
        check_closure_run(&run)?;
        rows.push(run);
    }
    Ok(rows.into_boxed_slice())
}

fn read_joins(bytes: &[u8]) -> Result<Box<[ConditionalJoin]>, PackError> {
    let mut rows = Vec::with_capacity(bytes.len() / 8);
    for row in bytes.as_chunks::<8>().0 {
        rows.push(ConditionalJoin {
            destination: u32_at(row, 0)?,
            edge: u32_at(row, 4)?,
        });
    }
    Ok(rows.into_boxed_slice())
}

fn read_teleports(bytes: &[u8]) -> Result<Box<[TeleportTemplate]>, PackError> {
    let mut rows = Vec::with_capacity(bytes.len() / 12);
    for row in bytes.as_chunks::<12>().0 {
        rows.push(TeleportTemplate {
            teleport: u32_at(row, 0)?,
            landing_base: u32_at(row, 4)?,
            reason: u32_at(row, 8)?,
        });
    }
    Ok(rows.into_boxed_slice())
}

fn read_sessions(bytes: &[u8]) -> Result<Box<[SessionTemplate]>, PackError> {
    let mut rows = Vec::with_capacity(bytes.len() / 28);
    for row in bytes.as_chunks::<28>().0 {
        let source_tile = u32_at(row, 12)?;
        let landing_tile = u32_at(row, 16)?;
        unpack_tile_key(source_tile)?;
        unpack_tile_key(landing_tile)?;
        rows.push(SessionTemplate {
            kind: u32_at(row, 0)?,
            source_base: u32_at(row, 4)?,
            landing_base: u32_at(row, 8)?,
            source_tile,
            landing_tile,
            selector: u32_at(row, 20)?,
            reason: u32_at(row, 24)?,
        });
    }
    Ok(rows.into_boxed_slice())
}

fn encode_placements(atlas: &ReachabilityAtlas) -> Result<Vec<u8>, PackError> {
    let mut bytes = Vec::new();
    for row in atlas.placements.iter() {
        bytes.extend_from_slice(&row.origin.to_le_bytes());
        bytes.extend_from_slice(&row.loc_id.to_le_bytes());
        bytes.push(row.shape);
        bytes.push(row.angle);
        bytes.push(row.coverage);
        bytes.push(row.trigger);
        bytes.extend_from_slice(&row.stand_start.to_le_bytes());
        bytes.extend_from_slice(&row.stand_count.to_le_bytes());
        bytes.extend_from_slice(&row.detail.to_le_bytes());
    }
    encode_section(&ONE_KIND, &[(24, bytes)])
}

fn decode_placements(payload: &[u8], atlas: &mut ReachabilityAtlas) -> Result<(), PackError> {
    let (ents, _) = decode_directory(payload, SectionId::RPLC, &ONE_KIND, &PLACEMENT_STRIDE)?;
    let bytes = table_bytes(payload, ents[0])?;
    let mut rows = Vec::with_capacity(bytes.len() / 24);
    for row in bytes.as_chunks::<24>().0 {
        rows.push(PlacementRow {
            origin: u32_at(row, 0)?,
            loc_id: i32_at(row, 4)?,
            shape: row[8],
            angle: row[9],
            coverage: row[10],
            trigger: row[11],
            stand_start: u32_at(row, 12)?,
            stand_count: u32_at(row, 16)?,
            detail: u32_at(row, 20)?,
        });
    }
    check_placement_rows(&rows)?;
    atlas.placements = rows.into_boxed_slice();
    Ok(())
}

fn encode_stands(atlas: &ReachabilityAtlas) -> Result<Vec<u8>, PackError> {
    let mut bytes = Vec::new();
    for row in atlas.stands.iter() {
        bytes.extend_from_slice(&row.tile.to_le_bytes());
        bytes.extend_from_slice(&row.base.to_le_bytes());
    }
    encode_section(&ONE_KIND, &[(8, bytes)])
}

fn decode_stands(payload: &[u8], atlas: &mut ReachabilityAtlas) -> Result<(), PackError> {
    let (ents, _) = decode_directory(payload, SectionId::RSTD, &ONE_KIND, &STAND_STRIDE)?;
    let bytes = table_bytes(payload, ents[0])?;
    let mut rows = Vec::with_capacity(bytes.len() / 8);
    for row in bytes.as_chunks::<8>().0 {
        let tile = u32_at(row, 0)?;
        unpack_tile_key(tile)?;
        rows.push(StandRow {
            tile,
            base: u32_at(row, 4)?,
        });
    }
    atlas.stands = rows.into_boxed_slice();
    Ok(())
}
