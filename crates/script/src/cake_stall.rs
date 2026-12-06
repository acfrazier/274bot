//! Baker stall selection and restock helpers shared by runtime adapters.
//! Shared target facts stay in `api::cake_stall`.

use api::cake_stall::{BakerStall, StallLoc, CAKE_ITEM_NAMES};
use api::snapshot::WorldTile;

/// Neighborhood around the selected stall tile used to reject the other stall.
pub const TARGET_RADIUS: i32 = 3;
/// Frozen Baker stall API pacing value, shared with the steal machine.
pub const LOCKOUT_TICKS: i64 = 10;
/// Frozen `RESET_AFTER_REFUSALS` value from `cakeStallData.ts`.
pub const RESET_AFTER_REFUSALS: u32 = 3;
/// Frozen public patterns from `cakeStallData.ts`, in its lower-case form.
pub const CAKE_ITEMS: [&str; 3] = ["cake", "bread", "chocolate slice"];

/// The facts one Baker stall steal attempt observed, in precedence order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StealSignals {
    pub gained: bool,
    pub combat: bool,
    pub lockout_seen: bool,
    pub attempt_seen: bool,
}

/// Frozen `classifySteal` precedence (`cakeStallData.ts:23-36`).
pub fn classify_steal(signals: StealSignals) -> &'static str {
    let StealSignals {
        gained,
        combat,
        lockout_seen,
        attempt_seen,
    } = signals;
    if gained {
        "success"
    } else if combat {
        "caught"
    } else if lockout_seen {
        "lockout"
    } else if attempt_seen {
        "refused"
    } else {
        "timeout"
    }
}

/// Frozen `shouldReset` (`cakeStallData.ts:39-41`).
pub fn should_reset(consecutive_refusals: f64) -> bool {
    consecutive_refusals >= f64::from(RESET_AFTER_REFUSALS)
}

fn names_match(actual: Option<&str>, want: &str) -> bool {
    actual
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .is_some_and(|name| name.eq_ignore_ascii_case(want.trim()))
}

fn has_op(actions: &[&str], want: &str) -> bool {
    let want = want.trim();
    actions.iter().any(|action| {
        let action = action.trim();
        !action.is_empty() && action != "hidden" && action.eq_ignore_ascii_case(want)
    })
}

fn chebyshev(a: WorldTile, x: i32, z: i32, level: i32) -> i32 {
    if a.level != level {
        return i32::MAX;
    }
    (a.x - x).abs().max((a.z - z).abs())
}

/// Pick the matching Baker stall: name, steal op, selected loc id, and
/// neighborhood of the posted stall tile. Closest *qualifying* row wins.
/// Missing facts yield no target.
pub fn select_baker_stall<'a>(
    facts: Option<&BakerStall>,
    locs: &'a [StallLoc<'a>],
) -> Option<&'a StallLoc<'a>> {
    let facts = facts?;
    locs.iter()
        .filter(|loc| {
            loc.id == facts.loc_id
                && names_match(loc.name, facts.name)
                && has_op(loc.actions, facts.op)
                && chebyshev(facts.stall, loc.x, loc.z, loc.level) <= TARGET_RADIUS
        })
        .min_by_key(|loc| loc.distance)
}

/// Restock is owed only when the pack can still take stall food.
pub fn needs_cake_restock(carried: i32, target: Option<i32>, pack_full: bool) -> bool {
    if pack_full {
        return false;
    }
    carried < target.unwrap_or(1)
}

/// Frozen `countMatching` semantics: case-insensitive substring over the
/// posted cake-food patterns. Partials (`2/3 cake`, `Slice of cake`) count,
/// as do other names that merely contain a pattern (e.g. `Chocolate cake`).
pub fn counts_as_stall_food(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return false;
    }
    CAKE_ITEM_NAMES.iter().any(|want| {
        let want = want.trim();
        !want.is_empty() && contains_ascii_ci(name, want)
    })
}

/// `hay.to_ascii_lowercase().contains(needle)` for ASCII needles, without the copy.
fn contains_ascii_ci(hay: &str, needle: &str) -> bool {
    hay.as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}
