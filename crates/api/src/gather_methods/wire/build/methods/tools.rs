//! Tool validation shared by the methods phase: wire tools become `ToolUse`
//! rows, and the tick-arm tool facts must cover exactly those tools.

use crate::gather_methods::catalog::{
    known_rows, GatherSkill, TickArm, TickArmTool, ToolUse, KIND_OBJ,
};
use crate::gather_methods::wire::invalid;
use crate::gather_methods::wire::types::GateWire;
use crate::gather_methods::wire::types2::{Table, TickArmToolWire, ToolWire};
use crate::selected::{FactError, Knowledge, SkillMinimum};
use std::sync::Arc;

pub(super) fn checked_item(table: &Table, item: i32, what: &str) -> Result<i32, FactError> {
    table.get((KIND_OBJ, item), what).map(|_| item)
}

pub(super) fn tool_use(table: &Table, row: ToolWire) -> Result<ToolUse, FactError> {
    Ok(ToolUse {
        item: checked_item(table, row.item, "tool")?,
        use_gate: gate_of(row.use_gate),
        wield_gate: gate_of(row.wield_gate),
    })
}

fn gate_of(gate: Option<GateWire>) -> Option<SkillMinimum> {
    gate.map(|gate| SkillMinimum {
        skill: gate.skill,
        level: gate.level,
    })
}

pub(super) fn tool_facts_from_wire(
    method_id: &str,
    tool_facts_wire: Vec<TickArmToolWire>,
    table: &Table,
) -> Result<Arc<[TickArmTool]>, FactError> {
    let mut previous_item = None;
    let mut tool_facts = Vec::with_capacity(tool_facts_wire.len());
    for tool in tool_facts_wire {
        if previous_item.is_some_and(|previous| previous >= tool.item)
            || tool.native_arm == 0
            || tool.skill_anim <= 0
        {
            return Err(invalid(format!(
                "method {} has unsorted or invalid tick-arm tool facts",
                method_id
            )));
        }
        checked_item(table, tool.item, "tick-arm tool")?;
        previous_item = Some(tool.item);
        tool_facts.push(TickArmTool {
            item: tool.item,
            native_arm: tool.native_arm,
            no_gain: tool.no_gain,
            skill_anim: tool.skill_anim,
        });
    }
    Ok(tool_facts.into())
}

pub(super) fn check_tool_coverage(
    method_id: &str,
    skill: GatherSkill,
    tools: &Knowledge<Arc<[ToolUse]>>,
    tick_arm: &TickArm,
) -> Result<(), FactError> {
    if skill == GatherSkill::Fishing {
        if !tick_arm.tool_facts.is_empty() {
            return Err(invalid(format!(
                "fishing method {} has tick-arm tool facts",
                method_id
            )));
        }
        return Ok(());
    }
    let method_tools = known_rows(tools);
    if method_tools.len() != tick_arm.tool_facts.len()
        || method_tools
            .iter()
            .any(|tool| tick_arm.for_tool(tool.item).is_none())
    {
        return Err(invalid(format!(
            "method {} tick-arm tool facts do not cover its tools",
            method_id
        )));
    }
    Ok(())
}
