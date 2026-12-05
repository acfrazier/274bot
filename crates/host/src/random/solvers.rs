//! Pure solvers for the Lost City randoms (guardian spec
//! `2026-09-01-random-event-guardian-design.md`): the genie-lamp skill
//! table, the mime emote-answer table and the strange-box cube parts.

use super::LAMP_OBJ;
use api::random::RandomKind;
use api::snapshot::{GameSnapshot, StatView};

/// First skill button (`attack`); `strength` is 2813, `fletching` is 2830.
const LAMP_IF_FIRST: i32 = 2812;
/// Skill names in xplamp.if component order (2812..=2830). The 274 and
/// 289 `xplamp.if` declare the nineteen `option` buttons in exactly this
/// order (`attack` → `fletching`), which is also rs2b0t's `LAMP_IF.skills`
/// map. `runecraft` is the 12th button; the client's own skill table
/// spells it `runecraft` (`Skill.names`). `slayer` has no lamp button.
const LAMP_IF_SKILLS: [&str; 19] = [
    "attack",
    "strength",
    "ranged",
    "magic",
    "defence",
    "hitpoints",
    "prayer",
    "agility",
    "herblore",
    "thieving",
    "crafting",
    "runecraft",
    "mining",
    "smithing",
    "fishing",
    "cooking",
    "firemaking",
    "woodcutting",
    "fletching",
];

/// Mime anim seq → answer index (rs2b0t `MIME_EMOTE_BY_SEQ`; the Lost
/// City `macro_event_mime` `case` order: cry, think, laugh, dance,
/// climb-rope, lean, glass-wall, glass-box). Unknown seq → `None`.
const MIME_EMOTE_BY_SEQ: [(i32, usize); 8] = [
    (860, 0),
    (857, 1),
    (861, 2),
    (866, 3),
    (1130, 4),
    (1129, 5),
    (1128, 6),
    (1131, 7),
];

/// Strange-box cube part model id → (shape, colour) (rs2b0t
/// `CUBE_PARTS`, all 15 shape×colour combos).
const CUBE_PARTS: [(i32, &str, &str); 15] = [
    (3063, "triangle", "red"),
    (3065, "triangle", "blue"),
    (3067, "triangle", "yellow"),
    (3069, "square", "red"),
    (3071, "square", "blue"),
    (3073, "square", "yellow"),
    (3075, "circle", "red"),
    (3077, "circle", "blue"),
    (3079, "circle", "yellow"),
    (3081, "star", "red"),
    (3083, "star", "blue"),
    (3085, "star", "yellow"),
    (3087, "half moon", "red"),
    (3089, "half moon", "blue"),
    (3091, "half moon", "yellow"),
];

/// Whether the lamp dialogue offers `skill` (case and surrounding space
/// ignored): the values a profile's `lamp_skill` can usefully hold.
pub fn is_lamp_skill(skill: &str) -> bool {
    lamp_skill_button(skill).is_some()
}

/// xplamp.if button id for the vault `lamp_skill` (default `"strength"`
/// → 2813). Unknown skills → `None` (fail-closed: no click).
pub fn lamp_skill_button(skill: &str) -> Option<i32> {
    let want = skill.trim().to_lowercase();
    LAMP_IF_SKILLS
        .iter()
        .position(|s| *s == want.as_str())
        .map(|i| LAMP_IF_FIRST + i as i32)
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
    MIME_EMOTE_BY_SEQ
        .iter()
        .find(|(emote_seq, _)| *emote_seq == seq)
        .map(|(_, answer)| *answer)
}

/// Strange-box cube part model id → (shape, colour); unknown → `None`.
fn cube_part(id: i32) -> Option<(&'static str, &'static str)> {
    CUBE_PARTS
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
