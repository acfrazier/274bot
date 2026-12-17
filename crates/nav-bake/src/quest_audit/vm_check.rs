use super::model::{AuditQuestDoc, AuditStep};
use super::{AuditFinding, AuditWorld};
use rs2vm::program::{Instruction, Operand, Program};
use rs2vm::ScriptId;
use std::collections::{HashSet, VecDeque};

pub fn check_quest_vm(world: &AuditWorld, doc: &AuditQuestDoc, out: &mut Vec<AuditFinding>) {
    check_quest_varp(world, doc, out);
    for (si, seq) in doc.sequences.iter().enumerate() {
        for (ti, step) in seq.steps.iter().enumerate() {
            let ctx = format!("seq[{si}](s={}).step[{ti}]", seq.stage);
            check_step_choices(world, step, &ctx, out);
            check_step_skip_varp(world, doc, step, &ctx, out);
        }
    }
}

fn check_quest_varp(world: &AuditWorld, doc: &AuditQuestDoc, out: &mut Vec<AuditFinding>) {
    if world.find_varp(&doc.varp).is_none() {
        out.push(AuditFinding::new(
            "VM-VARP",
            "header",
            format!("quest varp `{}` not found in server varp pack", doc.varp),
        ));
    }
}

fn check_step_skip_varp(
    world: &AuditWorld,
    doc: &AuditQuestDoc,
    step: &AuditStep,
    ctx: &str,
    out: &mut Vec<AuditFinding>,
) {
    let Some(skip) = step.skip_if() else {
        return;
    };
    if !json_has_key(skip, "varp_bit_set") {
        return;
    }
    if doc.complete_bit.is_none() && !world.varp_uses_testbit(&doc.varp) {
        out.push(AuditFinding::new(
            "VM-VARP-BIT",
            ctx,
            format!(
                "skip_if uses `varp_bit_set` on linear integer quest varp `{}` (never tested with testbit in bytecode)",
                doc.varp
            ),
        ));
    }
}

fn json_has_key(val: &serde_json::Value, key: &str) -> bool {
    match val {
        serde_json::Value::Object(map) => {
            map.contains_key(key) || map.values().any(|v| json_has_key(v, key))
        }
        serde_json::Value::Array(arr) => arr.iter().any(|v| json_has_key(v, key)),
        _ => false,
    }
}

fn check_step_choices(
    world: &AuditWorld,
    step: &AuditStep,
    ctx: &str,
    out: &mut Vec<AuditFinding>,
) {
    let Some((roots, choices, label)) = choice_targets(world, step) else {
        return;
    };
    if roots.is_empty() {
        return;
    }
    let texts = collect_reachable_strings(&world.program, &world.label_script_ids, &roots);
    for choice in choices {
        let needle = choice.trim().to_ascii_lowercase();
        if !needle.is_empty() && !texts.iter().any(|t| t.contains(&needle)) {
            out.push(AuditFinding::new(
                "VM-CHOICE",
                ctx,
                format!(
                    "choice {:?} not found in compiled bytecode reachable from `{label}` ({} entry scripts)",
                    choice,
                    roots.len()
                ),
            ));
        }
    }
}

fn choice_targets<'a>(
    world: &AuditWorld,
    step: &'a AuditStep,
) -> Option<(Vec<ScriptId>, &'a [String], &'a str)> {
    match step {
        AuditStep::Talk {
            npc,
            npc_id,
            choices,
            continue_only,
            ..
        } if !continue_only && !choices.is_empty() => {
            let ids = world.resolve_npc_ids(*npc_id, npc.as_deref());
            Some((
                world.npc_entry_scripts(&ids),
                choices.as_slice(),
                npc.as_deref().unwrap_or("npc"),
            ))
        }
        AuditStep::Interact {
            target_kind,
            name,
            id,
            action,
            choices,
            ..
        } if target_kind == "loc" && !choices.is_empty() => {
            let ids = world.resolve_loc_ids(*id, name.as_deref(), Some(action.as_str()));
            Some((
                world.loc_entry_scripts(&ids),
                choices.as_slice(),
                name.as_deref().unwrap_or("loc"),
            ))
        }
        _ => None,
    }
}

fn collect_reachable_strings(
    program: &Program,
    label_ids: &HashSet<u32>,
    roots: &[ScriptId],
) -> Vec<String> {
    let mut visited: HashSet<ScriptId> = roots.iter().copied().collect();
    let mut queue: VecDeque<ScriptId> = roots.iter().copied().collect();
    let mut texts: Vec<String> = Vec::new();
    while let Some(sid) = queue.pop_front() {
        let Some(script) = program.scripts.get(&sid) else {
            continue;
        };
        scan_script_callees(
            program,
            label_ids,
            &script.code,
            &mut visited,
            &mut queue,
            &mut texts,
        );
    }
    texts
}

fn scan_script_callees(
    program: &Program,
    label_ids: &HashSet<u32>,
    code: &[Instruction],
    visited: &mut HashSet<ScriptId>,
    queue: &mut VecDeque<ScriptId>,
    texts: &mut Vec<String>,
) {
    let calls_multi = script_calls_multi(program, code);
    let mut last_const_int: Option<i32> = None;
    for ins in code {
        let op = program.opcodes.get(&ins.opcode).map(AsRef::as_ref);
        let Operand::Int(v) = &ins.operand else {
            if let Operand::Text(s) = &ins.operand {
                texts.push(s.to_ascii_lowercase());
            }
            last_const_int = None;
            continue;
        };
        let target = direct_callee(op, *v, last_const_int, calls_multi, label_ids);
        if let Some(callee) = target {
            if visited.insert(callee) {
                queue.push_back(callee);
            }
        }
        last_const_int = (op == Some("PUSH_CONSTANT_INT")).then_some(*v);
    }
}

fn script_calls_multi(program: &Program, code: &[Instruction]) -> bool {
    for ins in code {
        let op = program.opcodes.get(&ins.opcode).map(AsRef::as_ref);
        if !matches!(op, Some("JUMP_WITH_PARAMS" | "GOSUB_WITH_PARAMS")) {
            continue;
        }
        let Some(id) = ins.int().and_then(|v| u32::try_from(v).ok()) else {
            continue;
        };
        if let Some(s) = program.scripts.get(&ScriptId(id)) {
            if s.name.starts_with("[label,multi") || s.name.starts_with("[proc,multi") {
                return true;
            }
        }
    }
    false
}

fn direct_callee(
    op: Option<&str>,
    v: i32,
    last_const_int: Option<i32>,
    calls_multi: bool,
    label_ids: &HashSet<u32>,
) -> Option<ScriptId> {
    let raw = match op {
        Some("GOSUB_WITH_PARAMS" | "JUMP_WITH_PARAMS") => u32::try_from(v).ok(),
        Some("GOSUB" | "JUMP") => last_const_int.and_then(|n| u32::try_from(n).ok()),
        Some("PUSH_CONSTANT_INT") if calls_multi => {
            u32::try_from(v).ok().filter(|id| label_ids.contains(id))
        }
        _ => None,
    };
    raw.map(ScriptId)
}

pub fn build_testbit_varps(program: &Program) -> HashSet<u16> {
    let mut out = HashSet::new();
    for script in program.scripts.values() {
        record_testbit_varps(program, &script.code, &mut out);
    }
    out
}

fn record_testbit_varps(program: &Program, code: &[Instruction], out: &mut HashSet<u16>) {
    for (i, ins) in code.iter().enumerate() {
        let op = program.opcodes.get(&ins.opcode).map(AsRef::as_ref);
        if !matches!(op, Some("TESTBIT" | "SETBIT" | "CLEARBIT")) {
            continue;
        }
        for back in 1..=3 {
            if let Some(id) = varp_at(program, code, i.wrapping_sub(back), i >= back) {
                out.insert(id);
            }
        }
    }
}

fn varp_at(program: &Program, code: &[Instruction], idx: usize, in_bounds: bool) -> Option<u16> {
    if !in_bounds {
        return None;
    }
    let prev = code.get(idx)?;
    let op = program.opcodes.get(&prev.opcode).map(AsRef::as_ref)?;
    if !matches!(op, "PUSH_VARP" | "POP_VARP") {
        return None;
    }
    prev.int().and_then(|n| u16::try_from(n).ok())
}
