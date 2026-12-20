//! Hunter bake inputs: NPC hunter definitions, spawn placements, and the
//! openable-door placements the collision bake needs, derived from `.npc`/
//! `.hunt` configs, rs2 AI scripts, and the map scan.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use client_adapter::config::NpcType;
use nav_planner::collision::game_plane;

use super::bank::{bind_params, substitute};
use super::config::{
    bind_pack_ids, integer_constants, pack_ids, resolve_integer_constant, NamedConfig,
};
use super::hunter_loc_collision;
use super::maps::{scan_maps_parsed, NpcHit};
use super::pois::entity_npc;
use super::scripts::{
    load_script_tree, load_unpacked_zone_configs, ScriptBlock, ScriptBlockIndex, ScriptFile,
    ScriptTree,
};
use crate::pack::ParsedMapSquare;

/// Engine `MoveRestrict`, by its `.npc` config name (`NpcConfig.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MoveRestrict {
    Normal,
    Blocked,
    BlockedNormal,
    Indoors,
    Outdoors,
    Nomove,
    Passthru,
}

impl MoveRestrict {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "normal" => Self::Normal,
            "blocked" => Self::Blocked,
            "blocked+normal" => Self::BlockedNormal,
            "indoors" => Self::Indoors,
            "outdoors" => Self::Outdoors,
            "nomove" => Self::Nomove,
            "passthru" => Self::Passthru,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct HunterAttackStyles {
    pub melee: bool,
    pub ap: bool,
}

#[derive(Debug, Clone, Copy)]
enum HunterAttackStyle {
    Melee,
    Ap,
}

impl HunterAttackStyles {
    fn include(&mut self, style: HunterAttackStyle) {
        match style {
            HunterAttackStyle::Melee => self.melee = true,
            HunterAttackStyle::Ap => self.ap = true,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct HunterDefinition {
    pub npc_id: i32,
    pub id: String,
    pub display_name: String,
    pub size: i32,
    pub vislevel: i32,
    pub vis_off: bool,
    pub huntrange: i32,
    pub wanderrange: i32,
    pub maxrange: i32,
    pub attackrange: i32,
    pub move_restrict: MoveRestrict,
    pub never_wanders: bool,
    pub check_nottoostrong: String,
    pub check_lineofsight: bool,
    pub find_newmode: String,
    pub attack_styles: HunterAttackStyles,
}

impl HunterDefinition {
    /// `moverestrict=nomove`: the engine never walks this NPC.
    pub fn stationary(&self) -> bool {
        self.move_restrict == MoveRestrict::Nomove
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct HunterSpawn {
    pub npc_id: i32,
    pub x: i32,
    pub z: i32,
    pub level: u8,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct OpenableDoor {
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub shape: u8,
    pub rotation: u8,
}

#[derive(Debug)]
pub(crate) struct HunterBakeInputs {
    pub definitions: Vec<HunterDefinition>,
    pub spawns: Vec<HunterSpawn>,
    pub openable_doors: Vec<OpenableDoor>,
    /// Placements of the open state of a door config: a player can close
    /// them, so their current walls are not permanent either.
    pub opened_doors: Vec<OpenableDoor>,
    pub total_npc_spawns: usize,
}

pub(crate) fn collect_hunter_inputs_parsed(
    content_root: &Path,
    squares: &[ParsedMapSquare],
    npc_types: &[NpcType],
    door_ids: &HashSet<i32>,
    opened_door_ids: &HashSet<i32>,
) -> Result<HunterBakeInputs, String> {
    let mut tree = load_script_tree(content_root)?;
    load_unpacked_zone_configs(content_root, &mut tree)?;
    let npc_ids = pack_ids(content_root, "npc.pack");
    bind_pack_ids(&mut tree.npc_cfg, &npc_ids);

    let mut candidates = hunter_candidates(&tree)?;
    candidates.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));

    let constants = integer_constants(content_root);
    let script_blocks = index_script_blocks(&tree.files);
    let hunter_ai_blocks = index_hunter_ai_blocks(&tree.files);
    let mut seen_ids = HashSet::with_capacity(candidates.len());
    let definitions = collect_hunter_definitions(
        candidates,
        npc_types,
        &constants,
        &script_blocks,
        &hunter_ai_blocks,
        &mut seen_ids,
    )?;

    let movable =
        hunter_loc_collision::movable_locs(&tree, content_root, door_ids, opened_door_ids);
    let hunter_ids: HashSet<i32> = seen_ids.into_iter().collect();
    let (.., total_npc_spawns, npc_hits, loc_hits) =
        scan_maps_parsed(squares, &hunter_ids, &movable.scanned_ids())?;
    let spawns = hunter_spawns(npc_hits);
    let (openable_doors, opened_doors) = collect_door_placements(loc_hits, &movable)?;
    Ok(HunterBakeInputs {
        definitions,
        spawns,
        openable_doors,
        opened_doors,
        total_npc_spawns,
    })
}

/// Player-hunt NPCs with a packed id and a resolvable hunt mode, in
/// deterministic sort order for the definition pass.
fn hunter_candidates(
    tree: &ScriptTree,
) -> Result<Vec<(i32, &str, &NamedConfig, &NamedConfig)>, String> {
    let mut candidates = Vec::new();
    for (alias, config) in &tree.npc_cfg {
        let Some(npc_id) = config.packed_id else {
            continue;
        };
        let Some(mode_name) = config.huntmode.as_deref() else {
            continue;
        };
        let mode = tree.hunt_cfg.get(mode_name).ok_or_else(|| {
            format!("hunter mode {mode_name} referenced by NPC {alias} is missing")
        })?;
        if mode
            .hunt_type
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("player"))
        {
            candidates.push((npc_id, alias.as_str(), config, mode));
        }
    }
    Ok(candidates)
}

fn collect_hunter_definitions(
    candidates: Vec<(i32, &str, &NamedConfig, &NamedConfig)>,
    npc_types: &[NpcType],
    constants: &HashMap<String, Option<i32>>,
    script_blocks: &ScriptBlockIndex<'_>,
    hunter_ai_blocks: &HashMap<&str, Vec<&ScriptBlock>>,
    seen_ids: &mut HashSet<i32>,
) -> Result<Vec<HunterDefinition>, String> {
    let mut definitions = Vec::with_capacity(candidates.len());
    for (npc_id, alias, config, mode) in candidates {
        if !seen_ids.insert(npc_id) {
            return Err(format!(
                "multiple hunter configs resolve to NPC id {npc_id}"
            ));
        }
        let npc = hunter_npc(npc_types, npc_id, alias)?;
        let huntrange =
            resolve_range_field(constants, alias, "huntrange", config.huntrange.as_ref(), 0)?;
        let wanderrange = resolve_range_field(
            constants,
            alias,
            "wanderrange",
            config.wanderrange.as_ref(),
            5,
        )?;
        let maxrange = resolve_range_field(
            constants,
            alias,
            "maxrange",
            config.maxrange.as_ref(),
            wanderrange + 2,
        )?
        .max(wanderrange);
        let attackrange = resolve_range_field(
            constants,
            alias,
            "attackrange",
            config.attackrange.as_ref(),
            0,
        )?;
        let move_restrict = parse_move_restrict(config, alias)?;
        let display_name = hunter_display_name(npc, alias);
        let find_newmode = mode.find_newmode.clone().unwrap_or_else(|| "none".into());
        let attack_styles = collect_hunter_attack_styles(
            alias,
            config.category.as_deref(),
            &find_newmode,
            script_blocks,
            hunter_ai_blocks,
        );
        definitions.push(HunterDefinition {
            npc_id,
            id: alias.to_string(),
            display_name,
            size: npc.size,
            vislevel: npc.vislevel,
            vis_off: hunter_vis_off(config),
            huntrange,
            wanderrange,
            maxrange,
            attackrange,
            move_restrict,
            never_wanders: never_wanders(move_restrict, config),
            check_nottoostrong: mode
                .check_nottoostrong
                .clone()
                .unwrap_or_else(|| "off".into()),
            check_lineofsight: hunter_check_lineofsight(mode),
            find_newmode,
            attack_styles,
        });
    }
    Ok(definitions)
}

/// Map-scan NPC hits in deterministic id order, one spawn per placement.
fn hunter_spawns(npc_hits: BTreeMap<i32, Vec<NpcHit>>) -> Vec<HunterSpawn> {
    let mut spawns = Vec::new();
    for (npc_id, hits) in npc_hits {
        for hit in hits {
            spawns.push(HunterSpawn {
                npc_id,
                x: hit.x,
                z: hit.z,
                level: hit.plane,
            });
        }
    }
    spawns
}

/// The client cache entry for a hunter NPC, with the engine's two guards.
fn hunter_npc<'a>(
    npc_types: &'a [NpcType],
    npc_id: i32,
    alias: &str,
) -> Result<&'a NpcType, String> {
    let npc = entity_npc(npc_types, npc_id)
        .ok_or_else(|| format!("hunter NPC {alias} ({npc_id}) is absent from the client cache"))?;
    if npc.vislevel < 0 {
        return Err(format!(
            "hunter NPC {alias} ({npc_id}) has no client combat level"
        ));
    }
    Ok(npc)
}

fn parse_move_restrict(config: &NamedConfig, alias: &str) -> Result<MoveRestrict, String> {
    match config.moverestrict.as_deref() {
        None => Ok(MoveRestrict::Normal),
        Some(name) => MoveRestrict::parse(name)
            .ok_or_else(|| format!("hunter NPC {alias} has unsupported moverestrict={name}")),
    }
}

/// `moverestrict=nomove`, or the engine's default mode `none`.
fn never_wanders(move_restrict: MoveRestrict, config: &NamedConfig) -> bool {
    move_restrict == MoveRestrict::Nomove
        || config
            .defaultmode
            .as_deref()
            .is_some_and(|mode| mode.eq_ignore_ascii_case("none"))
}

/// The client name first, else the config alias.
fn hunter_display_name(npc: &NpcType, alias: &str) -> String {
    if npc.name.is_empty() {
        alias.to_string()
    } else {
        npc.name.clone()
    }
}

fn hunter_vis_off(config: &NamedConfig) -> bool {
    config
        .vislevel
        .as_deref()
        .is_some_and(|level| level.eq_ignore_ascii_case("hide"))
}

fn hunter_check_lineofsight(mode: &NamedConfig) -> bool {
    mode.check_vis
        .as_deref()
        .is_some_and(|vis| vis.eq_ignore_ascii_case("lineofsight"))
}

/// One `^constant`/literal config range: field name, optional config value,
/// and default, validated into the engine's signed-short domain.
fn resolve_range_field(
    constants: &HashMap<String, Option<i32>>,
    alias: &str,
    field: &str,
    value: Option<&String>,
    default: i32,
) -> Result<i32, String> {
    let parsed = match value {
        None => default,
        Some(value) if value.starts_with('^') => {
            resolve_integer_constant(constants, alias, field, value)?
        }
        Some(value) => value
            .parse::<i32>()
            .map_err(|_| format!("hunter NPC {alias} has invalid {field}={value:?}"))?,
    };
    if !(0..=32_767).contains(&parsed) {
        return Err(format!(
            "hunter NPC {alias} has out-of-range {field}={parsed}"
        ));
    }
    Ok(parsed)
}

fn collect_door_placements(
    loc_hits: BTreeMap<i32, Vec<super::maps::LocHit>>,
    movable: &hunter_loc_collision::MovableLocs,
) -> Result<(Vec<OpenableDoor>, Vec<OpenableDoor>), String> {
    let mut openable_doors = Vec::new();
    let mut opened_doors = Vec::new();
    for (loc_id, hits) in loc_hits {
        for hit in hits {
            if !movable.contains(loc_id, hit.shape) {
                continue;
            }
            let level = game_plane(i32::from(hit.plane), hit.link_below)
                .ok_or_else(|| "door placement has an invalid game plane".to_string())?;
            let door = OpenableDoor {
                x: hit.x,
                z: hit.z,
                level,
                shape: hit.shape,
                rotation: hit.rotation,
            };
            if movable.closed.contains(&loc_id) {
                openable_doors.push(door);
            } else {
                opened_doors.push(door);
            }
        }
    }
    Ok((openable_doors, opened_doors))
}

pub(super) fn index_script_blocks(files: &[ScriptFile]) -> ScriptBlockIndex<'_> {
    let mut blocks = HashMap::new();
    for file in files {
        for block in &file.blocks {
            blocks
                .entry((block.kind.as_str(), block.name.as_str()))
                .or_insert_with(Vec::new)
                .push(block);
        }
    }
    blocks
}

fn index_hunter_ai_blocks(files: &[ScriptFile]) -> HashMap<&str, Vec<&ScriptBlock>> {
    let mut blocks = HashMap::new();
    for file in files {
        for block in &file.blocks {
            if block.kind.starts_with("ai_") {
                blocks
                    .entry(block.name.as_str())
                    .or_insert_with(Vec::new)
                    .push(block);
            }
        }
    }
    blocks
}

fn collect_hunter_attack_styles(
    alias: &str,
    category: Option<&str>,
    initial_mode: &str,
    blocks: &ScriptBlockIndex<'_>,
    ai_blocks: &HashMap<&str, Vec<&ScriptBlock>>,
) -> HunterAttackStyles {
    let mut styles = HunterAttackStyles::default();
    if let Some(style) = hunter_attack_style(&initial_mode.to_ascii_lowercase()) {
        styles.include(style);
    }
    let mut reachable = seed_ai_reachable(alias, category, ai_blocks);
    let mut seen_blocks = HashSet::new();
    while let Some((block, bindings)) = reachable.pop() {
        let mut binding_key: Vec<_> = bindings
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        binding_key.sort_unstable();
        let identity = block as *const ScriptBlock;
        if !seen_blocks.insert((identity, binding_key)) {
            continue;
        }
        visit_attack_block(block, &bindings, blocks, &mut styles, &mut reachable);
    }
    styles
}

/// Missing type and category triggers fall back to the engine's global `_` handler.
fn seed_ai_reachable<'a>(
    alias: &str,
    category: Option<&str>,
    ai_blocks: &'a HashMap<&str, Vec<&'a ScriptBlock>>,
) -> Vec<(&'a ScriptBlock, HashMap<String, String>)> {
    let category_name = category.map(|category| format!("_{category}"));
    let mut reachable = Vec::new();
    for name in std::iter::once(alias)
        .chain(category_name.as_deref())
        .chain(std::iter::once("_"))
    {
        if let Some(rows) = ai_blocks.get(name) {
            reachable.extend(rows.iter().map(|block| (*block, HashMap::new())));
        }
    }
    reachable
}

fn visit_attack_block<'a>(
    block: &ScriptBlock,
    bindings: &HashMap<String, String>,
    blocks: &ScriptBlockIndex<'a>,
    styles: &mut HunterAttackStyles,
    reachable: &mut Vec<(&'a ScriptBlock, HashMap<String, String>)>,
) {
    if let Some(style) = block.kind.strip_prefix("ai_").and_then(hunter_attack_style) {
        styles.include(style);
    }
    for raw_mode in &block.mode_changes {
        apply_mode_change(styles, substitute(raw_mode, bindings));
    }
    for (label, _) in &block.labels {
        if let Some(rows) = blocks.get(&("label", label.as_str())) {
            reachable.extend(rows.iter().map(|nested| (*nested, bindings.clone())));
        }
    }
    for (proc, args) in &block.proc_calls {
        push_hunter_proc_blocks(proc, args, bindings, blocks, reachable);
    }
    for args in &block.gosub_calls {
        push_gosub_block(args, bindings, blocks, reachable);
    }
}

fn apply_mode_change(styles: &mut HunterAttackStyles, raw_mode: String) {
    let mode = raw_mode.trim().trim_matches('"').to_ascii_lowercase();
    if let Some(style) = hunter_attack_style(&mode) {
        styles.include(style);
    } else if !mode.is_empty() && !is_script_identifier(&mode) {
        styles.melee = true;
        styles.ap = true;
    }
}

fn push_gosub_block<'a>(
    args: &[String],
    bindings: &HashMap<String, String>,
    blocks: &ScriptBlockIndex<'a>,
    reachable: &mut Vec<(&'a ScriptBlock, HashMap<String, String>)>,
) {
    let Some(proc) = args.first() else {
        return;
    };
    let call_args = args.get(1..).unwrap_or_default();
    push_hunter_proc_blocks(proc, call_args, bindings, blocks, reachable);
    if let Some(rows) = blocks.get(&("label", proc.as_str())) {
        reachable.extend(rows.iter().map(|nested| (*nested, bindings.clone())));
    }
}

fn hunter_attack_style(mode: &str) -> Option<HunterAttackStyle> {
    if mode.starts_with("opplayer") {
        Some(HunterAttackStyle::Melee)
    } else if mode.starts_with("applayer") {
        Some(HunterAttackStyle::Ap)
    } else {
        None
    }
}

fn is_script_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(ch) if ch.is_ascii_alphabetic() || ch == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

pub(super) fn push_hunter_proc_blocks<'a>(
    proc: &str,
    args: &[String],
    bindings: &HashMap<String, String>,
    blocks: &ScriptBlockIndex<'a>,
    reachable: &mut Vec<(&'a ScriptBlock, HashMap<String, String>)>,
) {
    let Some(rows) = blocks.get(&("proc", proc)) else {
        return;
    };
    let bound: Vec<String> = args.iter().map(|arg| substitute(arg, bindings)).collect();
    for block in rows {
        reachable.push((*block, bind_params(&block.params, &bound)));
    }
}
