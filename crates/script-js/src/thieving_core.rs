//! Shared thieving action names and level check used by `script-js` selected facts.

pub const PICKPOCKET: &str = "Pickpocket";
pub const STEAL_FROM: &str = "Steal-from";

pub fn level_ready(effective: Option<i32>, required: i32) -> Option<bool> {
    effective.map(|level| level >= required)
}
