#![deny(clippy::disallowed_types)]
#![deny(clippy::disallowed_methods)]
#![deny(clippy::disallowed_macros)]

//! `nav-pack` CLI: bake local Server content and client config into the V21
//! nav pack plus its separate `.navflags` file. Revision selection chooses the
//! game-data schema; it does not authenticate local content or cache files.
//!
//! Bake with explicit inputs:
//! `nav-pack --revision 274|289|377 --engine ENGINE_DIR --content CONTENT_DIR
//! --cache CACHE_DIR --game-data-dir GAME_DATA_DIR --out NAV_PACK
//! [--flags-out NAV_FLAGS] [--server-loc-dat SERVER_LOC_DAT]
//! [--nav-shadow REPORT_JSON]`.
//! Revision 377 requires `--server-loc-dat` for the engine's packed
//! `server/loc.dat`; the other revisions do not accept that option.
//! Revision 274 reads the server `data/pack/config` beside the `client/`
//! cache directory. Revisions 289 and 377 read `config` inside the cache directory.
//! Door loc ids come from the `*.loc` door configs plus
//! `scripts/general_use/configs/gates.loc` under CONTENT_DIR.
//! Revision 377 collision definitions decode the explicit engine server table
//! followed by the client `loc.dat`, using engine post-decode semantics.
//! Other revisions retain collision definitions from the selected config jag.
//! Every `.jm2` under `content/maps` bakes or the run fails; non-`.jm2`
//! files (`ignore.csv`/`free2play.csv`) are metadata and skipped. The
//! transport graph and bank stands derive from local Server content.
//! Rebake whenever Server content changes — older packs fail with
//! `BadVersion`. The derivation lives in [`nav_bake::bake`], shared with the
//! ordinary application build. Export crossing facts with
//! `nav-pack --export-crossings PACK --out JSON`.
//! Inspect section lengths and SHA-256 with `nav-pack --sections PACK
//! [--against BASE_PACK]`.
//! The optional `--nav-shadow` report runs the interpreter on real placements.
//! It does not change the graph, pack, or sidecars.
use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use api::prereq_steps::CrossingId;
use api::selected::QuestGate;
use nav_bake::bake::{self, config_jag_for, content_inputs, BakeRequest, BakedNav};
use nav_planner::pack::{sha256_hex, PackTable, SectionEntry, REQUIRED};
use nav_planner::transport::{Condition, EdgeFacts, EdgeRef, TransportGraph};

/// Input paths for the standalone crossing projection mode.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExportInputs {
    pack: PathBuf,
    out: PathBuf,
}

fn parse_export_args(
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<ExportInputs, String> {
    let args: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    let mut pack = None;
    let mut out = None;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        if !flag.starts_with("--") {
            return Err(format!(
                "unexpected positional argument {flag:?} in crossing-export mode"
            ));
        }
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        if value.starts_with("--") || value.is_empty() {
            return Err(format!("{flag} needs a value"));
        }
        match flag.as_str() {
            "--export-crossings" if pack.is_none() => pack = Some(PathBuf::from(value)),
            "--out" if out.is_none() => out = Some(PathBuf::from(value)),
            "--export-crossings" | "--out" => {
                return Err(format!("duplicate crossing-export option {flag}"));
            }
            _ => return Err(format!("unknown crossing-export option {flag}")),
        }
    }
    Ok(ExportInputs {
        pack: pack
            .ok_or_else(|| "crossing-export mode requires --export-crossings PACK".to_owned())?,
        out: out.ok_or_else(|| "crossing-export mode requires --out JSON".to_owned())?,
    })
}

#[derive(serde::Serialize)]
struct CrossingExport<'a> {
    schema: u8,
    crossings: Vec<CrossingExportRow<'a>>,
    identical_edge_groups: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
struct StateIsRow {
    var: u16,
    want: u8,
}

#[derive(serde::Serialize)]
struct CrossingExportRow<'a> {
    crossing: CrossingId,
    standable: bool,
    admissible: bool,
    quest_gate_alternatives: Vec<&'a [QuestGate]>,
    state_is: Vec<StateIsRow>,
}

fn crossing_export_json(
    collision: &nav_planner::collision::WorldCollision,
    graph: &TransportGraph,
) -> Result<String, String> {
    let edge_count = graph.edge_count();
    let mut crossings = Vec::with_capacity(edge_count + graph.teleport_count());
    let mut crossing_index = HashMap::with_capacity(edge_count + graph.teleport_count());
    for (index, edge) in graph.edges().chain(graph.teleports()).enumerate() {
        let source = crossing_row_source(index, edge_count);
        let crossing = edge.crossing_id().ok_or_else(|| {
            format!(
                "{source} has no representable CrossingId (loc_id {}, option {})",
                edge.loc_id(),
                edge.option()
            )
        })?;
        let standable = collision.standable(crossing.takeoff);
        // Any-tile teleports are not stored in `graph.edges` and have no
        // loc-approach predicate. Their exact candidate tile is admissible
        // whenever it is standable; normal crossings use the shared graph
        // predicate below.
        let admissible = if index < edge_count {
            graph.admissible_from(collision, index, crossing.takeoff)
        } else {
            standable
        };
        let gates = edge.quest_gates();
        let state_is = state_is_rows(edge);
        match crossing_index.entry(crossing) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(crossings.len());
                crossings.push(CrossingExportRow {
                    crossing,
                    standable,
                    admissible,
                    quest_gate_alternatives: vec![gates],
                    state_is,
                });
            }
            std::collections::hash_map::Entry::Occupied(entry) => {
                merge_crossing_row(&mut crossings, entry, admissible, gates, state_is);
            }
        }
    }

    let export = CrossingExport {
        schema: 3,
        crossings,
        identical_edge_groups: identical_edge_groups(graph)?,
    };
    serde_json::to_string_pretty(&export)
        .map_err(|error| format!("serialize crossing export: {error}"))
}

fn crossing_row_source(index: usize, edge_count: usize) -> String {
    if index < edge_count {
        format!("graph.edges[{index}]")
    } else {
        format!("graph.teleports[{}]", index - edge_count)
    }
}

/// The `state_is` facts of one edge's condition list.
fn state_is_rows(edge: EdgeRef<'_>) -> Vec<StateIsRow> {
    edge.conditions()
        .iter()
        .map(|Condition::State(term)| StateIsRow {
            var: term.var.0,
            want: term.want,
        })
        .collect::<Vec<_>>()
}

/// Fold a repeated crossing edge into its existing export row.
fn merge_crossing_row<'a>(
    crossings: &mut [CrossingExportRow<'a>],
    entry: std::collections::hash_map::OccupiedEntry<'_, CrossingId, usize>,
    admissible: bool,
    gates: &'a [QuestGate],
    state_is: Vec<StateIsRow>,
) {
    let row = &mut crossings[*entry.get()];
    // A physical crossing is admissible when any represented
    // source edge admits its exact takeoff.
    row.admissible |= admissible;
    if !row.quest_gate_alternatives.contains(&gates) {
        row.quest_gate_alternatives.push(gates);
    }
    for state in state_is {
        if !row.state_is.contains(&state) {
            row.state_is.push(state);
        }
    }
}
/// One candidate group of byte-identical edges sharing a crossing.
struct CandidateGroup {
    first_index: usize,
    members: Option<Vec<usize>>,
}

fn identical_edge_groups(graph: &TransportGraph) -> Result<Vec<Vec<String>>, String> {
    let edge_count = graph.edge_count();
    let edges: Vec<_> = graph.edges().chain(graph.teleports()).collect();
    let mut groups_by_crossing: HashMap<CrossingId, Vec<usize>> = HashMap::new();
    let mut groups = Vec::<CandidateGroup>::new();

    for (index, edge) in edges.iter().enumerate() {
        let crossing = edge.crossing_id().ok_or_else(|| {
            let source = crossing_row_source(index, edge_count);
            format!(
                "{source} has no representable CrossingId (loc_id {}, option {})",
                edge.loc_id(),
                edge.option()
            )
        })?;
        match find_matching_group(&edges, &groups, &groups_by_crossing, crossing, *edge) {
            Some(group_index) => add_group_member(&mut groups, group_index, index),
            None => {
                let group_index = groups.len();
                groups.push(CandidateGroup {
                    first_index: index,
                    members: None,
                });
                groups_by_crossing
                    .entry(crossing)
                    .or_default()
                    .push(group_index);
            }
        }
    }

    Ok(groups
        .into_iter()
        .filter_map(|group| group_source_names(group, edge_count))
        .collect())
}

/// The group whose first edge is byte-identical to `edge`, if any.
fn find_matching_group(
    edges: &[EdgeRef<'_>],
    groups: &[CandidateGroup],
    groups_by_crossing: &HashMap<CrossingId, Vec<usize>>,
    crossing: CrossingId,
    edge: EdgeRef<'_>,
) -> Option<usize> {
    let candidates = groups_by_crossing.get(&crossing)?;
    for candidate in candidates {
        if edges[groups[*candidate].first_index].to_owned() == edge.to_owned() {
            return Some(*candidate);
        }
    }
    None
}

/// Record `index` as a member of its group, starting the member list on
/// the group's second member.
fn add_group_member(groups: &mut [CandidateGroup], group_index: usize, index: usize) {
    let group = &mut groups[group_index];
    match &mut group.members {
        Some(members) => members.push(index),
        None => group.members = Some(vec![group.first_index, index]),
    }
}

/// The source names of a group's members, when the group has any.
fn group_source_names(group: CandidateGroup, edge_count: usize) -> Option<Vec<String>> {
    let members = group.members?;
    Some(
        members
            .into_iter()
            .map(|index| crossing_row_source(index, edge_count))
            .collect(),
    )
}

fn export_crossings(inputs: &ExportInputs) -> Result<(), String> {
    let pack_bytes = std::fs::read(&inputs.pack)
        .map_err(|error| format!("read {}: {error}", inputs.pack.display()))?;
    let (mut collision, graph, _) = nav_planner::pack::decode(&pack_bytes)
        .map_err(|error| format!("decode {}: {error}", inputs.pack.display()))?;
    let flags_path = flags_path_for(&inputs.pack);
    let flags = nav_planner::pack::read_flags_sidecar(&flags_path)
        .map_err(|error| format!("read flags sidecar {}: {error}", flags_path.display()))?;
    if flags.origin != collision.origin
        || flags.width != collision.width
        || flags.height != collision.height
    {
        return Err(format!(
            "flags sidecar {} grid {:?} {}x{} does not match pack grid {:?} {}x{}",
            flags_path.display(),
            flags.origin,
            flags.width,
            flags.height,
            collision.origin,
            collision.width,
            collision.height
        ));
    }
    let expected_flag_count = collision
        .width
        .checked_mul(collision.height)
        .and_then(|cells| cells.checked_mul(nav_planner::collision::LEVELS))
        .ok_or_else(|| "pack collision dimensions overflow the flags sidecar size".to_owned())?;
    if flags.flags.len() != expected_flag_count {
        return Err(format!(
            "flags sidecar {} has {} words; pack grid requires {expected_flag_count}",
            flags_path.display(),
            flags.flags.len()
        ));
    }
    let raw_flags = std::sync::Arc::try_unwrap(flags.flags).map_err(|_| {
        format!(
            "flags sidecar {} is unexpectedly shared",
            flags_path.display()
        )
    })?;
    collision.attach_flags(raw_flags);

    let json = crossing_export_json(&collision, &graph)?;
    std::fs::write(&inputs.out, json)
        .map_err(|error| format!("write {}: {error}", inputs.out.display()))
}

fn flags_path_for(out: &Path) -> PathBuf {
    out.with_extension("navflags")
}

#[derive(Debug)]
struct BakeInputs {
    revision: u16,
    content_dir: PathBuf,
    maps_dir: PathBuf,
    doors_dir: PathBuf,
    config_jag: PathBuf,
    engine_dir: PathBuf,
    game_data_dir: PathBuf,
    server_loc_dat_377: Option<PathBuf>,
    nav_shadow_out: Option<PathBuf>,
    out: PathBuf,
    flags_out: PathBuf,
}
/// Explicit-mode options collected from the command line before the
/// required-field checks.
#[derive(Default)]
struct BakeOptions {
    revision: Option<u16>,
    content: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    engine_dir: Option<PathBuf>,
    game_data_dir: Option<PathBuf>,
    server_loc_dat_377: Option<PathBuf>,
    nav_shadow_out: Option<PathBuf>,
    out: Option<PathBuf>,
    explicit_flags: Option<PathBuf>,
}

fn parse_args(args: impl IntoIterator<Item = impl AsRef<str>>) -> Result<BakeInputs, String> {
    let args: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    let mut options = BakeOptions::default();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        if !flag.starts_with("--") {
            return Err(format!(
                "unexpected positional argument {flag:?}; use named nav-pack inputs"
            ));
        }
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        if value.starts_with("--") || value.is_empty() {
            return Err(format!("{flag} needs a value"));
        }
        apply_bake_option(&mut options, flag, value)?;
    }
    finish_bake_inputs(options)
}

/// Apply one `--flag value` pair to the collected options.
fn apply_bake_option(options: &mut BakeOptions, flag: &str, value: &str) -> Result<(), String> {
    match flag {
        "--revision" => first_revision_option(&mut options.revision, flag, value)?,
        "--content" => first_path_option(&mut options.content, flag, value)?,
        "--cache" => first_path_option(&mut options.cache_dir, flag, value)?,
        "--engine" => first_path_option(&mut options.engine_dir, flag, value)?,
        "--game-data-dir" => first_path_option(&mut options.game_data_dir, flag, value)?,
        "--server-loc-dat" => first_path_option(&mut options.server_loc_dat_377, flag, value)?,
        "--nav-shadow" => first_path_option(&mut options.nav_shadow_out, flag, value)?,
        "--out" => first_path_option(&mut options.out, flag, value)?,
        "--flags-out" => first_path_option(&mut options.explicit_flags, flag, value)?,
        _ => return Err(format!("unknown explicit option {flag}")),
    }
    Ok(())
}

/// Record a path option the first time it appears; a repeat is an error.
fn first_path_option(slot: &mut Option<PathBuf>, flag: &str, value: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate explicit option {flag}"));
    }
    *slot = Some(PathBuf::from(value));
    Ok(())
}

/// Record `--revision` the first time it appears; a repeat is an error.
fn first_revision_option(slot: &mut Option<u16>, flag: &str, value: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate explicit option {flag}"));
    }
    *slot = Some(parse_revision(value)?);
    Ok(())
}

/// The `--revision` value: one of the three known game-data revisions.
fn parse_revision(value: &str) -> Result<u16, String> {
    let parsed = value
        .parse::<u16>()
        .map_err(|_| "--revision must be 274, 289 or 377".to_string())?;
    if !matches!(parsed, 274 | 289 | 377) {
        return Err("--revision must be 274, 289 or 377".into());
    }
    Ok(parsed)
}

/// Required-field checks and derived paths for the collected options.
fn finish_bake_inputs(options: BakeOptions) -> Result<BakeInputs, String> {
    let revision = options
        .revision
        .ok_or_else(|| "explicit mode requires --revision 274|289|377".to_string())?;
    let content = options
        .content
        .ok_or_else(|| "explicit mode requires --content CONTENT_DIR".to_string())?;
    let cache_dir = options
        .cache_dir
        .ok_or_else(|| "explicit mode requires --cache CACHE_DIR".to_string())?;
    let engine_dir = options
        .engine_dir
        .ok_or_else(|| "explicit mode requires --engine ENGINE_DIR".to_string())?;
    let game_data_dir = options
        .game_data_dir
        .ok_or_else(|| "explicit mode requires --game-data-dir GAME_DATA_DIR".to_string())?;
    let out = options
        .out
        .ok_or_else(|| "explicit mode requires --out NAV_PACK".to_string())?;
    if revision == 377 && options.server_loc_dat_377.is_none() {
        return Err("revision 377 requires --server-loc-dat SERVER_LOC_DAT".into());
    }
    if revision != 377 && options.server_loc_dat_377.is_some() {
        return Err("--server-loc-dat is only supported for revision 377".into());
    }
    let inputs = content_inputs(&content);
    let config_jag = config_jag_for(revision, &cache_dir).map_err(|error| error.to_string())?;
    let flags_out = options
        .explicit_flags
        .unwrap_or_else(|| flags_path_for(&out));
    Ok(BakeInputs {
        revision,
        content_dir: content,
        maps_dir: inputs.maps_dir,
        doors_dir: inputs.doors_dir,
        config_jag,
        engine_dir,
        game_data_dir,
        server_loc_dat_377: options.server_loc_dat_377,
        nav_shadow_out: options.nav_shadow_out,
        out,
        flags_out,
    })
}

fn section_digests(path: &str) -> Result<Vec<(SectionEntry, [u8; 32])>, String> {
    let mut reader = File::open(path).map_err(|error| section_error(path, &error))?;
    let length = reader
        .metadata()
        .map_err(|error| section_error(path, &error))?
        .len();
    let table =
        PackTable::read(&mut reader, length).map_err(|error| section_error(path, &error))?;
    table
        .entries()
        .iter()
        .map(|entry| section_digest(path, entry, &mut reader))
        .collect()
}

/// One entry's digest, tagged with its `path: error` failure context.
fn section_digest(
    path: &str,
    entry: &SectionEntry,
    reader: &mut File,
) -> Result<(SectionEntry, [u8; 32]), String> {
    let digest = entry
        .sha256(reader)
        .map_err(|error| section_error(path, &error))?;
    Ok((*entry, digest))
}

/// One `path: error` message for a section-read failure.
fn section_error(path: &str, error: &dyn std::fmt::Display) -> String {
    format!("{path}: {error}")
}

fn print_sections(args: &[String]) -> Result<(), String> {
    let (path, against) = match args {
        [path] => (path, None),
        [path, option, base] if option == "--against" => (path, Some(base)),
        _ => return Err("usage: nav-pack --sections PACK [--against BASE_PACK]".into()),
    };
    let sections = section_digests(path)?;
    let print = |entry: &SectionEntry, hash: &[u8; 32]| {
        let flags = if entry.required { REQUIRED } else { 0 };
        println!(
            "{} version={} flags={flags:#06x} offset={} length={} sha256={}",
            entry.id,
            entry.version,
            entry.offset,
            entry.length,
            sha256_hex(hash),
        );
    };
    if let Some(base) = against {
        let baseline = section_digests(base)?;
        for (entry, hash) in &sections {
            match baseline.iter().find(|(old, _)| old.id == entry.id) {
                Some((_, old_hash)) if old_hash == hash => {}
                Some(_) => print(entry, hash),
                None => {
                    print!("added ");
                    print(entry, hash);
                }
            }
        }
        for (entry, hash) in &baseline {
            if !sections.iter().any(|(new, _)| new.id == entry.id) {
                print!("removed ");
                print(entry, hash);
            }
        }
    } else {
        for (entry, hash) in &sections {
            print(entry, hash);
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Some((mode, rest)) = args.split_first() {
        if mode == "--sections" {
            return fail(print_sections(rest));
        }
    }
    if args.first().is_some_and(|arg| arg == "--export-crossings") {
        return match parse_export_args(&args) {
            Ok(inputs) => fail(export_crossings(&inputs)),
            Err(error) => fail(Err(error)),
        };
    }
    let inputs = match parse_args(args) {
        Ok(inputs) => inputs,
        Err(error) => return fail(Err(error)),
    };
    let gates = content_inputs(&inputs.content_dir).gates;
    let baked = match bake_world(&inputs, &gates) {
        Ok(baked) => baked,
        Err(error) => {
            eprintln!("nav-pack: {error}");
            return ExitCode::FAILURE;
        }
    };
    for note in &baked.notes {
        eprintln!("nav-pack: {note}");
    }
    write_outputs(&inputs, &baked)
}

/// Print one mode result and map it to the process exit code.
fn fail(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("nav-pack: {error}");
            ExitCode::FAILURE
        }
    }
}

fn bake_world(inputs: &BakeInputs, gates: &Path) -> Result<BakedNav, nav_bake::GenerationError> {
    bake::bake_world(&BakeRequest {
        revision: Some(inputs.revision),
        game_data_dir: &inputs.game_data_dir,
        maps_dir: &inputs.maps_dir,
        doors_dir: &inputs.doors_dir,
        gates,
        config_jag: &inputs.config_jag,
        engine_dir: &inputs.engine_dir,
        nav_shadow: inputs.nav_shadow_out.is_some(),
        server_loc_dat_377: inputs.server_loc_dat_377.as_deref(),
        require_all_door_configs: true,
    })
}

fn write_outputs(inputs: &BakeInputs, baked: &BakedNav) -> ExitCode {
    if let Err(e) = std::fs::write(&inputs.out, &baked.pack) {
        eprintln!("nav-pack: write {}: {e}", inputs.out.display());
        return ExitCode::FAILURE;
    }
    if let Err(e) = std::fs::write(&inputs.flags_out, &baked.flags) {
        eprintln!("nav-pack: write {}: {e}", inputs.flags_out.display());
        return ExitCode::FAILURE;
    }
    match (&inputs.nav_shadow_out, &baked.nav_shadow) {
        (Some(path), Some(report)) => {
            if let Err(e) = std::fs::write(path, report) {
                eprintln!("nav-pack: write {}: {e}", path.display());
                return ExitCode::FAILURE;
            }
        }
        (Some(path), None) => {
            eprintln!(
                "nav-pack: requested nav-shadow report {} was not produced",
                path.display()
            );
            return ExitCode::FAILURE;
        }
        (None, Some(_)) => {
            eprintln!("nav-pack: received an unrequested nav-shadow report");
            return ExitCode::FAILURE;
        }
        (None, None) => {}
    }
    let summary = baked.summary;
    eprintln!(
        "nav-pack: baked {} mapsquares into a {}x{} collision grid, {} walkable tiles, {} transport edges, {} bank stands -> {} pack bytes -> {}; {} flag bytes -> {}",
        summary.mapsquares,
        summary.width,
        summary.height,
        summary.walkable,
        summary.edges,
        summary.banks,
        baked.pack.len(),
        inputs.out.display(),
        baked.flags.len(),
        inputs.flags_out.display()
    );
    ExitCode::SUCCESS
}
