use super::card::Prepared;
use crate::native::tickcycle::OffReason;
use api::gather_methods::{GatherMethod, TickArmKind};

/// The three applicability checks used by `timing_for_target`. `None` means
/// the chosen technique can arm for this method and tool.
pub(super) fn method_off(method: &GatherMethod, tool: i32) -> Option<OffReason> {
    if method.id.0.as_ref() == "woodcutting.normal" {
        Some(OffReason::NotInRelease)
    } else if method.tick_arm.kind == TickArmKind::None {
        Some(OffReason::NoDelayVariable)
    } else if no_gain_for_tool(method, tool).unwrap_or(true) {
        Some(OffReason::NoGain)
    } else {
        None
    }
}

pub(super) struct TechniqueScope {
    /// `tickMethod` is Knife and the world is known to be a members world.
    pub active: bool,
    /// Prepared methods that have a technique arm, one bit per method.
    pub covered: u64,
}

pub(super) fn technique_scope(prepared: &Prepared, members: Option<bool>) -> TechniqueScope {
    let active = prepared.settings.tick_method == "Knife" && members == Some(true);
    let covered = if active {
        prepared
            .methods
            .iter()
            .enumerate()
            .fold(0_u64, |covered, (position, &index)| {
                if has_technique_arm(prepared, index) && position < u64::BITS as usize {
                    covered | (1_u64 << position)
                } else {
                    covered
                }
            })
    } else {
        0
    };
    TechniqueScope { active, covered }
}

/// Whether the method at `index` has a technique arm the Knife technique can use.
fn has_technique_arm(prepared: &Prepared, index: usize) -> bool {
    prepared.catalog.methods().get(index).is_some_and(|method| {
        method.id.0.as_ref() != "woodcutting.normal" && method.tick_arm.kind != TickArmKind::None
    })
}

/// The content's no-gain fact for `tool`: its own row, else the arm default.
fn no_gain_for_tool(method: &GatherMethod, tool: i32) -> Option<bool> {
    method
        .tick_arm
        .for_tool(tool)
        .map(|row| row.no_gain)
        .or(method.tick_arm.no_gain)
}

/// A tool is void only when Knife can arm for every selected method and the
/// existing content facts say that tool gives no gain for each one.
pub(super) fn tier_void(prepared: &Prepared, scope: &TechniqueScope, tool: i32) -> bool {
    let method_count = prepared.methods.len();
    if !scope.active || method_count == 0 || method_count > u64::BITS as usize {
        return false;
    }
    let all_methods = if method_count == u64::BITS as usize {
        u64::MAX
    } else {
        (1_u64 << method_count) - 1
    };
    if scope.covered & all_methods != all_methods {
        return false;
    }
    prepared
        .methods
        .iter()
        .all(|&index| method_gives_no_gain(prepared, index, tool))
}

fn method_gives_no_gain(prepared: &Prepared, index: usize, tool: i32) -> bool {
    prepared
        .catalog
        .methods()
        .get(index)
        .and_then(|method| no_gain_for_tool(method, tool))
        == Some(true)
}
