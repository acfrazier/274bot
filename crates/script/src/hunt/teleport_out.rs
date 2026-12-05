//! The pure half of the `hunt-teleport-out` family: the frozen
//! `escapeShortfall` rule. The machine row (the `Family` in
//! `crates/script-js/src/compat/hunt/teleport_out.rs`) owns the cast retry
//! loop, the door window and the Teleport child; this is the decision it
//! shares with the bank and leave steppers.

use crate::hunt::scene::{with_scene, Item};

/// Frozen `escapeShortfall`: why the escape cannot be cast from the posted
/// magic level and pack, or `None`. `runes` are the per-cast counts.
pub fn escape_shortfall(level: i32, runes: &[(String, i32)]) -> Option<String> {
    let (magic, held) = with_scene(|scene| {
        let session = scene.since_login();
        let magic = session
            .stats()
            .and_then(|skills| skills.magic)
            .map_or(0, |skill| skill.base);
        let held: Vec<i32> = runes
            .iter()
            .map(|(rune, _)| {
                session
                    .inv()
                    .map(|rows: Vec<Item>| {
                        rows.iter()
                            .filter(|row| {
                                row.name
                                    .as_deref()
                                    .is_some_and(|name| name.eq_ignore_ascii_case(rune))
                            })
                            .map(|row| row.count.max(0))
                            .sum()
                    })
                    .unwrap_or(0)
            })
            .collect();
        (magic, held)
    });
    if magic < level {
        return Some(format!("magic {magic} is below the {level} it needs"));
    }
    let short: Vec<&str> = runes
        .iter()
        .zip(&held)
        .filter(|((_, need), have)| *have < need)
        .map(|((rune, _), _)| rune.as_str())
        .collect();
    (!short.is_empty()).then(|| format!("no {}", short.join(" and ")))
}
