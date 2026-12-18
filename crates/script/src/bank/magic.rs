//! Shared fire-staff selection for banked magic scripts.

use crate::bank::ops::same_name;
use api::game_data::{SelectedGameData, StaffFact};

pub const NATURE_RUNE: &str = "Nature rune";
pub const FIRE_STAFF: &str = "Staff of fire";

/// `FIRE_STAVES` (`api/magic/fireStaves.ts:6-11`): Staff of fire first, then other selected
/// staffs that supply a fire rune (the engine's staff table, `skill_magic/scripts/magic.rs2:53-87`)
/// sorted by name. Without selected content only Staff of fire is available.
pub fn fire_staves(data: Option<&SelectedGameData>) -> Vec<String> {
    let mut staves = vec![FIRE_STAFF.to_owned()];
    if let Some(data) = data {
        let mut others: Vec<&str> = data
            .staves()
            .iter()
            .filter(|staff| is_other_fire_staff(staff))
            .map(|staff| staff.name.as_str())
            .collect();
        others.sort_unstable();
        staves.extend(others.into_iter().map(str::to_owned));
    }
    staves
}

fn is_other_fire_staff(staff: &StaffFact) -> bool {
    !same_name(&staff.name, FIRE_STAFF)
        && staff
            .runes
            .iter()
            .any(|rune| same_name(&rune.name, "fire rune"))
}

/// Return the first candidate accepted by `matches`, without changing candidate or callback order.
pub fn first_matching_staff<E>(
    staves: &[String],
    mut matches: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Option<&str>, E> {
    for staff in staves {
        if matches(staff)? {
            return Ok(Some(staff.as_str()));
        }
    }
    Ok(None)
}
