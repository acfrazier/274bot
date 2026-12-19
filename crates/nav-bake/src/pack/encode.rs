use nav_planner::collision::WorldCollision;
use nav_planner::grid::StepGrid;
use nav_planner::pack::{
    encode_atlas_sections, encode_multiway_keys, BankStand, PackError, SectionId, DOOR_BYTES,
    ENTRY_BYTES, HEADER_BYTES, MAGIC, MAGIC_GRID, MAX_GRID, OPTIONAL_SECTIONS, REQUIRED,
    REQUIRED_SECTIONS, VERSION, VERSION_GRID,
};
use nav_planner::reachability::ReachabilityAtlas;
use nav_planner::transport::{TransportGraphBuilder as TransportGraph, WildernessRules};

use super::{banks::write_bank_stands, edges::encode_transport, state, zones};

/// Optional pre-encoded sidecar bodies to embed in a V21 pack.
///
/// Slices are borrowed by the writer and copied verbatim into `REAC`, `LITE`,
/// and `POIS` sections. Omitted values do not emit a section.
#[derive(Clone, Copy, Debug, Default)]
pub struct SidecarSections<'a> {
    /// Complete existing `.navreach` sidecar bytes.
    pub reach: Option<&'a [u8]>,
    /// Complete existing `.navcanlight` sidecar bytes.
    pub canlight: Option<&'a [u8]>,
    /// Complete existing `.navpois` sidecar bytes.
    pub pois: Option<&'a [u8]>,
}

struct OptionalSection<'a> {
    id: SectionId,
    version: u16,
    required: bool,
    body: &'a [u8],
}

/// Serialize `g` to the 274N grid byte format.
pub fn encode_grid(g: &StepGrid) -> Vec<u8> {
    let mut out =
        Vec::with_capacity(4 + 1 + 12 + 8 + g.walk_bytes().len() + 4 + g.doors.len() * DOOR_BYTES);
    out.extend_from_slice(MAGIC_GRID);
    out.push(VERSION_GRID);
    let origin = g.origin();
    for v in [origin.x, origin.z, origin.level] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&(g.width() as u32).to_le_bytes());
    out.extend_from_slice(&(g.height() as u32).to_le_bytes());
    out.extend_from_slice(g.walk_bytes());
    out.extend_from_slice(&(g.doors.len() as u32).to_le_bytes());
    for d in &g.doors {
        for v in [
            d.loc.x,
            d.loc.z,
            d.loc.level,
            d.loc_id,
            d.from.x,
            d.from.z,
            d.from.level,
            d.to.x,
            d.to.z,
            d.to.level,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

/// Serialize the whole-world V21 pack. The decoder rebuilds the transport
/// and zone indexes. Raw collision flags are stored in a separate sidecar.
///
/// Invalid model data and unrepresentable sizes are reported as errors.
pub fn encode(
    collision: &WorldCollision,
    graph: &TransportGraph,
    banks: &[BankStand],
) -> Result<Vec<u8>, PackError> {
    let atlas = ReachabilityAtlas::unlabeled(collision)?;
    encode_with_atlas(collision, graph, banks, &atlas, SidecarSections::default())
}

/// Serialize a V21 pack with a caller-built atlas and optional sidecar payloads.
/// The body includes the original payload header. Raw flags remain a separate file.
pub fn encode_with_atlas(
    collision: &WorldCollision,
    graph: &TransportGraph,
    banks: &[BankStand],
    atlas: &ReachabilityAtlas,
    sidecars: SidecarSections<'_>,
) -> Result<Vec<u8>, PackError> {
    encode_with_atlas_and_compact(collision, graph, None, banks, atlas, sidecars)
}

/// Serialize a V21 pack reusing an already-indexed compact graph for validation.
pub(crate) fn encode_with_atlas_and_compact(
    collision: &WorldCollision,
    graph: &TransportGraph,
    compact: Option<&nav_planner::transport::TransportGraph>,
    banks: &[BankStand],
    atlas: &ReachabilityAtlas,
    sidecars: SidecarSections<'_>,
) -> Result<Vec<u8>, PackError> {
    validate_collision(collision, graph, compact, atlas)?;
    let state = state::encode_state(graph.state.as_ref())?;
    let payloads = encode_payloads(collision, graph, banks, atlas, state.is_some())?;
    let optional_sections = collect_optional_sections(state.as_ref(), sidecars);
    let bodies = SectionBodies {
        collision,
        graph,
        requirements: &payloads.requirements,
        edges: &payloads.edges,
        bank: &payloads.bank,
        wilderness: &payloads.wilderness,
        zone_size: payloads.zone_size,
        threat_size: payloads.threat_size,
        multiway: &payloads.multiway,
        labels: &payloads.labels,
        reach_graph: &payloads.reach_graph,
        placements: &payloads.placements,
        stands: &payloads.stands,
    };
    let lengths = section_lengths(&bodies, &optional_sections);
    let table_end = HEADER_BYTES + lengths.len() * ENTRY_BYTES;
    let capacity = pack_capacity(&lengths, table_end)?;
    let mut out = Vec::new();
    out.try_reserve_exact(capacity).map_err(|error| {
        PackError::BadLength(format!(
            "cannot reserve {capacity} bytes for nav pack: {error}"
        ))
    })?;
    out.resize(table_end, 0);
    write_pack_header(&mut out, lengths.len());
    for (index, len) in lengths.into_iter().enumerate() {
        let (entry, optional_body) = section_meta(index, &optional_sections);
        let offset = out.len().next_multiple_of(8);
        out.resize(offset, 0);
        write_section_body(&mut out, index, &bodies, optional_body)?;
        if out.len() - offset != len {
            return Err(PackError::SectionLength { id: entry.id });
        }
        write_section_entry(&mut out, index, &entry, offset, len);
    }
    Ok(out)
}

/// The encoded payloads every required section copies from, in pack order.
struct EncodedPayloads {
    requirements: Vec<u8>,
    edges: Vec<u8>,
    bank: Vec<u8>,
    wilderness: Vec<u8>,
    zone_size: usize,
    threat_size: usize,
    multiway: Vec<u8>,
    labels: Vec<u8>,
    reach_graph: Vec<u8>,
    placements: Vec<u8>,
    stands: Vec<u8>,
}

/// Encode the transport, bank, wilderness, zone, multiway and atlas payloads.
fn encode_payloads(
    collision: &WorldCollision,
    graph: &TransportGraph,
    banks: &[BankStand],
    atlas: &ReachabilityAtlas,
    with_state: bool,
) -> Result<EncodedPayloads, PackError> {
    let (requirements, edges) = encode_transport(collision, graph, with_state)?;
    let mut bank = Vec::new();
    write_bank_stands(&mut bank, banks)?;
    let mut wilderness = Vec::new();
    write_wilderness_rules(&mut wilderness, &graph.wilderness)?;
    let (zone_size, threat_size) = zones::wire_size(graph.zones.as_ref())?;
    let multiway = encode_multiway_keys(&graph.multiway)?;
    let [labels, reach_graph, placements, stands] = encode_atlas_sections(atlas)?;
    Ok(EncodedPayloads {
        requirements,
        edges,
        bank,
        wilderness,
        zone_size,
        threat_size,
        multiway,
        labels,
        reach_graph,
        placements,
        stands,
    })
}

/// Write the pack magic, version and section count at the buffer start.
fn write_pack_header(out: &mut [u8], section_count: usize) {
    out[..4].copy_from_slice(MAGIC);
    out[4] = VERSION;
    out[8..12].copy_from_slice(&(section_count as u32).to_le_bytes());
}

/// The encoded section bodies the pack writer copies into the pack, in
/// section-index order.
struct SectionBodies<'a> {
    collision: &'a WorldCollision,
    graph: &'a TransportGraph,
    requirements: &'a [u8],
    edges: &'a [u8],
    bank: &'a [u8],
    wilderness: &'a [u8],
    zone_size: usize,
    threat_size: usize,
    multiway: &'a [u8],
    labels: &'a [u8],
    reach_graph: &'a [u8],
    placements: &'a [u8],
    stands: &'a [u8],
}

/// The STAT/ACTS pair from `state` plus any supplied sidecar payloads, in
/// pack section order.
fn collect_optional_sections<'a>(
    state: Option<&'a (Vec<u8>, Vec<u8>)>,
    sidecars: SidecarSections<'a>,
) -> Vec<OptionalSection<'a>> {
    let [stat, acts, reach, canlight, pois] = OPTIONAL_SECTIONS;
    let mut optional_sections = Vec::with_capacity(OPTIONAL_SECTIONS.len());
    if let Some((stat_body, acts_body)) = state {
        optional_sections.push(OptionalSection {
            id: stat.id,
            version: stat.version,
            required: true,
            body: stat_body,
        });
        optional_sections.push(OptionalSection {
            id: acts.id,
            version: acts.version,
            required: true,
            body: acts_body,
        });
    }
    for (section, body) in [
        (reach, sidecars.reach),
        (canlight, sidecars.canlight),
        (pois, sidecars.pois),
    ] {
        if let Some(body) = body {
            optional_sections.push(OptionalSection {
                id: section.id,
                version: section.version,
                required: false,
                body,
            });
        }
    }
    optional_sections
}

/// One entry per packed section: the fixed grid prefix, then every encoded
/// body, then the optional sections.
fn section_lengths(bodies: &SectionBodies<'_>, optional: &[OptionalSection<'_>]) -> Vec<usize> {
    let mut lengths = vec![
        20,
        bodies.collision.walk.len(),
        bodies.collision.blocked.len() * 8,
        bodies.requirements.len(),
        bodies.edges.len(),
        bodies.bank.len(),
        bodies.wilderness.len(),
        bodies.zone_size,
        bodies.threat_size,
        bodies.multiway.len(),
        bodies.labels.len(),
        bodies.reach_graph.len(),
        bodies.placements.len(),
        bodies.stands.len(),
    ];
    lengths.extend(optional.iter().map(|section| section.body.len()));
    lengths
}

/// The 8-byte-aligned total the pack writer reserves, or an overflow error.
fn pack_capacity(lengths: &[usize], table_end: usize) -> Result<usize, PackError> {
    let mut end = table_end;
    for &len in lengths {
        end = end
            .checked_next_multiple_of(8)
            .and_then(|offset| offset.checked_add(len))
            .ok_or_else(|| PackError::BadLength("nav pack size overflows usize".into()))?;
    }
    Ok(end)
}

/// The section-table identity of one packed index.
struct SectionEntry {
    id: SectionId,
    version: u16,
    required: bool,
}

/// The section-table metadata for one packed index: required sections come
/// from the fixed table, later indices from the collected optional sections.
fn section_meta<'a>(
    index: usize,
    optional_sections: &[OptionalSection<'a>],
) -> (SectionEntry, Option<&'a [u8]>) {
    if index < REQUIRED_SECTIONS.len() {
        let section = REQUIRED_SECTIONS[index];
        (
            SectionEntry {
                id: section.id,
                version: section.version,
                required: true,
            },
            None,
        )
    } else {
        let section = &optional_sections[index - REQUIRED_SECTIONS.len()];
        (
            SectionEntry {
                id: section.id,
                version: section.version,
                required: section.required,
            },
            Some(section.body),
        )
    }
}

/// Append one section body at the current write position.
fn write_section_body(
    out: &mut Vec<u8>,
    index: usize,
    bodies: &SectionBodies<'_>,
    optional_body: Option<&[u8]>,
) -> Result<(), PackError> {
    match index {
        0..=2 => write_collision_sections(out, index, bodies.collision),
        3..=6 => write_transport_sections(out, index, bodies),
        7..=8 => write_zone_sections(out, index, bodies)?,
        9..=13 => write_atlas_sections(out, index, bodies),
        _ => {
            let Some(body) = optional_body else {
                return Err(PackError::BadLength(format!(
                    "no writer for section index {index}"
                )));
            };
            out.extend_from_slice(body);
        }
    }
    Ok(())
}

/// The collision grid sections: header, walk mask, blocked words.
fn write_collision_sections(out: &mut Vec<u8>, index: usize, collision: &WorldCollision) {
    match index {
        0 => write_grid_header(out, collision),
        1 => out.extend_from_slice(&collision.walk),
        _ => {
            for word in &collision.blocked {
                out.extend_from_slice(&word.to_le_bytes());
            }
        }
    }
}

/// The transport payload sections: requirements, edges, bank, wilderness.
fn write_transport_sections(out: &mut Vec<u8>, index: usize, bodies: &SectionBodies<'_>) {
    let body = match index {
        3 => bodies.requirements,
        4 => bodies.edges,
        5 => bodies.bank,
        _ => bodies.wilderness,
    };
    out.extend_from_slice(body);
}

/// The zone table and threat sections.
fn write_zone_sections(
    out: &mut Vec<u8>,
    index: usize,
    bodies: &SectionBodies<'_>,
) -> Result<(), PackError> {
    if index == 7 {
        zones::write_table(out, bodies.graph.zones.as_ref())?;
    } else {
        zones::write_threats(out, bodies.graph.zones.as_ref())?;
    }
    Ok(())
}

/// The multiway and atlas sections.
fn write_atlas_sections(out: &mut Vec<u8>, index: usize, bodies: &SectionBodies<'_>) {
    let body = match index {
        9 => bodies.multiway,
        10 => bodies.labels,
        11 => bodies.reach_graph,
        12 => bodies.placements,
        _ => bodies.stands,
    };
    out.extend_from_slice(body);
}

fn write_grid_header(out: &mut Vec<u8>, collision: &WorldCollision) {
    for v in [
        collision.origin.x,
        collision.origin.z,
        collision.origin.level,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&(collision.width as u32).to_le_bytes());
    out.extend_from_slice(&(collision.height as u32).to_le_bytes());
}

/// Rewrite the 24-byte table entry for one section index.
fn write_section_entry(
    out: &mut [u8],
    index: usize,
    entry: &SectionEntry,
    offset: usize,
    len: usize,
) {
    let start = HEADER_BYTES + index * ENTRY_BYTES;
    let slot = &mut out[start..start + ENTRY_BYTES];
    slot[..4].copy_from_slice(&entry.id.0);
    slot[4..6].copy_from_slice(&entry.version.to_le_bytes());
    let flags = if entry.required { REQUIRED } else { 0 };
    slot[6..8].copy_from_slice(&flags.to_le_bytes());
    slot[8..16].copy_from_slice(&(offset as u64).to_le_bytes());
    slot[16..24].copy_from_slice(&(len as u64).to_le_bytes());
}

fn validate_collision(
    collision: &WorldCollision,
    graph: &TransportGraph,
    compact: Option<&nav_planner::transport::TransportGraph>,
    atlas: &ReachabilityAtlas,
) -> Result<(), PackError> {
    if !(1..=MAX_GRID).contains(&collision.width) || !(1..=MAX_GRID).contains(&collision.height) {
        return Err(PackError::BadLength(format!(
            "grid {}x{} exceeds the {MAX_GRID} tile cap",
            collision.width, collision.height
        )));
    }

    let cells = collision.width * collision.height * 4;
    if collision.walk.len() != cells {
        return Err(PackError::BadLength(format!(
            "walk length {} differs from grid cell count {cells}",
            collision.walk.len(),
        )));
    }
    let blocked_words = cells.div_ceil(64);
    if collision.blocked.len() != blocked_words {
        return Err(PackError::BadLength(format!(
            "blocked word count {} differs from expected {blocked_words}",
            collision.blocked.len(),
        )));
    }
    if graph.zones.as_ref().is_some_and(|table| {
        table.bounds()
            != (
                collision.origin,
                collision.width as u32,
                collision.height as u32,
            )
    }) {
        return Err(PackError::BadLength(
            "zone table bounds must match packed collision".into(),
        ));
    }
    match compact {
        Some(compact) => atlas.validate(collision, compact),
        None => {
            let compact = graph.clone().build_indexed(collision);
            atlas.validate(collision, &compact)
        }
    }
}

fn write_wilderness_rules(out: &mut Vec<u8>, rules: &WildernessRules) -> Result<(), PackError> {
    out.extend_from_slice(
        &u32::try_from(rules.zones.len())
            .map_err(|_| PackError::BadLength("wilderness zone count exceeds u32".into()))?
            .to_le_bytes(),
    );
    for z in &rules.zones {
        for v in [z.x1, z.z1, z.x2, z.z2, z.level1, z.level2, z.origin_z] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out.extend_from_slice(&rules.divisor.to_le_bytes());
    out.extend_from_slice(&rules.offset.to_le_bytes());
    Ok(())
}
