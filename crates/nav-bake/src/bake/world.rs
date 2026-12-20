//! World bake orchestration: the phase pipeline that turns a [`BakeRequest`]
//! into a [`BakedNav`]. Each phase consumes the content/config inputs resolved
//! by [`super::inputs`] plus the collision/graph state earlier phases produced;
//! the phase order and the error mapping are the offline `nav-pack` bake.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use api::obj_names::LocDefs;
use api::snapshot::WorldTile;
use client_adapter::config::Cache;
use client_adapter::io::JagFile;

use crate::canlight;
use crate::pack::{
    derive_banks_parsed, encode_canlight_sidecar, encode_flags_sidecar, encode_reach_sidecar,
    encode_with_atlas_and_compact, produce_multiway_keys_from_path, ParsedMapSquare,
    SidecarSections,
};
use crate::transport::{
    assert_transmitted_varp_reqs, derive_transports_for_bake, require_members_guards,
    require_wilderness_teleport_legality, BakeInputs,
};
use nav_planner::canlight::BANK_ZONES_REL;
use nav_planner::collision::WorldCollision;
use nav_planner::paint::bake_reach;

use super::inputs::{self, selected_game_data, BakeRequest, BakeSummary, BakedNav, DoorConfigs};
use super::loc_defs_377;
use super::zone_table::{self, DerivedZones};

/// One bake: resolve the door/config/collision/graph/zone/pack phases in order
/// and assemble the packed navigation data, the raw flags sidecar and the
/// summary the CLI prints.
pub fn bake_world(request: &BakeRequest<'_>) -> Result<BakedNav, crate::GenerationError> {
    let mut notes = Vec::new();
    let content = load_content_phase(request, &mut notes)?;
    let squares = ParsedMapSquare::load(request.maps_dir).map_err(|source| {
        crate::GenerationError::CollisionBake {
            source: Box::new(source.into()),
        }
    })?;
    let mut collision = bake_collision(&squares, &content.loc_defs, &content.door_ids)?;
    let walkable = walkable_tiles(&collision);
    let (game_data, quest_facts) = selected_game_data(request.revision, request.game_data_dir)?;
    let quest_source = crate::transport::QuestSource {
        facts: &quest_facts,
    };
    let shadow = load_nav_shadow(
        request,
        content.content_root,
        &squares,
        &content.loc_types,
        content.client_varbits.as_deref(),
    )?;
    let (mut transport, transport_notes) = derive_transport_phase(
        &content,
        &collision,
        &squares,
        &quest_source,
        &game_data,
        shadow,
    )?;
    notes.extend(transport_notes);
    let banks = derive_banks_parsed(
        content.content_root,
        request.game_data_dir,
        request.revision.unwrap_or(274),
        &squares,
    )?;
    let sidecars = bake_sidecars(
        request,
        content.content_root,
        &squares,
        &mut collision,
        &mut transport.graph,
        &content.loc_defs,
    )?;
    notes.push(format!(
        "atlas: unmatched joins {}, exceptional landings {}, unmatched teleports {}, unmatched sessions {}",
        sidecars.atlas.unmatched_join_count(),
        sidecars.atlas.exceptional_landing_count(),
        sidecars.atlas.unmatched_teleport_count(),
        sidecars.atlas.unmatched_session_count(),
    ));
    let pois = produce_pois(
        request,
        content.content_root,
        &squares,
        &content.npc_types,
        &content.loc_types,
    )?;
    let pack = encode_with_atlas_and_compact(
        &collision,
        &transport.graph,
        Some(&sidecars.compact),
        &banks,
        &sidecars.atlas,
        SidecarSections {
            reach: Some(&sidecars.reach_bytes),
            canlight: Some(&sidecars.canlight_bytes),
            pois: pois.as_deref(),
        },
    )
    .map_err(|source| crate::GenerationError::PackEncodeFailed { source })?;
    Ok(BakedNav {
        pack,
        flags: sidecars.flags_bytes,
        summary: BakeSummary {
            mapsquares: squares_baked(request.maps_dir),
            width: collision.width,
            height: collision.height,
            walkable,
            edges: transport.graph.edges.len(),
            banks: banks.len(),
        },
        notes,
        nav_shadow: transport.nav_shadow,
    })
}

/// The content/config inputs one bake resolves before collision baking: the
/// Server content root, the door declarations and the decoded config-jag
/// records (collision LocDefs, client NPC/loc records and nav-shadow varbits).
struct ContentPhase<'a> {
    content_root: &'a Path,
    door_ids: HashSet<i32>,
    opened_door_ids: HashSet<i32>,
    parsed_door_configs: Vec<PathBuf>,
    loc_defs: LocDefs,
    npc_types: Vec<client_adapter::config::NpcType>,
    loc_types: Vec<client_adapter::config::LocType>,
    client_varbits: Option<Vec<u8>>,
}

/// Resolve the content/config phase and append the door notes the CLI prints.
fn load_content_phase<'a>(
    request: &BakeRequest<'a>,
    notes: &mut Vec<String>,
) -> Result<ContentPhase<'a>, crate::GenerationError> {
    let server_loc_dat_377 = resolve_server_loc_dat(request)?;
    let content_root = request.maps_dir.parent().unwrap_or(Path::new("."));
    let DoorConfigs {
        door_ids,
        opened_door_ids,
        parsed_door_configs,
    } = inputs::load_door_configs(request, content_root, notes)?;
    let (loc_defs, npc_types, loc_types, client_varbits) =
        load_config_jag(request, server_loc_dat_377)?;
    Ok(ContentPhase {
        content_root,
        door_ids,
        opened_door_ids,
        parsed_door_configs,
        loc_defs,
        npc_types,
        loc_types,
        client_varbits,
    })
}

/// Bake the collision from the map files and the resolved door/config records.
fn bake_collision(
    squares: &[ParsedMapSquare],
    loc_defs: &LocDefs,
    door_ids: &HashSet<i32>,
) -> Result<WorldCollision, crate::GenerationError> {
    crate::collision::bake_from_parsed(squares, loc_defs, door_ids).map_err(|source| {
        crate::GenerationError::CollisionBake {
            source: Box::new(source),
        }
    })
}

/// The derived transport graph (with its zone table attached), the varp-gate
/// audit and the optional nav-shadow varbits one bake threads through the
/// sidecar and pack phases.
struct TransportPhase {
    graph: nav_planner::transport::TransportGraphBuilder,
    nav_shadow: Option<String>,
}

/// Derive the validated transport graph, attach the derived zone table and
/// append the zone/audit notes the CLI prints.
fn derive_transport_phase(
    content: &ContentPhase<'_>,
    collision: &WorldCollision,
    squares: &[ParsedMapSquare],
    quest_source: &crate::transport::QuestSource<'_>,
    game_data: &api::game_data::SelectedGameData,
    shadow: Option<crate::transport::NavShadow>,
) -> Result<(TransportPhase, Vec<String>), crate::GenerationError> {
    let (mut graph, audit, nav_shadow) =
        derive_validated_transports(content, collision, squares, quest_source, game_data, shadow)?;
    let derived_zones = zone_table::derive_zone_table_parsed(
        zone_table::ParsedZoneSources {
            content_root: content.content_root,
            squares,
            npc_types: &content.npc_types,
            door_ids: &content.door_ids,
            opened_door_ids: &content.opened_door_ids,
        },
        collision,
        &graph,
    )?;
    let mut notes = Vec::new();
    push_zone_notes(&mut notes, &derived_zones);
    graph.zones = Some(derived_zones.table);
    push_transport_audit_notes(&mut notes, &audit);
    Ok((TransportPhase { graph, nav_shadow }, notes))
}

/// Revision 377 collision LocDefs need the engine's packed server location
/// table; every other revision bakes without one.
fn resolve_server_loc_dat<'a>(
    request: &BakeRequest<'a>,
) -> Result<Option<&'a Path>, crate::GenerationError> {
    if request.revision != Some(377) {
        return Ok(None);
    }
    let path = request.server_loc_dat_377.ok_or_else(|| {
        crate::GenerationError::SourceInput(crate::SourceInputError::Io {
            context: crate::SourceInputContext::LocDefinitions,
            path: request.config_jag.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "revision 377 requires an explicit server_loc_dat_377 path",
            ),
        })
    })?;
    Ok(Some(path))
}

/// The decoded config-jag records: collision LocDefs, the client NPC/loc
/// records and the optional nav-shadow varbits.
type ConfigJagRecords = (
    LocDefs,
    Vec<client_adapter::config::NpcType>,
    Vec<client_adapter::config::LocType>,
    Option<Vec<u8>>,
);

/// Decode the config jag into the collision LocDefs, the client NPC/loc records
/// and the optional nav-shadow varbits. Client NPC/loc records continue to
/// supply the navpois surface; 377 collision LocDefs use the engine's
/// server-then-client LocType decode.
fn load_config_jag(
    request: &BakeRequest<'_>,
    server_loc_dat_377: Option<&Path>,
) -> Result<ConfigJagRecords, crate::GenerationError> {
    let bytes = std::fs::read(request.config_jag).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::Io {
            context: crate::SourceInputContext::LocDefinitions,
            path: request.config_jag.to_path_buf(),
            source,
        })
    })?;
    let jag = JagFile::new(bytes);
    let client_varbits = if request.nav_shadow {
        Some(jag.read("varbit.dat").ok_or_else(|| {
            crate::GenerationError::NavShadowVarbitsMissing {
                path: request.config_jag.to_path_buf(),
            }
        })?)
    } else {
        None
    };
    let (npcs, locs, engine_loc_defs) = if let Some(server_loc_dat_path) = server_loc_dat_377 {
        decode_377_config(request, &jag, server_loc_dat_path)?
    } else {
        let cache = Cache::unpack(&jag);
        (cache.npcs, cache.locs, None)
    };
    let loc_defs = engine_loc_defs.unwrap_or_else(|| client_adapter::loc_defs_from_locs(&locs));
    Ok((loc_defs, npcs, locs, client_varbits))
}

/// The revision-377 config decode: the server NPC/loc records, the client loc
/// table and the optional server-then-client collision LocDefs.
type Decoded377Config = (
    Vec<client_adapter::config::NpcType>,
    Vec<client_adapter::config::LocType>,
    Option<LocDefs>,
);

/// Decode a revision-377 config jag: the server-then-client LocType collision
/// defs plus the server NPC/loc records.
fn decode_377_config(
    request: &BakeRequest<'_>,
    jag: &JagFile,
    server_loc_dat_path: &Path,
) -> Result<Decoded377Config, crate::GenerationError> {
    let cache = client_adapter::config::config_377::Cache377::unpack(jag).map_err(|source| {
        crate::GenerationError::ConfigDecode377 {
            path: request.config_jag.to_path_buf(),
            source,
        }
    })?;
    let mut locs: Vec<client_adapter::config::LocType> =
        cache.locs.into_iter().map(Into::into).collect();
    let server_loc_dat = std::fs::read(server_loc_dat_path).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::Io {
            context: crate::SourceInputContext::LocDefinitions,
            path: server_loc_dat_path.to_path_buf(),
            source,
        })
    })?;
    let client_loc_dat = jag.read("loc.dat");
    let collision_defs =
        loc_defs_377::from_server_and_client(&mut locs, &server_loc_dat, client_loc_dat.as_deref())
            .map_err(|source| crate::GenerationError::ConfigDecode377 {
                path: if source.table == "loc.dat" {
                    request.config_jag.to_path_buf()
                } else {
                    server_loc_dat_path.to_path_buf()
                },
                source,
            })?;
    Ok((
        cache.npcs.into_iter().map(Into::into).collect(),
        locs,
        Some(collision_defs),
    ))
}

/// Build the interpreter shadow when the caller asked for one; the nav-shadow
/// varbits decoded from the config jag drive the interpreter.
fn load_nav_shadow(
    request: &BakeRequest<'_>,
    content_root: &Path,
    squares: &[ParsedMapSquare],
    loc_types: &[client_adapter::config::LocType],
    client_varbits: Option<&[u8]>,
) -> Result<Option<crate::transport::NavShadow>, crate::GenerationError> {
    if !request.nav_shadow {
        return Ok(None);
    }
    let client_varbits =
        client_varbits.ok_or_else(|| crate::GenerationError::NavShadowVarbitsMissing {
            path: request.config_jag.to_path_buf(),
        })?;
    let shadow = crate::transport::load_nav_shadow_parsed(
        request.engine_dir,
        content_root,
        squares,
        loc_types,
        client_varbits,
        request.revision.unwrap_or(274),
    )?;
    Ok(Some(shadow))
}

/// Derive the transport graph from the Server content tree and run the three
/// bake validations. Door edge from/to snap to the nearest walkable tile on the
/// collision just baked.
fn derive_validated_transports(
    content: &ContentPhase<'_>,
    collision: &WorldCollision,
    squares: &[ParsedMapSquare],
    quest_source: &crate::transport::QuestSource<'_>,
    game_data: &api::game_data::SelectedGameData,
    shadow: Option<crate::transport::NavShadow>,
) -> Result<
    (
        nav_planner::transport::TransportGraphBuilder,
        crate::transport::VarpGateAudit,
        Option<String>,
    ),
    crate::GenerationError,
> {
    let doors = (&content.door_ids, content.parsed_door_configs.as_slice());
    let (graph, audit, nav_shadow) = derive_transports_for_bake(
        BakeInputs {
            content_root: content.content_root,
            loc_defs: &content.loc_defs,
            collision,
            squares: Some(squares),
            preloaded_doors: Some(doors),
            quests: Some(quest_source),
            game_data: Some(game_data),
        },
        shadow,
    )?;
    assert_transmitted_varp_reqs(content.content_root, &graph);
    require_wilderness_teleport_legality(content.content_root, &graph).map_err(|detail| {
        crate::GenerationError::TransportValidation {
            validator: crate::TransportValidator::WildernessTeleportLegality,
            detail,
        }
    })?;
    require_members_guards(content.content_root, &graph, &audit).map_err(|detail| {
        crate::GenerationError::TransportValidation {
            validator: crate::TransportValidator::MembersGuards,
            detail,
        }
    })?;
    Ok((graph, audit, nav_shadow))
}

/// The zone-summary note the CLI prints after the zone table is derived.
fn push_zone_notes(notes: &mut Vec<String>, derived_zones: &DerivedZones) {
    let zone_count = derived_zones.table.zones().len();
    let group_count = derived_zones.table.groups().len();
    let hazard_count = nav_planner::zones::curated::HAZARDS.len();
    let npc_kind_count = derived_zones.npc_kind_count;
    let npc_count = derived_zones.npc_count;
    let always_count = derived_zones.always_count;
    let level_rule_count = derived_zones.level_rule_count;
    let shaped_count = derived_zones.shaped_count;
    let total_npc_spawns = derived_zones.total_npc_spawns;
    let carve_count = derived_zones.table.carves().len();
    notes.push(format!(
        "zones: {zone_count} ({npc_count} NPC, {hazard_count} hazard), \
         {npc_kind_count} NPC kinds, {group_count} groups, {shaped_count} stationary melee shapes; \
         {total_npc_spawns} map NPC spawns counted; {always_count} Always / {level_rule_count} LevelRule; \
         {carve_count} carves"
    ));
}

/// The converted/omitted varp notes the CLI prints after transport validation.
fn push_transport_audit_notes(notes: &mut Vec<String>, audit: &crate::transport::VarpGateAudit) {
    if audit.converted != 0 {
        notes.push(format!(
            "converted {} non-transmitted varp requirements to completed journal gates",
            audit.converted
        ));
    }
    if !audit.omitted.is_empty() {
        let mut omitted: Vec<_> = audit.omitted.clone().into_iter().collect();
        omitted.sort_unstable_by_key(|(id, _)| *id);
        notes.push(format!(
            "omitted non-transmitted varp-gated edges without a unique completed journal proof: {omitted:?}"
        ));
    }
}

/// The encoded sidecar payloads (flags, reach, canlight) plus the reachability
/// atlas, baked from the collision and the transport graph.
struct SidecarBytes {
    flags_bytes: Vec<u8>,
    reach_bytes: Vec<u8>,
    canlight_bytes: Vec<u8>,
    atlas: nav_planner::reachability::ReachabilityAtlas,
    compact: nav_planner::transport::TransportGraph,
}

/// Bake the canlight and reachability sidecars and encode the flags/reach/
/// canlight payloads. Only raw flags stay external; optional sections retain
/// each payload's complete header and body.
fn bake_sidecars(
    request: &BakeRequest<'_>,
    content_root: &Path,
    squares: &[ParsedMapSquare],
    collision: &mut WorldCollision,
    graph: &mut nav_planner::transport::TransportGraphBuilder,
    loc_defs: &LocDefs,
) -> Result<SidecarBytes, crate::GenerationError> {
    let zones = parse_bank_zones(content_root)?;
    let flags_ref = collision
        .flags
        .as_ref()
        .expect("bake_from_maps always stamps raw flags");
    let canlight_bits =
        canlight::bake_canlight_parsed(collision, flags_ref, squares, loc_defs, &zones)
            .map_err(crate::GenerationError::Canlight)?;
    let multiway_path = request.maps_dir.join("multiway.csv");
    graph.multiway = produce_multiway_keys_from_path(&multiway_path)?;
    let compact = graph.clone().build_indexed(collision);
    let reach_bits = bake_reach(collision, &compact);
    let atlas = crate::reachability::bake_atlas_parsed(
        collision,
        graph,
        &compact,
        squares,
        loc_defs,
        &reach_bits,
    )
    .map_err(|source| crate::GenerationError::PackEncodeFailed { source })?;
    let flags = collision
        .flags
        .take()
        .expect("bake_from_maps always stamps raw flags");
    let flags_bytes =
        encode_flags_sidecar(collision.origin, collision.width, collision.height, &flags);
    drop(flags);
    let reach_bytes = encode_reach_sidecar(
        collision.origin,
        collision.width,
        collision.height,
        &reach_bits,
    );
    let canlight_bytes = encode_canlight_sidecar(
        collision.origin,
        collision.width,
        collision.height,
        &canlight_bits,
    );
    Ok(SidecarBytes {
        flags_bytes,
        reach_bytes,
        canlight_bytes,
        atlas,
        compact,
    })
}

/// Read and parse the bank-zone definition the canlight bake consumes.
fn parse_bank_zones(
    content_root: &Path,
) -> Result<Vec<canlight::BankZone>, crate::GenerationError> {
    let bank_zones_path = content_root.join(BANK_ZONES_REL);
    let bank_zones_bytes = std::fs::read(&bank_zones_path).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::Io {
            context: crate::SourceInputContext::BankZones,
            path: bank_zones_path.clone(),
            source,
        })
    })?;
    let bank_zones_text = std::str::from_utf8(&bank_zones_bytes).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::InvalidUtf8 {
            context: crate::SourceInputContext::BankZones,
            path: bank_zones_path,
            source,
        })
    })?;
    canlight::parse_bank_zones(bank_zones_text)
}

/// Produce the navpois payload for the selected revision, when there is one.
fn produce_pois(
    request: &BakeRequest<'_>,
    content_root: &Path,
    squares: &[ParsedMapSquare],
    npc_types: &[client_adapter::config::NpcType],
    loc_types: &[client_adapter::config::LocType],
) -> Result<Option<Vec<u8>>, crate::GenerationError> {
    request
        .revision
        .map(|revision| navpois_bytes(revision, content_root, squares, npc_types, loc_types))
        .transpose()
}

/// Encode the navpois payload for one revision from the client NPC/loc records.
fn navpois_bytes(
    revision: u16,
    content_root: &Path,
    squares: &[ParsedMapSquare],
    npcs: &[client_adapter::config::NpcType],
    locs: &[client_adapter::config::LocType],
) -> Result<Vec<u8>, crate::GenerationError> {
    crate::services::produce_navpois_parsed(
        &crate::services::ProduceRequest {
            revision,
            content_root,
            npcs,
            locs,
        },
        squares,
    )
    .map(|produced| produced.bytes)
}

/// Count `.jm2` files under `maps_dir` (for the summary line).
pub fn squares_baked(maps_dir: &Path) -> usize {
    std::fs::read_dir(maps_dir)
        .map(count_jm2_entries)
        .unwrap_or(0)
}

/// Count the `.jm2` map files in a directory listing; other entries are skipped.
fn count_jm2_entries(entries: std::fs::ReadDir) -> usize {
    entries.filter_map(Result::ok).filter(is_jm2_file).count()
}

/// Whether a directory entry is a `.jm2` map file.
fn is_jm2_file(entry: &std::fs::DirEntry) -> bool {
    entry
        .path()
        .extension()
        .and_then(|extension| extension.to_str())
        == Some("jm2")
}

/// Count tiles with no walk-blocking flag on the bake's level-0 plane.
fn walkable_tiles(c: &WorldCollision) -> usize {
    (0..c.height)
        .flat_map(|z| walkable_row(c, z))
        .filter(|(x, z)| {
            c.walkable(WorldTile {
                x: *x,
                z: *z,
                level: 0,
            })
        })
        .count()
}

/// The level-0 tile coordinates of one collision row.
fn walkable_row(c: &WorldCollision, z: usize) -> impl Iterator<Item = (i32, i32)> + '_ {
    (0..c.width).map(move |x| (c.origin.x + x as i32, c.origin.z + z as i32))
}
