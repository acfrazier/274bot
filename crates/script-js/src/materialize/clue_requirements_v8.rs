//! Clue requirements: the quests and skill levels a clue step needs, and
//! whether its destination is wilderness (rs2b0t
//! `src/bot/api/ai/clues/requirements.ts:7-26`).
//!
//! The destination is the selected clue row's own `trail_coord` (the clue
//! engine's coordinate fact), else its selected talk step's unique spawn; the
//! wilderness verdict is the slot's wilderness rule at that tile. Both agree
//! with the upstream `CLUE_DB`/`TALK_ANCHORS` verdict on every upstream row
//! against the 289 content (no wilderness dig differs).

use super::{callback_v8 as cb, value_v8};
use crate::scene::selected_data::{self, GAME_DATA_UNAVAILABLE};
use api::game_data::SelectedGameData;
use api::WorldTile;
use script::clue::trail_coord_tile;
use serde::Serialize;
use std::collections::BTreeMap;

type Value<'s> = v8::Local<'s, v8::Value>;
type Args<'s> = v8::FunctionCallbackArguments<'s>;

/// Quest-sealed clues, display names as the journal reads them
/// (clueGates.ts:15-19; 289 quest roster `Regicide`).
const GATES: [(i32, &str); 3] = [(3564, "Regicide"), (3560, "Regicide"), (3562, "Regicide")];
/// Kharazi jungle sextant steps (requirements.ts:17; 289 `obj.pack` 3532-3536).
const LEGENDS: [i32; 3] = [3532, 3534, 3536];
const LEGENDS_QUEST: &str = "Legends Quest";
/// The Plague City map step (requirements.ts:18).
const BIOHAZARD_CLUE: i32 = 3522;
const BIOHAZARD: &str = "Biohazard";
/// The two sextant steps behind the agility shortcut (requirements.ts:19).
const AGILITY_CLUES: [i32; 2] = [3526, 3528];
const AGILITY_LEVEL: i32 = 15;

#[derive(Default, Serialize)]
struct Needs {
    quests: Vec<&'static str>,
    skills: BTreeMap<&'static str, i32>,
}

fn needs(id: Option<i32>) -> Needs {
    let mut needs = Needs::default();
    let Some(id) = id else { return needs };
    if let Some((_, quest)) = GATES.iter().find(|(gated, _)| *gated == id) {
        needs.quests.push(quest);
    }
    if LEGENDS.contains(&id) {
        needs.quests.push(LEGENDS_QUEST);
    }
    if id == BIOHAZARD_CLUE {
        needs.quests.push(BIOHAZARD);
    }
    if AGILITY_CLUES.contains(&id) {
        needs.skills.insert("agility", AGILITY_LEVEL);
    }
    needs
}

#[derive(Serialize)]
struct Requirements {
    #[serde(flatten)]
    needs: Needs,
    wilderness: bool,
}

/// The clue step's destination tile in selected content, if it has one.
fn destination(data: &SelectedGameData, id: i32) -> Result<Option<WorldTile>, &'static str> {
    let rows = data.trails().ok_or("selected clue rows are unavailable")?;
    let from_row = rows
        .rows
        .iter()
        .find(|row| row.id == id && row.role == "clue")
        .and_then(trail_coord_tile);
    Ok(from_row.or_else(|| talk_spawn_tile(data, id)))
}

/// The unique talk step's spawn tile for `id`, if the selected talk key has one.
fn talk_spawn_tile(data: &SelectedGameData, id: i32) -> Option<WorldTile> {
    let spawn = data
        .talk_key()?
        .talk
        .iter()
        .find(|talk| talk.id == id)?
        .spawn
        .as_ref()?;
    Some(WorldTile {
        x: spawn.x,
        z: spawn.z,
        level: spawn.plane,
    })
}

/// The id as a JS number that is a whole `i32`; anything else names no clue.
fn clue_id(value: Value<'_>) -> Option<i32> {
    let number = v8::Local::<v8::Number>::try_from(value).ok()?.value();
    (number.fract() == 0.0 && number >= f64::from(i32::MIN) && number <= f64::from(i32::MAX))
        .then_some(number as i32)
}

fn materialize<'s, T: Serialize + ?Sized>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &T,
) -> cb::JsResult<'s, Value<'s>> {
    value_v8::to_v8(scope, value).map_err(|err| cb::type_error(scope, &err.to_string()))
}

/// `clueRequirements(id)` and `missingClueRequirements(id, state)`.
pub(crate) fn requirements<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: Args<'s>,
    rv: v8::ReturnValue,
    wilderness: &dyn script::surface::WildernessLevels,
) {
    let result = requirements_result(scope, &args, wilderness);
    cb::finish(scope, rv, result);
}

fn requirements_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &Args<'s>,
    wilderness: &dyn script::surface::WildernessLevels,
) -> cb::JsResult<'s, Value<'s>> {
    let operation = cb::to_string(scope, args.get(0))?;
    let id = clue_id(args.get(1));
    match operation.as_str() {
        "requirements" => requirements_value(scope, id, wilderness),
        "missing" => missing_value(scope, id, args.get(2)),
        _ => Err(cb::not_impl(scope, "clue requirements operation")),
    }
}

/// `clueRequirements(id)`: the needs and whether the destination is wilderness.
fn requirements_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: Option<i32>,
    wilderness: &dyn script::surface::WildernessLevels,
) -> cb::JsResult<'s, Value<'s>> {
    let in_wilderness = match id {
        Some(id) => {
            let data = selected_data::selected_data()
                .ok_or_else(|| cb::not_impl(scope, GAME_DATA_UNAVAILABLE))?;
            destination(&data, id)
                .map_err(|message| cb::not_impl(scope, message))?
                .is_some_and(|tile| wilderness.level(tile) > 0)
        }
        None => false,
    };
    materialize(
        scope,
        &Requirements {
            needs: needs(id),
            wilderness: in_wilderness,
        },
    )
}

/// `missingClueRequirements(id, state)`: the quests not done and the skill
/// levels below their need, read from `state`.
fn missing_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: Option<i32>,
    state: Value<'s>,
) -> cb::JsResult<'s, Value<'s>> {
    let required = needs(id);
    let mut quests = Vec::new();
    for quest in required.quests {
        let done = cb::get(scope, state, "quests")?;
        let done = cb::get(scope, done, quest)?;
        if !cb::truthy(scope, done) {
            quests.push(quest);
        }
    }
    let mut skills = BTreeMap::new();
    for (skill, level) in required.skills {
        let levels = cb::get(scope, state, "levels")?;
        let mut have = cb::get(scope, levels, skill)?;
        if have.is_null_or_undefined() {
            have = cb::num(scope, 1.0);
        }
        let need = cb::num(scope, f64::from(level));
        if cb::lt(scope, have, need)? {
            skills.insert(skill, level);
        }
    }
    materialize(scope, &Needs { quests, skills })
}
