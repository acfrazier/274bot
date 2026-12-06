//! Bank handler analysis: which NPC/loc configs prove a bank service, the
//! `loc_change` transition graph behind it, and the rs2 body facts the block
//! parser records.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use nav_planner::map::poi::{Eligibility, OperationSlot, ServiceTrigger};

use super::config::NamedConfig;
use super::scripts::{ScriptBlock, ScriptFile};

pub(super) struct BankAnalysis {
    pub npc_ids: BTreeSet<i32>,
    pub loc_ids: BTreeSet<i32>,
    pub npc_services: BTreeMap<i32, Vec<HandlerService>>,
    pub loc_services: BTreeMap<i32, Vec<HandlerService>>,
    pub transitions: Vec<(i32, i32)>,
    pub transitions_from: BTreeMap<i32, BTreeSet<i32>>,
    pub transition_files: BTreeMap<(i32, i32), String>,
    pub unresolved: BTreeMap<String, Vec<String>>,
}

/// The NPC and loc name indexes and configs a handler's targets resolve through.
#[derive(Clone, Copy)]
pub(super) struct HandlerIndexes<'a> {
    pub npc_ids: &'a HashMap<String, i32>,
    pub loc_ids: &'a HashMap<String, i32>,
    pub npc_cfg: &'a HashMap<String, NamedConfig>,
    pub loc_cfg: &'a HashMap<String, NamedConfig>,
}

#[derive(Clone)]
pub(super) struct HandlerService {
    pub reference: String,
    pub trigger: ServiceTrigger,
    pub eligibility: Eligibility,
}

pub(super) fn analyse_bank_handlers(
    scripts: &[ScriptFile],
    npc_ids: &HashMap<String, i32>,
    loc_ids: &HashMap<String, i32>,
    npc_cfg: &HashMap<String, NamedConfig>,
    loc_cfg: &HashMap<String, NamedConfig>,
) -> BankAnalysis {
    let blocks = index_handler_blocks(scripts);
    let mut analysis = BankAnalysis {
        npc_ids: BTreeSet::new(),
        loc_ids: BTreeSet::new(),
        npc_services: BTreeMap::new(),
        loc_services: BTreeMap::new(),
        transitions: Vec::new(),
        transitions_from: BTreeMap::new(),
        transition_files: BTreeMap::new(),
        unresolved: BTreeMap::new(),
    };
    let mut openbank_memo = HashMap::new();
    let indexes = HandlerIndexes {
        npc_ids,
        loc_ids,
        npc_cfg,
        loc_cfg,
    };
    for file in scripts {
        for block in &file.blocks {
            analyse_block(
                file,
                block,
                &blocks,
                &indexes,
                &mut analysis,
                &mut openbank_memo,
            );
        }
    }
    analysis
}

fn index_handler_blocks(
    scripts: &[ScriptFile],
) -> HashMap<(&str, &str), Vec<(&ScriptFile, &ScriptBlock)>> {
    let mut blocks: HashMap<(&str, &str), Vec<(&ScriptFile, &ScriptBlock)>> = HashMap::new();
    for file in scripts {
        for block in &file.blocks {
            blocks
                .entry((block.kind.as_str(), block.name.as_str()))
                .or_default()
                .push((file, block));
        }
    }
    blocks
}

fn analyse_block<'a>(
    file: &'a ScriptFile,
    block: &'a ScriptBlock,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    indexes: &HandlerIndexes<'a>,
    analysis: &mut BankAnalysis,
    openbank_memo: &mut HashMap<(&'a str, &'a str), bool>,
) {
    if let Some(slot) = op_slot(&block.kind) {
        if reaches_openbank(block, blocks, openbank_memo) {
            let service = handler_service(file, block, slot);
            record_handler(&block.kind, &block.name, service, *indexes, analysis);
        }
    }
    record_transitions(file, block, indexes.loc_ids, blocks, analysis);
}

fn handler_service(file: &ScriptFile, block: &ScriptBlock, slot: u8) -> HandlerService {
    let eligibility = if file.restricted {
        Eligibility::Restricted
    } else if block.has_dialogue || block.has_members {
        Eligibility::Conditional
    } else {
        Eligibility::Unknown
    };
    let trigger = if eligibility == Eligibility::Conditional && block.has_dialogue {
        ServiceTrigger::Dialogue
    } else {
        ServiceTrigger::Operation {
            slot: OperationSlot::new(slot)
                .unwrap_or(OperationSlot::new(1).expect("Operation slot 1 is valid")),
        }
    };
    HandlerService {
        reference: format!("{}:{},{}", file.rel, block.kind, block.name),
        trigger,
        eligibility,
    }
}

fn record_handler(
    kind: &str,
    name: &str,
    service: HandlerService,
    handlers: HandlerIndexes<'_>,
    analysis: &mut BankAnalysis,
) {
    let HandlerIndexes {
        npc_ids,
        loc_ids,
        npc_cfg,
        loc_cfg,
    } = handlers;
    let npc = kind.contains("npc");
    let ids = if npc { npc_ids } else { loc_ids };
    let cfgs = if npc { npc_cfg } else { loc_cfg };
    let resolved = resolve_targets(name, ids, cfgs);
    if resolved.is_empty() {
        analysis
            .unresolved
            .entry(service.reference)
            .or_default()
            .push(name.to_string());
        return;
    }
    for id in resolved {
        if npc {
            analysis.npc_ids.insert(id);
            analysis
                .npc_services
                .entry(id)
                .or_default()
                .push(service.clone());
        } else {
            analysis.loc_ids.insert(id);
            analysis
                .loc_services
                .entry(id)
                .or_default()
                .push(service.clone());
        }
    }
}

fn resolve_targets(
    name: &str,
    ids: &HashMap<String, i32>,
    cfgs: &HashMap<String, NamedConfig>,
) -> Vec<i32> {
    if let Some(category) = name.strip_prefix('_') {
        return cfgs
            .iter()
            .filter(|(_, cfg)| cfg.category.as_deref() == Some(category))
            .filter_map(|(alias, _)| ids.get(alias).copied())
            .collect();
    }
    if let Some(id) = ids.get(name).copied() {
        return vec![id];
    }
    if let Some(id) = name
        .strip_prefix("loc_")
        .or_else(|| name.strip_prefix("npc_"))
        .and_then(|id| id.parse().ok())
    {
        if ids.values().any(|packed| *packed == id) {
            return vec![id];
        }
    }
    Vec::new()
}

pub(super) fn record_transitions<'a>(
    file: &'a ScriptFile,
    block: &'a ScriptBlock,
    loc_ids: &HashMap<String, i32>,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    analysis: &mut BankAnalysis,
) {
    if !block.kind.starts_with("oploc") && !block.kind.starts_with("aploc") {
        return;
    }
    let Some(from) = loc_ids
        .get(&block.name)
        .copied()
        .or_else(|| packed_loc_target(&block.name, loc_ids))
    else {
        return;
    };
    let mut seen = HashSet::new();
    let targets = loc_change_targets(block, &HashMap::new(), blocks, true, &mut seen);
    for target in targets {
        let Some(to) = resolve_loc_name(&target, loc_ids) else {
            continue;
        };
        analysis.transitions.push((from, to));
        analysis
            .transitions_from
            .entry(from)
            .or_default()
            .insert(to);
        analysis
            .transition_files
            .entry((from, to))
            .or_insert_with(|| file.rel.clone());
    }
}

/// A `loc_<id>` name whose id is already packed in the loc index.
fn packed_loc_target(name: &str, loc_ids: &HashMap<String, i32>) -> Option<i32> {
    let id = name.strip_prefix("loc_").and_then(|id| id.parse().ok())?;
    loc_ids.values().any(|packed| *packed == id).then_some(id)
}

fn loc_change_targets<'a>(
    block: &'a ScriptBlock,
    bindings: &HashMap<String, String>,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    follow_procs: bool,
    seen: &mut HashSet<(&'a str, &'a str)>,
) -> Vec<String> {
    if !seen.insert((block.kind.as_str(), block.name.as_str())) {
        return Vec::new();
    }
    let mut targets = Vec::new();
    for raw in &block.loc_changes {
        targets.push(substitute(raw, bindings));
    }
    for (label, _) in &block.labels {
        if let Some(next) = blocks.get(&("label", label.as_str())) {
            for (_, nested) in next {
                targets.extend(loc_change_targets(nested, bindings, blocks, false, seen));
            }
        }
    }
    if follow_procs {
        for (proc, args) in &block.proc_calls {
            let Some(next) = blocks.get(&("proc", proc.as_str())) else {
                continue;
            };
            for (_, nested) in next {
                let bound: Vec<String> = args.iter().map(|arg| substitute(arg, bindings)).collect();
                let nested_bindings = bind_params(&nested.params, &bound);
                targets.extend(loc_change_targets(
                    nested,
                    &nested_bindings,
                    blocks,
                    false,
                    seen,
                ));
            }
        }
    }
    targets
}

pub(super) fn bind_params(params: &[String], args: &[String]) -> HashMap<String, String> {
    params
        .iter()
        .zip(args.iter())
        .map(|(param, arg)| (param.clone(), arg.clone()))
        .collect()
}

pub(super) fn substitute(arg: &str, bindings: &HashMap<String, String>) -> String {
    let mut out = arg.trim().to_string();
    for (param, value) in bindings {
        if out == *param {
            return value.clone();
        }
        out = out.replace(param, value);
    }
    out
}

pub(super) fn all_call_args(body: &str, func: &str) -> Vec<Vec<String>> {
    let needle = format!("{func}(");
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(pos) = rest.find(&needle) {
        if let Some(args) = super::parse::parse_args(&rest[pos + needle.len()..]) {
            out.push(args);
        }
        rest = &rest[pos + needle.len()..];
    }
    out
}

pub(super) fn resolve_loc_name(name: &str, loc_ids: &HashMap<String, i32>) -> Option<i32> {
    let name = name.trim();
    if let Some(id) = loc_ids.get(name) {
        return Some(*id);
    }
    packed_loc_target(name, loc_ids)
}

fn reaches_openbank<'a>(
    start: &'a ScriptBlock,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    memo: &mut HashMap<(&'a str, &'a str), bool>,
) -> bool {
    reaches_openbank_inner(start, blocks, memo, &mut HashSet::new())
}

fn reaches_openbank_inner<'a>(
    block: &'a ScriptBlock,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    memo: &mut HashMap<(&'a str, &'a str), bool>,
    visiting: &mut HashSet<(&'a str, &'a str)>,
) -> bool {
    let key = (block.kind.as_str(), block.name.as_str());
    if let Some(hit) = memo.get(&key) {
        return *hit;
    }
    if !visiting.insert(key) {
        return false;
    }
    let hit = block_is_openbank(block)
        || block.mentions_openbank
        || label_reaches_openbank(block, blocks, memo, visiting);
    visiting.remove(&key);
    memo.insert(key, hit);
    hit
}

fn block_is_openbank(block: &ScriptBlock) -> bool {
    block.kind == "label" && block.name == "openbank"
}

fn label_reaches_openbank<'a>(
    block: &'a ScriptBlock,
    blocks: &HashMap<(&'a str, &'a str), Vec<(&'a ScriptFile, &'a ScriptBlock)>>,
    memo: &mut HashMap<(&'a str, &'a str), bool>,
    visiting: &mut HashSet<(&'a str, &'a str)>,
) -> bool {
    for (label, _) in &block.labels {
        if let Some(rows) = blocks.get(&("label", label.as_str())) {
            for (_, nested) in rows {
                if reaches_openbank_inner(nested, blocks, memo, visiting) {
                    return true;
                }
            }
        }
    }
    false
}

pub(super) fn body_mentions_openbank(body: &str) -> bool {
    body.contains("@openbank") || body.contains("~openbank(")
}

pub(super) fn body_has_dialogue(body: &str) -> bool {
    body.contains("~p_choice")
        || body.contains("@multi")
        || body.contains("~chatnpc")
        || body.contains("~chatplayer")
        || body.contains("~chatnpcrange")
}

pub(super) fn body_has_members(body: &str) -> bool {
    body.contains("map_members")
}

fn op_slot(kind: &str) -> Option<u8> {
    let rest = kind
        .strip_prefix("opnpc")
        .or_else(|| kind.strip_prefix("apnpc"))
        .or_else(|| kind.strip_prefix("oploc"))
        .or_else(|| kind.strip_prefix("aploc"))?;
    rest.parse().ok().filter(|slot| (1..=5).contains(slot))
}
