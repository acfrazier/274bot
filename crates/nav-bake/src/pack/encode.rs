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
    validate_collision(collision, graph, atlas)?;
    let state = state::encode_state(graph.state.as_ref())?;
    let (requirements, edges) = encode_transport(collision, graph, state.is_some())?;
    let mut bank_bytes = Vec::new();
    write_bank_stands(&mut bank_bytes, banks)?;
    let mut wild_bytes = Vec::new();
    write_wilderness_rules(&mut wild_bytes, &graph.wilderness)?;
    let (zone_size, threat_size) = zones::wire_size(graph.zones.as_ref())?;
    let multiway = encode_multiway_keys(&graph.multiway)?;
    let [labels, reach_graph, placements, stands] = encode_atlas_sections(atlas)?;

    let [stat, acts, reach, canlight, pois] = OPTIONAL_SECTIONS;
    let mut optional_sections = Vec::with_capacity(OPTIONAL_SECTIONS.len());
    if let Some((stat_body, acts_body)) = &state {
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

    let mut lengths = vec![
        20,
        collision.walk.len(),
        collision.blocked.len() * 8,
        requirements.len(),
        edges.len(),
        bank_bytes.len(),
        wild_bytes.len(),
        zone_size,
        threat_size,
        multiway.len(),
        labels.len(),
        reach_graph.len(),
        placements.len(),
        stands.len(),
    ];
    lengths.extend(optional_sections.iter().map(|section| section.body.len()));
    let table_end = HEADER_BYTES + lengths.len() * ENTRY_BYTES;
    let capacity = lengths.iter().copied().try_fold(table_end, |end, len| {
        end.checked_next_multiple_of(8)
            .and_then(|offset| offset.checked_add(len))
            .ok_or_else(|| PackError::BadLength("nav pack size overflows usize".into()))
    })?;
    let mut out = Vec::new();
    out.try_reserve_exact(capacity).map_err(|error| {
        PackError::BadLength(format!(
            "cannot reserve {capacity} bytes for nav pack: {error}"
        ))
    })?;
    out.resize(table_end, 0);
    out[..4].copy_from_slice(MAGIC);
    out[4] = VERSION;
    out[8..12].copy_from_slice(&(lengths.len() as u32).to_le_bytes());
    for (index, len) in lengths.into_iter().enumerate() {
        let (id, version, required, optional_body) = if index < REQUIRED_SECTIONS.len() {
            let section = REQUIRED_SECTIONS[index];
            (section.id, section.version, true, None)
        } else {
            let section = &optional_sections[index - REQUIRED_SECTIONS.len()];
            (
                section.id,
                section.version,
                section.required,
                Some(section.body),
            )
        };
        let offset = out.len().next_multiple_of(8);
        out.resize(offset, 0);
        match index {
            0 => {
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
            1 => out.extend_from_slice(&collision.walk),
            2 => {
                for word in &collision.blocked {
                    out.extend_from_slice(&word.to_le_bytes());
                }
            }
            3 => out.extend_from_slice(&requirements),
            4 => out.extend_from_slice(&edges),
            5 => out.extend_from_slice(&bank_bytes),
            6 => out.extend_from_slice(&wild_bytes),
            7 => zones::write_table(&mut out, graph.zones.as_ref())?,
            8 => zones::write_threats(&mut out, graph.zones.as_ref())?,
            9 => out.extend_from_slice(&multiway),
            10 => out.extend_from_slice(&labels),
            11 => out.extend_from_slice(&reach_graph),
            12 => out.extend_from_slice(&placements),
            13 => out.extend_from_slice(&stands),
            _ => {
                let Some(body) = optional_body else {
                    return Err(PackError::BadLength(format!(
                        "no writer for section index {index}"
                    )));
                };
                out.extend_from_slice(body);
            }
        }
        if out.len() - offset != len {
            return Err(PackError::SectionLength { id });
        }
        let start = HEADER_BYTES + index * ENTRY_BYTES;
        let entry = &mut out[start..start + ENTRY_BYTES];
        entry[..4].copy_from_slice(&id.0);
        entry[4..6].copy_from_slice(&version.to_le_bytes());
        let flags = if required { REQUIRED } else { 0 };
        entry[6..8].copy_from_slice(&flags.to_le_bytes());
        entry[8..16].copy_from_slice(&(offset as u64).to_le_bytes());
        entry[16..24].copy_from_slice(&(len as u64).to_le_bytes());
    }
    Ok(out)
}

fn validate_collision(
    collision: &WorldCollision,
    graph: &TransportGraph,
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
    let compact = graph.clone().build_indexed(collision);
    atlas.validate(collision, &compact)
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
