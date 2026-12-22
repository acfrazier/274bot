//! The `QUESTS` array of rs2b0t's `api/ai/quests/data/quests.js`, built from the
//! selected content (`crate::compat_quests`).
//!
//! One native call builds the whole array once, when the module is first
//! imported.

use super::callback_v8 as cb;
use crate::compat_quests::{compat_quests, CompatQuest, CompatRequirements};
use crate::js_engine::{CallArgs, JsResult, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
use crate::scene::selected_data;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_quest_records", callback)
}

/// Without selected quest content there are no records. The module is evaluated whenever a card's
/// module graph keeps it, including isolates that run with no content, so this does not throw.
fn callback<'js>(scope: &mut Scope<'js>, _args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let quests = selected_data::selected_data()
        .and_then(|selected| compat_quests(&selected))
        .unwrap_or_default();
    let mut rows = Vec::with_capacity(quests.len());
    for quest in &quests {
        rows.push(record(scope, quest)?);
    }
    Ok(scope.new_array_from(&rows)?.into_val())
}

fn record<'js>(scope: &Scope<'js>, quest: &CompatQuest) -> JsResult<'js, Val<'js>> {
    let mut fields = vec![
        ("id", cb::string(scope, &quest.id)),
        ("name", cb::string(scope, &quest.name)),
        ("questPoints", scope.num(f64::from(quest.quest_points))),
    ];
    if let Some(requirements) = &quest.requirements {
        fields.push(("requirements", requirements_object(scope, requirements)?));
    }
    cb::object(scope, &fields)
}

/// Only the requirements the Path states, in the order the catalog's type lists them.
fn requirements_object<'js>(
    scope: &Scope<'js>,
    requirements: &CompatRequirements,
) -> JsResult<'js, Val<'js>> {
    let mut fields = Vec::with_capacity(3);
    if let Some(points) = requirements.min_quest_points {
        fields.push(("minQuestPoints", scope.num(f64::from(points))));
    }
    if !requirements.quests.is_empty() {
        let names: Vec<_> = requirements
            .quests
            .iter()
            .map(|name| cb::string(scope, name))
            .collect();
        fields.push(("quests", scope.new_array_from(&names)?.into_val()));
    }
    if !requirements.skills.is_empty() {
        let mut gates = Vec::with_capacity(requirements.skills.len());
        for (skill, level) in &requirements.skills {
            gates.push(cb::object(
                scope,
                &[
                    ("skill", cb::string(scope, skill)),
                    ("level", scope.num(f64::from(*level))),
                ],
            )?);
        }
        fields.push(("skills", scope.new_array_from(&gates)?.into_val()));
    }
    cb::object(scope, &fields)
}
