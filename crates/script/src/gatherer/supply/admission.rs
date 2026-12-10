//! Gathering tool and requirement admission: whether a method is ready from
//! the snapshot, which tool a method or static tool list selects, and the
//! wield gates.

use super::ToolChoice;
use crate::gatherer::settings::method_requirements;
use api::game_data::SelectedGameData;
use api::gather_methods::{known_rows, GatherMethod, ToolUse};
use api::gather_tools::GatherTool;
use api::selected::{Knowledge, Requirement, RequirementKind, SkillMinimum, Truth};
use api::snapshot::{ItemView, SnapshotView, StatView};
use api::stock::Stock;
use std::sync::Arc;

/// Reason string returned when a gather method has no carried or worn usable tool.
pub(crate) const MISSING_USABLE_TOOL: &str = "gather usable tool missing";

/// Structured readiness outcome for one gather method on the current snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MethodReadiness {
    Ready,
    Unobserved,
    MissingTool,
    Refused(Arc<str>),
}

/// Admission shares supply planning's tool and effective-stat rules. Quest Paths
/// own their selected quest-state gates; ordinary Gatherer revalidates on refusal.
/// A required item counts worn (`Stock::has`); consumed bait comes from the
/// pack (`Stock::holds`).
pub(crate) fn method_readiness(
    snapshot: SnapshotView<'_>,
    method: &GatherMethod,
    quest_owned: bool,
) -> MethodReadiness {
    let (Some(stats), Some(inventory), Some(equipment), Some(world)) = (
        snapshot.stats(),
        snapshot.inventory(),
        snapshot.equipment(),
        snapshot.world(),
    ) else {
        return MethodReadiness::Unobserved;
    };
    let stock = snapshot.stock();
    let Some(requirements) = method_requirements(method, quest_owned) else {
        return MethodReadiness::Refused(Arc::from("gather requirements are incomplete"));
    };
    match requirements_ready(requirements, stats.value, world.value.members, stock) {
        Ok(true) => {
            tools_and_bait_ready(method, stats.value, inventory.value, equipment.value, stock)
        }
        Ok(false) => MethodReadiness::Unobserved,
        Err(reason) => MethodReadiness::Refused(reason),
    }
}

pub(crate) fn method_ready(
    snapshot: SnapshotView<'_>,
    method: &GatherMethod,
    quest_owned: bool,
) -> Result<bool, Arc<str>> {
    match method_readiness(snapshot, method, quest_owned) {
        MethodReadiness::Ready => Ok(true),
        MethodReadiness::Unobserved => Ok(false),
        MethodReadiness::MissingTool => Err(Arc::from(MISSING_USABLE_TOOL)),
        MethodReadiness::Refused(reason) => Err(reason),
    }
}

/// Each observed requirement in order: a skill must be present at its level,
/// and a members or item requirement must hold. An absent skill is not ready.
fn requirements_ready(
    requirements: &[Requirement],
    stats: &[StatView],
    members: bool,
    stock: Stock<'_>,
) -> Result<bool, Arc<str>> {
    for requirement in requirements.iter() {
        match requirement.kind {
            RequirementKind::Skill(minimum) => {
                let Some(stat) = stats
                    .iter()
                    .find(|stat| stat.index == i32::from(minimum.skill))
                else {
                    return Ok(false);
                };
                if !meets_gate(stats, minimum) {
                    return Err(Arc::from(format!(
                        "gather level too low: {} have {} (base {}), need {}",
                        stat.name, stat.effective, stat.base, minimum.level
                    )));
                }
            }
            RequirementKind::MembersWorld if !members => {
                return Err(Arc::from("gather requires a members world"));
            }
            RequirementKind::MembersWorld => {}
            RequirementKind::Item(item)
                if stock.has(item.item, amount(item.count)) != Truth::True =>
            {
                return Err(Arc::from("gather required item missing"));
            }
            RequirementKind::Item(_) => {}
            _ => return Err(Arc::from("gather requirement is not observed")),
        }
    }
    Ok(true)
}

/// The usable tool (when the method names any) and the consumed bait, both
/// observed as complete.
fn tools_and_bait_ready(
    method: &GatherMethod,
    stats: &[StatView],
    inventory: &[ItemView],
    equipment: &[ItemView],
    stock: Stock<'_>,
) -> MethodReadiness {
    let (Knowledge::Known(tools), Knowledge::Known(consumes)) = (&method.tools, &method.consumes)
    else {
        return MethodReadiness::Refused(Arc::from("gather supplies are incomplete"));
    };
    if !tools.is_empty()
        && best_method_tool(method, stats, |id| carried_tool(inventory, equipment, id)).is_none()
    {
        return MethodReadiness::MissingTool;
    }
    if consumes
        .iter()
        .any(|item| stock.holds(item.item, amount(item.count)) != Truth::True)
    {
        return MethodReadiness::Refused(Arc::from("gather bait missing"));
    }
    MethodReadiness::Ready
}

/// A selected item amount as a stock quantity; an amount no `i32` stack can
/// reach is never satisfied.
fn amount(count: u32) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}

pub(crate) fn method_tool_candidates<'a>(
    method: &'a GatherMethod,
    stats: &'a [StatView],
) -> impl Iterator<Item = &'a ToolUse> + 'a {
    known_rows(&method.tools)
        .iter()
        .filter(move |tool| tool_gate_met(tool, stats))
}

/// A method tool with no use gate, or whose gate the stats meet.
fn tool_gate_met(tool: &ToolUse, stats: &[StatView]) -> bool {
    tool.use_gate.is_none_or(|gate| meets_gate(stats, gate))
}

/// Whether a positive row of `id` is in `rows`.
fn present(rows: &[ItemView], id: i32) -> bool {
    rows.iter().any(|row| row.def.id == id && row.count > 0)
}

/// `Some(worn)` when the tool `id` is held or worn.
fn carried_tool(inventory: &[ItemView], equipment: &[ItemView], id: i32) -> Option<bool> {
    let worn = present(equipment, id);
    (worn || present(inventory, id)).then_some(worn)
}

/// The best-first usable tool `owned` reports present: `owned(id)` is
/// `Some(worn)` for a tool that is there, `None` otherwise.
fn best_method_tool(
    method: &GatherMethod,
    stats: &[StatView],
    owned: impl Fn(i32) -> Option<bool>,
) -> Option<ToolChoice> {
    method_tool_candidates(method, stats).find_map(|tool| tool_choice(tool.item, &owned))
}

/// The tool choice for `id` when `owned` reports it present.
fn tool_choice(id: i32, owned: &impl Fn(i32) -> Option<bool>) -> Option<ToolChoice> {
    owned(id).map(|worn| ToolChoice { id, worn })
}

/// Return the best-first supported tool that is already held or worn.
/// Wield eligibility is deliberately separate: an unwieldable higher-tier axe
/// in the pack is still the selected and protected tool.
pub fn best_tool(
    prepared: &crate::gatherer::card::Prepared,
    stats: &[StatView],
    inventory: &[ItemView],
    equipment: &[ItemView],
) -> Option<ToolChoice> {
    best_tool_where(prepared, stats, |id| carried_tool(inventory, equipment, id))
}

/// [`best_tool`] over any item source: `owned(id)` is `Some(worn)` when the
/// tool is there. The bank planners pass a banked count, never worn.
pub(super) fn best_tool_where(
    prepared: &crate::gatherer::card::Prepared,
    stats: &[StatView],
    owned: impl Fn(i32) -> Option<bool>,
) -> Option<ToolChoice> {
    use crate::gatherer::settings::Skill;
    match prepared.settings.skill_kind() {
        Skill::Woodcutting => {
            best_static_tool(api::gather_tools::AXES, &prepared.selected, stats, &owned)
        }
        Skill::Mining => best_static_tool(
            api::gather_tools::PICKAXES,
            &prepared.selected,
            stats,
            &owned,
        ),
        Skill::Fishing => prepared.methods.iter().find_map(|&index| {
            best_method_tool(prepared.catalog.methods().get(index)?, stats, &owned)
        }),
    }
}

fn best_static_tool(
    candidates: &[GatherTool],
    selected: &SelectedGameData,
    stats: &[StatView],
    owned: impl Fn(i32) -> Option<bool>,
) -> Option<ToolChoice> {
    for candidate in candidates {
        if !static_use_gate_met(candidate, stats) {
            continue;
        }
        let Some(item) = selected.item_by_alias(candidate.alias) else {
            continue;
        };
        if let Some(worn) = owned(item.id) {
            return Some(ToolChoice { id: item.id, worn });
        }
    }
    None
}

/// A static tool's `use` gate: a level requirement needs its named skill.
pub(super) fn static_use_gate_met(candidate: &GatherTool, stats: &[StatView]) -> bool {
    match candidate.use_level {
        None => true,
        Some(level) => candidate
            .use_skill
            .is_some_and(|skill| meets_named_gate(stats, skill, level)),
    }
}

/// Test whether a held tool may be worn; this never decides which tool wins.
pub fn can_wield(
    prepared: &crate::gatherer::card::Prepared,
    tool_id: i32,
    inventory: &[ItemView],
    stats: &[StatView],
) -> bool {
    use crate::gatherer::settings::Skill;
    if !inventory
        .iter()
        .any(|row| row.def.id == tool_id && row.count > 0)
    {
        return false;
    }
    match prepared.settings.skill_kind() {
        Skill::Woodcutting => {
            static_wield_gate(api::gather_tools::AXES, &prepared.selected, tool_id, stats)
        }
        Skill::Mining => static_wield_gate(
            api::gather_tools::PICKAXES,
            &prepared.selected,
            tool_id,
            stats,
        ),
        Skill::Fishing => false,
    }
}

fn static_wield_gate(
    candidates: &[GatherTool],
    selected: &SelectedGameData,
    tool_id: i32,
    stats: &[StatView],
) -> bool {
    let Some(candidate) = candidates
        .iter()
        .find(|candidate| alias_is_tool(selected, candidate.alias, tool_id))
    else {
        return false;
    };
    stats.iter().any(|stat| {
        stat.name.eq_ignore_ascii_case("attack") && stat.base >= candidate.wield_attack.unwrap_or(1)
    })
}

/// Whether the item named by `alias` in the selected cache is the tool `tool_id`.
fn alias_is_tool(selected: &SelectedGameData, alias: &str, tool_id: i32) -> bool {
    selected
        .item_by_alias(alias)
        .is_some_and(|item| item.id == tool_id)
}

/// Whether a tool-wield gate of the active skill is met by the current stats.
pub(super) fn wield_gate_met(
    prepared: &crate::gatherer::card::Prepared,
    tool_id: i32,
    stats: &[StatView],
) -> bool {
    use crate::gatherer::settings::Skill;
    match prepared.settings.skill_kind() {
        Skill::Woodcutting => {
            static_wield_gate(api::gather_tools::AXES, &prepared.selected, tool_id, stats)
        }
        Skill::Mining => static_wield_gate(
            api::gather_tools::PICKAXES,
            &prepared.selected,
            tool_id,
            stats,
        ),
        Skill::Fishing => false,
    }
}

/// Content's `stat()` gate uses the current effective level, including boosts/drains.
pub(crate) fn meets_gate(stats: &[StatView], gate: SkillMinimum) -> bool {
    stats
        .iter()
        .any(|stat| stat.index == i32::from(gate.skill) && stat.effective >= i32::from(gate.level))
}

fn meets_named_gate(stats: &[StatView], skill: &str, level: i32) -> bool {
    stats
        .iter()
        .any(|stat| stat.name.eq_ignore_ascii_case(skill) && stat.effective >= level)
}
