//! rs2 script tree loading: `.npc`/`.loc`/`.hunt` config files and rs2 block
//! parsing, plus the deterministic directory walk they share.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::config::{ingest_named_config, NamedConfig};

pub(super) struct ScriptFile {
    pub rel: String,
    pub restricted: bool,
    pub blocks: Vec<ScriptBlock>,
}

pub(super) struct ScriptBlock {
    pub kind: String,
    pub name: String,
    pub params: Vec<String>,
    pub labels: Vec<(String, Vec<String>)>,
    pub proc_calls: Vec<(String, Vec<String>)>,
    pub gosub_calls: Vec<Vec<String>>,
    pub mode_changes: Vec<String>,
    pub loc_changes: Vec<String>,
    pub loc_deletes: bool,
    pub loc_adds: Vec<Vec<String>>,
    pub mentions_openbank: bool,
    pub has_dialogue: bool,
    pub has_members: bool,
}

pub(super) type ScriptBlockIndex<'a> = HashMap<(&'a str, &'a str), Vec<&'a ScriptBlock>>;

pub(super) struct ScriptTree {
    pub npc_cfg: HashMap<String, NamedConfig>,
    pub loc_cfg: HashMap<String, NamedConfig>,
    pub hunt_cfg: HashMap<String, NamedConfig>,
    pub files: Vec<ScriptFile>,
}

pub(super) fn load_script_tree(content_root: &Path) -> Result<ScriptTree, String> {
    let mut npc_cfg = HashMap::new();
    let mut loc_cfg = HashMap::new();
    let mut hunt_cfg = HashMap::new();
    let mut files = Vec::new();
    visit_script_tree(
        content_root,
        &content_root.join("scripts"),
        &mut |rel, path| match script_extension(&path) {
            Some("npc") => {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    ingest_named_config(&text, &mut npc_cfg);
                }
            }
            Some("loc") => {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    ingest_named_config(&text, &mut loc_cfg);
                }
            }
            Some("hunt") => {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    ingest_named_config(&text, &mut hunt_cfg);
                }
            }
            Some("rs2") => {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    files.push(ScriptFile {
                        restricted: rel.contains("/tutorial/"),
                        blocks: parse_rs2_blocks(&text),
                        rel,
                    });
                }
            }
            _ => {}
        },
    );
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(ScriptTree {
        npc_cfg,
        loc_cfg,
        hunt_cfg,
        files,
    })
}

fn script_extension(path: &Path) -> Option<&str> {
    path.extension().and_then(|s| s.to_str())
}

pub(super) fn load_unpacked_zone_configs(
    content_root: &Path,
    tree: &mut ScriptTree,
) -> Result<(), String> {
    fn visit(dir: &Path, tree: &mut ScriptTree) -> Result<(), String> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("scripts {}: {error}", dir.display())),
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name();
                if name == "_test" || name == ".git" {
                    continue;
                }
                visit(&path, tree)?;
                continue;
            }
            let target = match path.extension().and_then(|ext| ext.to_str()) {
                Some("npc") => &mut tree.npc_cfg,
                Some("hunt") => &mut tree.hunt_cfg,
                Some("loc") => &mut tree.loc_cfg,
                _ => continue,
            };
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("config {}: {error}", path.display()))?;
            ingest_named_config(&text, target);
        }
        Ok(())
    }

    visit(&content_root.join("scripts").join("_unpack"), tree)
}

pub(super) fn parse_rs2_blocks(text: &str) -> Vec<ScriptBlock> {
    let mut blocks = Vec::new();
    let mut header: Option<(String, String, Vec<String>)> = None;
    let mut body = String::new();
    let flush = |header: &mut Option<(String, String, Vec<String>)>,
                 body: &mut String,
                 blocks: &mut Vec<ScriptBlock>| {
        if let Some((kind, name, params)) = header.take() {
            blocks.push(compact_block(kind, name, params, &std::mem::take(body)));
        }
    };
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if let Some((kind, name)) = parse_rs2_header(line) {
            flush(&mut header, &mut body, &mut blocks);
            let rest = line
                .find(']')
                .map(|end| line[end + 1..].trim())
                .unwrap_or("");
            let (params, rest) = split_signature(rest);
            header = Some((kind, name, params));
            if !rest.is_empty() {
                body.push_str(rest);
                body.push('\n');
            }
            continue;
        }
        if header.is_some() {
            body.push_str(line);
            body.push('\n');
        }
    }
    flush(&mut header, &mut body, &mut blocks);
    blocks
}

fn compact_block(kind: String, name: String, params: Vec<String>, body: &str) -> ScriptBlock {
    let mut labels = super::parse::at_names(body);
    labels.extend(super::parse::multi_labels(body));
    ScriptBlock {
        kind,
        name,
        params,
        labels,
        proc_calls: super::parse::extract_proc_calls(body),
        gosub_calls: super::parse::parsed_call_args(body, "gosub"),
        mode_changes: super::parse::parsed_call_args(body, "npc_setmode")
            .into_iter()
            .filter_map(|args| args.into_iter().next())
            .collect(),
        loc_changes: super::bank::all_call_args(body, "loc_change")
            .into_iter()
            .filter_map(|args| args.into_iter().next())
            .collect(),
        loc_deletes: !super::parse::parsed_call_args(body, "loc_del").is_empty(),
        loc_adds: super::parse::parsed_call_args(body, "loc_add"),
        mentions_openbank: super::bank::body_mentions_openbank(body),
        has_dialogue: super::bank::body_has_dialogue(body),
        has_members: super::bank::body_has_members(body),
    }
}

fn split_signature(rest: &str) -> (Vec<String>, &str) {
    let rest = rest.trim_start();
    if !rest.starts_with('(') {
        return (Vec::new(), rest);
    }
    let mut depth = 0i32;
    for (index, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    let params = signature_params(&rest[1..index]);
                    return (params, rest[index + 1..].trim_start());
                }
            }
            _ => {}
        }
    }
    (Vec::new(), rest)
}

fn signature_params(params_src: &str) -> Vec<String> {
    let mut params = Vec::new();
    for part in params_src.split(',') {
        for token in part.split_whitespace() {
            if token.starts_with('$') {
                params.push(token.to_string());
                break;
            }
        }
    }
    params
}

fn parse_rs2_header(line: &str) -> Option<(String, String)> {
    let start = line.strip_prefix('[')?;
    let end = start.find(']')?;
    let inner = &start[..end];
    let mut parts = inner.splitn(2, ',');
    let kind = parts.next()?.trim().to_string();
    let name = parts.next().unwrap_or("").trim().to_string();
    Some((kind, name))
}

fn strip_comment(line: &str) -> &str {
    match line.find("//") {
        Some(index) => &line[..index],
        None => line,
    }
}

pub(super) fn visit_script_tree(root: &Path, dir: &Path, cb: &mut impl FnMut(String, PathBuf)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == "_test" || name == "_unpack" || name == ".git" {
                continue;
            }
            visit_script_tree(root, &path, cb);
        } else if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("npc" | "loc" | "hunt" | "rs2" | "constant")
        ) {
            cb(relative(root, &path), path);
        }
    }
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
