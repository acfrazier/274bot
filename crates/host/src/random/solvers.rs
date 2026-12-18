//! Pure solvers for the Lost City randoms (guardian spec
//! `2026-09-01-random-event-guardian-design.md`): the genie-lamp skill
//! table, the mime emote-answer table and the strange-box cube parts.

use super::{IDS, LAMP_OBJ};
use api::random::RandomKind;
use api::snapshot::{GameSnapshot, StatView};

/// Whether the lamp dialogue offers `skill` (case and surrounding space
/// ignored): the values a profile's `lamp_skill` can usefully hold.
pub fn is_lamp_skill(skill: &str) -> bool {
    lamp_skill_button(skill).is_some()
}

/// xplamp.if button id for the vault `lamp_skill` (default `"strength"`
/// → 2813). Unknown skills → `None` (fail-closed: no click).
pub fn lamp_skill_button(skill: &str) -> Option<i32> {
    let want = skill.trim().to_lowercase();
    IDS.lamp_if_skills
        .iter()
        .position(|s| *s == want.as_str())
        .map(|i| IDS.lamp_if_first + i as i32)
}

/// Genie lamps held: the stacked count of obj 2528 across the inventory.
pub fn lamp_count(snap: &GameSnapshot) -> i32 {
    snap.inv_count(LAMP_OBJ)
}

/// Whether the pack holds the genie lamp (obj 2528).
pub fn lamp_held(snap: &GameSnapshot) -> bool {
    lamp_count(snap) > 0
}

/// The client's stat slot named `skill` (the client's own skill names,
/// the same strings the xplamp buttons carry).
pub fn stat_by_name<'a>(snap: &'a GameSnapshot, skill: &str) -> Option<&'a StatView> {
    let want = skill.trim();
    snap.stats()
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(want))
}

/// Whether the redeemed skill's reward landed: the stat advanced past the
/// baseline captured when Confirm went out (the `xplamp_confirm`
/// `stat_advance`). The confirm packet, a closed interface and a consumed
/// lamp are all not the reward.
pub fn reward_landed(snap: &GameSnapshot, skill: &str, baseline: Option<(i32, i32)>) -> bool {
    let Some((xp, base)) = baseline else {
        return false;
    };
    stat_by_name(snap, skill).is_some_and(|s| s.xp > xp || s.base > base)
}

/// Mime anim seq → answer index; unknown → `None`.
pub fn mime_answer(seq: i32) -> Option<usize> {
    IDS.mime_emote_by_seq
        .iter()
        .find(|(emote_seq, _)| *emote_seq == seq)
        .map(|(_, answer)| *answer)
}

/// Strange-box cube part model id → (shape, colour); unknown → `None`.
fn cube_part(id: i32) -> Option<(&'static str, &'static str)> {
    IDS.cube_parts
        .iter()
        .find(|(part_id, _, _)| *part_id == id)
        .map(|(_, shape, colour)| (*shape, *colour))
}

/// Which of the three cube models answers the question (rs2b0t
/// `solveCube`): "What colour is the X?" picks the model whose shape is
/// X, "Which shape is X?" the model whose colour is X, in answer-button
/// order. An unknown model or unrecognised question → `None` (no click).
/// Names compare case- and spacing-insensitively: the local engine asks
/// about the "Half Moon" while the public rs2b2t server asks about the
/// "Halfmoon".
pub fn solve_cube(question: &str, models: [Option<i32>; 3]) -> Option<usize> {
    let parts: [Option<(&str, &str)>; 3] = models.map(|id| id.and_then(cube_part));
    if parts.iter().any(Option::is_none) {
        return None;
    }
    let q = question.trim().to_lowercase();
    if let Some(shape) = q
        .strip_prefix("what colour is the ")
        .and_then(|r| r.strip_suffix('?'))
    {
        return parts
            .iter()
            .position(|p| same_name(p.expect("checked above").0, shape));
    }
    if let Some(colour) = q
        .strip_prefix("which shape is ")
        .and_then(|r| r.strip_suffix('?'))
    {
        return parts
            .iter()
            .position(|p| same_name(p.expect("checked above").1, colour));
    }
    None
}

/// Whether two cube names match, ignoring ASCII case and whitespace.
fn same_name(a: &str, b: &str) -> bool {
    fn letters(s: &str) -> impl Iterator<Item = char> + '_ {
        s.chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
    }
    letters(a).eq(letters(b))
}

/// Whether the local player stands on the mime stage square.
pub fn on_mime_square(snap: &GameSnapshot) -> bool {
    snap.tile()
        .and_then(|(x, z, level)| api::random::trapped_area(x, z, level))
        == Some(RandomKind::Mime)
}
