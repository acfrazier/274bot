//! The pure half of the `hunt-teleport-out` family: the frozen
//! `escapeShortfall` rule. The machine row (the `Family` in
//! `crates/script-js/src/compat/hunt/teleport_out.rs`) owns the cast retry
//! loop, the door window and the Teleport child; this is the decision it
//! shares with the bank and leave steppers.

use crate::hunt::scene::{with_scene, ItemRef, Pages};
use std::ops::ControlFlow;

/// Frozen `escapeShortfall`: why the escape cannot be cast from the posted
/// magic level and pack, or `None`. `runes` are the per-cast counts.
pub fn escape_shortfall(level: i32, runes: &[(String, i32)]) -> Option<String> {
    let (magic, held) = with_scene(|scene| {
        let session = scene.since_login();
        let magic = magic_level(session);
        let held = held_runes(session, runes);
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

/// The posted magic level, `0` when the session posts no skills.
fn magic_level(session: &dyn Pages) -> i32 {
    session
        .stats()
        .and_then(|skills| skills.magic)
        .map_or(0, |skill| skill.base)
}

/// The held count of each rune, summed over the session's pack.
fn held_runes(session: &dyn Pages, runes: &[(String, i32)]) -> Vec<i32> {
    let mut held = vec![0i32; runes.len()];
    session.for_each_inv(&mut |row| {
        add_rune_counts(row, runes, &mut held);
        ControlFlow::Continue(())
    });
    held
}

/// Add one inv row's counts to the runes its name matches.
fn add_rune_counts(row: ItemRef<'_>, runes: &[(String, i32)], held: &mut [i32]) {
    for (index, (rune, _)) in runes.iter().enumerate() {
        if row.name.is_some_and(|name| name.eq_ignore_ascii_case(rune)) {
            held[index] += row.count.max(0);
        }
    }
}
