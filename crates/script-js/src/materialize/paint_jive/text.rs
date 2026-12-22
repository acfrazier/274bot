//! The text-only paint ops: the frame accent and byline, the combat skill
//! list, the formatters, short skill names and `wrapText`.

use super::format::{fmt_duration, fmt_xp_hr};
use super::js::{js_f64, js_string_array_value};
use super::wrap::wrap_text;
use super::{COMBAT_SKILLS, JIVE_ACCENT, JIVE_BYLINE};
use crate::js_engine::{CallArgs, Scope, Val};
use crate::materialize::js_values::{js_string, js_string_arg};

/// The short label each skill takes on a level row. Skills not listed keep
/// their own name.
const SKILL_SHORT: &[(&str, &str)] = &[
    ("woodcutting", "WC"),
    ("firemaking", "FM"),
    ("fishing", "Fish"),
    ("cooking", "Cook"),
    ("mining", "Mine"),
    ("attack", "Att"),
    ("strength", "Str"),
    ("defence", "Def"),
    ("hitpoints", "HP"),
    ("ranged", "Range"),
    ("magic", "Mage"),
    ("prayer", "Pray"),
    ("crafting", "Craft"),
    ("smithing", "Smith"),
    ("herblore", "Herb"),
    ("agility", "Agil"),
    ("thieving", "Thief"),
    ("fletching", "Fletch"),
    ("runecraft", "RC"),
];

pub(super) fn run<'js>(
    scope: &Scope<'js>,
    args: CallArgs<'js>,
    op: &str,
) -> Result<Val<'js>, String> {
    match op {
        "accent" => js_string(scope, JIVE_ACCENT),
        "byline" => js_string(scope, JIVE_BYLINE),
        "combatSkills" => js_string_array_value(scope, COMBAT_SKILLS),
        "fmtDuration" => {
            let mins = js_f64(scope, args.get(scope, 1), 0.0);
            js_string(scope, &fmt_duration(mins))
        }
        "fmtXpHr" => {
            let gained = js_f64(scope, args.get(scope, 1), 0.0);
            let mins = js_f64(scope, args.get(scope, 2), 0.0);
            js_string(scope, &fmt_xp_hr(gained, mins))
        }
        "paintSkillShort" => {
            let skill = js_string_arg(scope, &args.get(scope, 1));
            js_string(scope, paint_skill_short(&skill))
        }
        "wrapText" => {
            let text = js_string_arg(scope, &args.get(scope, 1));
            let cols = js_f64(scope, args.get(scope, 2), 0.0);
            let indent = js_f64(scope, args.get(scope, 3), 0.0);
            let lines = wrap_text(&text, cols, indent);
            js_string_array_value(scope, &lines)
        }
        other => Err(format!("unknown paint jive op {other}")),
    }
}

/// The short label for a skill, or the skill's own name when it has none.
pub(super) fn paint_skill_short(skill: &str) -> &str {
    SKILL_SHORT
        .iter()
        .find(|&&(name, _)| name == skill)
        .map_or(skill, |&(_, short)| short)
}
