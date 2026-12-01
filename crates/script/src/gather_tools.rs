//! Native gather-tool selection over the `api::gather_tools` rows.
//!
//! Pickaxe use is gated by the mining `levelrequire` row; axes have no
//! woodcutting use gate. The identity/use/wield rows stay in `api::gather_tools`
//! as selected-revision facts; the `Tools` compat surface defaults unknown
//! attack levels to 1, while selection policy lives here rather than in JS.
//!
//! The rs2b0t `Tools` exports that take caller callbacks (`bestAxe`,
//! `bestPickaxe`, …) are one native call each (`load::tools_v8`): that helper
//! calls [`best_tool`] with the script's own `available` callback and level
//! conversion, so candidate order, the use gate and the first-hit exit are
//! decided here while each callback runs exactly where the frozen
//! `bestFromTiers` loop would reach it.

use api::gather_tools::{GatherTool, AXES, PICKAXES};
use std::convert::Infallible;

/// Which best-first table a selection walks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Axe,
    Pickaxe,
}

impl ToolKind {
    /// The candidates, best first.
    pub fn candidates(self) -> &'static [GatherTool] {
        match self {
            ToolKind::Axe => AXES,
            ToolKind::Pickaxe => PICKAXES,
        }
    }
    /// The gather-tool family selected by a requirement's skill name.
    pub fn for_skill(skill: &str) -> Option<Self> {
        match skill {
            "woodcutting" => Some(ToolKind::Axe),
            "mining" => Some(ToolKind::Pickaxe),
            _ => None,
        }
    }
}

/// The skill level a candidate's own use gate requires: mining pickaxes only.
fn use_gate(tool: &GatherTool) -> Option<i32> {
    match (tool.use_skill, tool.use_level) {
        (Some("mining"), Some(need)) => Some(need),
        _ => None,
    }
}

/// First best-first candidate whose use gate `meets` and that `available`
/// accepts. `meets(cx, need)` is asked only at a gated candidate, and
/// `available` only for a candidate that passed its gate; the first accepted
/// candidate ends the walk. `cx` is the caller's context (the V8 scope for a
/// script callback), threaded through both answers; an `Err` from either ends
/// the walk and is returned unchanged.
pub fn best_tool<C: ?Sized, E>(
    cx: &mut C,
    kind: ToolKind,
    mut meets: impl FnMut(&mut C, i32) -> Result<bool, E>,
    mut available: impl FnMut(&mut C, &'static str) -> Result<bool, E>,
) -> Result<Option<&'static str>, E> {
    for tool in kind.candidates() {
        if let Some(need) = use_gate(tool) {
            if !meets(cx, need)? {
                continue;
            }
        }
        if available(cx, tool.name)? {
            return Ok(Some(tool.name));
        }
    }
    Ok(None)
}

fn infallible<T>(result: Result<T, Infallible>) -> T {
    match result {
        Ok(value) => value,
        Err(never) => match never {},
    }
}

/// First best-first pickaxe whose mining use level is met and `available`.
pub fn best_pickaxe(level: i32, mut available: impl FnMut(&str) -> bool) -> Option<&'static str> {
    infallible(best_tool(
        &mut (),
        ToolKind::Pickaxe,
        |_, need| Ok(level >= need),
        |_, name| Ok(available(name)),
    ))
}

/// First best-first axe that `available` accepts. `level` is unused (no WC gate).
pub fn best_axe(level: i32, mut available: impl FnMut(&str) -> bool) -> Option<&'static str> {
    infallible(best_tool(
        &mut (),
        ToolKind::Axe,
        |_, need| Ok(level >= need),
        |_, name| Ok(available(name)),
    ))
}

/// Attack requirement from the frozen `Tools.toolAttackLevel` table.
/// Matching is ASCII-case-insensitive; unknown tools default to level 1.
pub fn tool_attack_level(name: &str) -> i32 {
    PICKAXES
        .iter()
        .chain(AXES)
        .find(|tool| tool.name.eq_ignore_ascii_case(name))
        .and_then(|tool| tool.wield_attack)
        .unwrap_or(1)
}

/// Frozen `canWieldTool`: compare Attack against `toolAttackLevel`.
pub fn can_wield_tool(name: &str, attack: i32) -> bool {
    attack >= tool_attack_level(name)
}
