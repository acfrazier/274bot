//! Server config ingestion: pack id tables, `^name = N` integer constants,
//! and the `[name]`-style `.npc`/`.loc`/`.hunt` config files.

use std::collections::HashMap;
use std::path::Path;

use super::hunter_loc_collision;
use super::scripts::visit_script_tree;

/// Integer `^name = N` rows under `scripts`. A name with two values is `None`.
pub(super) fn integer_constants(content_root: &Path) -> HashMap<String, Option<i32>> {
    let mut values = HashMap::new();
    visit_script_tree(
        content_root,
        &content_root.join("scripts"),
        &mut |_rel, path| {
            if !is_constant_file(&path) {
                return;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                return;
            };
            for line in text.lines() {
                ingest_constant_line(line, &mut values);
            }
        },
    );
    values
}

fn is_constant_file(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("constant")
}

fn ingest_constant_line(line: &str, values: &mut HashMap<String, Option<i32>>) {
    let Some(rest) = line.trim().strip_prefix('^') else {
        return;
    };
    let Some((name, raw)) = rest.split_once('=') else {
        return;
    };
    let name = name.trim();
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    let Ok(value) = raw.trim().parse::<i32>() else {
        return;
    };
    if !valid {
        return;
    }
    values
        .entry(name.to_string())
        .and_modify(|slot: &mut Option<i32>| {
            if *slot != Some(value) {
                *slot = None;
            }
        })
        .or_insert(Some(value));
}

pub(super) fn resolve_integer_constant(
    constants: &HashMap<String, Option<i32>>,
    alias: &str,
    field: &str,
    value: &str,
) -> Result<i32, String> {
    let name = value.trim_start_matches('^');
    match constants.get(name) {
        Some(Some(resolved)) => Ok(*resolved),
        Some(None) => Err(format!(
            "hunter NPC {alias} has ambiguous {field} constant {value}"
        )),
        None => Err(format!(
            "hunter NPC {alias} has undefined {field} constant {value}"
        )),
    }
}

pub(super) fn pack_ids(content_root: &Path, file: &str) -> HashMap<String, i32> {
    let Ok(text) = std::fs::read_to_string(content_root.join("pack").join(file)) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for line in text.lines() {
        let Some((id, name)) = line.split_once('=') else {
            continue;
        };
        let Ok(id) = id.trim().parse::<i32>() else {
            continue;
        };
        let name = name.trim();
        if id >= 0 && !name.is_empty() {
            out.insert(name.to_string(), id);
        }
    }
    out
}

pub(super) fn bind_pack_ids(cfgs: &mut HashMap<String, NamedConfig>, ids: &HashMap<String, i32>) {
    for (alias, cfg) in cfgs {
        cfg.packed_id = ids.get(alias).copied();
    }
}

#[derive(Default)]
pub(crate) struct NamedConfig {
    pub name: String,
    pub ops: [Option<String>; 5],
    pub category: Option<String>,
    pub packed_id: Option<i32>,
    pub huntmode: Option<String>,
    pub huntrange: Option<String>,
    pub wanderrange: Option<String>,
    pub maxrange: Option<String>,
    pub attackrange: Option<String>,
    pub moverestrict: Option<String>,
    pub defaultmode: Option<String>,
    pub vislevel: Option<String>,
    pub hunt_type: Option<String>,
    pub check_nottoostrong: Option<String>,
    pub check_vis: Option<String>,
    pub find_newmode: Option<String>,
    pub loc_collision: hunter_loc_collision::LocCollision,
    pub loc_params: HashMap<String, String>,
}

pub(super) fn ingest_named_config(text: &str, out: &mut HashMap<String, NamedConfig>) {
    let mut header: Option<String> = None;
    let mut cur = NamedConfig::default();
    let flush = |header: &mut Option<String>,
                 cur: &mut NamedConfig,
                 out: &mut HashMap<String, NamedConfig>| {
        if let Some(name) = header.take() {
            out.entry(name).or_insert(std::mem::take(cur));
        }
    };
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(name) = named_header(line) {
            flush(&mut header, &mut cur, out);
            header = Some(name.to_string());
            continue;
        }
        if header.is_none() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        ingest_config_field(key.trim(), value, &mut cur);
    }
    flush(&mut header, &mut cur, out);
}

fn ingest_config_field(key: &str, value: &str, cur: &mut NamedConfig) {
    if ingest_identity_field(key, value, cur) {
        return;
    }
    if ingest_hunt_range_field(key, value, cur) {
        return;
    }
    if ingest_hunt_mode_field(key, value, cur) {
        return;
    }
    ingest_loc_config_field(key, value, cur);
}

fn ingest_identity_field(key: &str, value: &str, cur: &mut NamedConfig) -> bool {
    match key {
        "name" => cur.name = value.to_string(),
        "category" => cur.category = Some(value.to_string()),
        _ => return false,
    }
    true
}

fn ingest_hunt_range_field(key: &str, value: &str, cur: &mut NamedConfig) -> bool {
    match key {
        "huntmode" => cur.huntmode = Some(value.trim().to_string()),
        "huntrange" => cur.huntrange = Some(value.trim().to_string()),
        "wanderrange" => cur.wanderrange = Some(value.trim().to_string()),
        "maxrange" => cur.maxrange = Some(value.trim().to_string()),
        "attackrange" => cur.attackrange = Some(value.trim().to_string()),
        _ => return false,
    }
    true
}

fn ingest_hunt_mode_field(key: &str, value: &str, cur: &mut NamedConfig) -> bool {
    match key {
        "moverestrict" => cur.moverestrict = Some(value.trim().to_string()),
        "defaultmode" => cur.defaultmode = Some(value.trim().to_string()),
        "vislevel" => cur.vislevel = Some(value.trim().to_string()),
        "type" => cur.hunt_type = Some(value.trim().to_string()),
        "check_nottoostrong" => cur.check_nottoostrong = Some(value.trim().to_string()),
        "check_vis" => cur.check_vis = Some(value.trim().to_string()),
        "find_newmode" => cur.find_newmode = Some(value.trim().to_string()),
        _ => return false,
    }
    true
}

fn ingest_loc_config_field(key: &str, value: &str, cur: &mut NamedConfig) {
    match key {
        "width" => cur.loc_collision.width = Some(value.trim().to_string()),
        "length" => cur.loc_collision.length = Some(value.trim().to_string()),
        "blockwalk" => cur.loc_collision.blockwalk = value.trim() != "no",
        "blockrange" => cur.loc_collision.blockrange = value.trim() != "no",
        "breakroutefinding" => cur.loc_collision.breakroutefinding = value.trim() == "yes",
        "param" => {
            if let Some((key, value)) = value.split_once(',') {
                cur.loc_params
                    .insert(key.trim().to_string(), value.trim().to_string());
            }
        }
        key if key.starts_with("op") && key.len() == 3 => {
            if let Some(slot) = op_slot_index(key) {
                cur.ops[slot] = Some(value.to_string());
            }
        }
        _ => {}
    }
}

fn op_slot_index(key: &str) -> Option<usize> {
    key.as_bytes().get(2).and_then(|b| {
        let n = b.wrapping_sub(b'1');
        (n < 5).then_some(n as usize)
    })
}

fn named_header(line: &str) -> Option<&str> {
    line.strip_prefix('[')?.strip_suffix(']')
}
