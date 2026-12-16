//! The world picker's shared view model: row labels, heading, and the
//! current-world guard both front ends build their popup from.

/// The row label for a world: `World {world}`.
pub fn world_row_label(world: u16) -> String {
    format!("World {world}")
}

/// The heading of the picker for `target`: `Switch world of ...`.
pub fn switch_world_heading(target: Option<&str>, marked: usize, shown: usize) -> String {
    match target {
        Some(name) => format!("Switch world of {name}"),
        None if marked > 0 => {
            let plural = if marked == 1 { "" } else { "s" };
            format!("Switch world of {marked} marked bot{plural}")
        }
        None => format!("Switch world of all {shown} shown"),
    }
}

/// Whether picking `world` while the target is on `current` is a no-op.
pub fn is_current_world(current: Option<u16>, world: u16) -> bool {
    current == Some(world)
}
