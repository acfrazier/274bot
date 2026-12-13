//! Predicates over the player: inventory counts, worn gear, skills, hitpoints, prayer and quest tabs.

use super::common::{resolve_obj, truth};
use super::predicate_scene::LevelArg;
use super::s2;
use crate::quester::compile::{CompileContext, CompileError, PredicateContext, PredicatePlan};
use api::selected::Truth;
use api::snapshot::QuestListStatus;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct ObjArg {
    /// Symbolic object config name resolved in selected game data.
    pub(super) obj: String,
}

pub(super) fn compile_has_item(
    arg: ObjArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(HasItem {
        id: resolve_obj(cx, &arg.obj)?,
    }))
}

pub(super) struct HasItem {
    pub(super) id: i32,
}

impl PredicatePlan for HasItem {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().inventory() {
            None => Truth::Unknown,
            Some(inv) => truth(
                inv.value
                    .iter()
                    .any(|item| item.def.id == self.id && item.count > 0),
            ),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct ColourArg {
    /// Symbolic quest config name.
    pub(super) quest: String,
    /// Desired tab colour state.
    pub(super) is: ColourIs,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(super) enum ColourIs {
    NotStarted,
    InProgress,
    Complete,
}

pub(super) fn compile_quest_colour(
    arg: ColourArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let facts = cx
        .quests
        .quest(&arg.quest)
        .map_err(|_| CompileError::code("unresolved-quest"))?;
    let want = match arg.is {
        ColourIs::NotStarted => QuestListStatus::NotStarted,
        ColourIs::InProgress => QuestListStatus::InProgress,
        ColourIs::Complete => QuestListStatus::Complete,
    };
    Ok(Arc::new(QuestColour {
        display: Arc::clone(&facts.display),
        want,
    }))
}

pub(super) struct QuestColour {
    pub(super) display: Arc<str>,
    pub(super) want: QuestListStatus,
}

impl PredicatePlan for QuestColour {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let snapshot = cx.cx.snapshot();
        let Some(rows) = snapshot.quest_statuses() else {
            return Truth::Unknown;
        };
        match rows
            .value
            .iter()
            .find(|row| row.name.eq_ignore_ascii_case(&self.display))
        {
            None => Truth::Unknown,
            Some(row) => truth(row.status() == self.want),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct CountArg {
    /// Symbolic object config name counted in the inventory.
    pub(super) obj: String,
    /// Required quantity; omitted uses 1. A progress quantity reads the latest journal count.
    #[serde(default)]
    pub(super) qty: Option<s2::QuantityDocument>,
}

pub(super) fn compile_item_count_at_least(
    arg: CountArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(CountAtLeast {
        id: resolve_obj(cx, &arg.obj)?,
        qty: s2::compile_quantity(arg.qty.unwrap_or(s2::QuantityDocument::Fixed(1)), cx)?,
    }))
}

pub(super) struct CountAtLeast {
    pub(super) id: i32,
    pub(super) qty: s2::QuantityPlan,
}

impl PredicatePlan for CountAtLeast {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let Some(qty) = self.qty.evaluate(cx) else {
            return Truth::Unknown;
        };
        match cx.cx.snapshot().inventory() {
            None => Truth::Unknown,
            Some(inv) => {
                let n: i32 = inv
                    .value
                    .iter()
                    .filter(|item| item.def.id == self.id)
                    .map(|item| item.count)
                    .sum();
                truth(n >= qty)
            }
        }
    }
}

pub(super) fn compile_worn(
    arg: ObjArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(Worn {
        id: resolve_obj(cx, &arg.obj)?,
    }))
}

pub(super) struct Worn {
    pub(super) id: i32,
}

impl PredicatePlan for Worn {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().equipment() {
            None => Truth::Unknown,
            Some(eq) => truth(eq.value.iter().any(|item| item.def.id == self.id)),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct SkillArg {
    /// Case-insensitive skill name.
    pub(super) skill: String,
    /// Minimum base level required.
    pub(super) level: i32,
}

pub(super) fn compile_skill_at_least(
    arg: SkillArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(SkillAtLeast {
        skill: Arc::from(arg.skill),
        level: arg.level,
    }))
}

pub(super) struct SkillAtLeast {
    pub(super) skill: Arc<str>,
    pub(super) level: i32,
}

impl PredicatePlan for SkillAtLeast {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().stats() {
            None => Truth::Unknown,
            Some(stats) => truth(stats.value.iter().any(|stat| {
                stat.name.eq_ignore_ascii_case(&self.skill) && stat.base >= self.level
            })),
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct FractionArg {
    /// Threshold fraction of current hitpoints divided by base hitpoints.
    pub(super) below: f32,
}

pub(super) fn compile_hp_fraction_below(
    arg: FractionArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(HpBelow { below: arg.below }))
}

pub(super) struct HpBelow {
    pub(super) below: f32,
}

impl PredicatePlan for HpBelow {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        match cx.cx.snapshot().stats() {
            None => Truth::Unknown,
            Some(stats) => {
                let Some(hp) = stats
                    .value
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case("hitpoints"))
                else {
                    return Truth::Unknown;
                };
                if hp.base <= 0 {
                    return Truth::Unknown;
                }
                truth((hp.effective as f32 / hp.base as f32) < self.below)
            }
        }
    }
}

pub(super) fn compile_prayer_points_at_least(
    arg: LevelArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    Ok(Arc::new(PrayerPointsAtLeast { level: arg.level }))
}

struct PrayerPointsAtLeast {
    level: i32,
}

impl PrayerPointsAtLeast {
    fn check(&self, stats: &[api::snapshot::StatView]) -> Truth {
        stats
            .iter()
            .find(|stat| stat.name.eq_ignore_ascii_case("prayer"))
            .map_or(Truth::Unknown, |stat| truth(stat.effective >= self.level))
    }
}

impl PredicatePlan for PrayerPointsAtLeast {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        cx.cx
            .snapshot()
            .stats()
            .map_or(Truth::Unknown, |stats| self.check(stats.value))
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct PrayerArg {
    /// Protection prayer whose overlay varp must read on.
    pub(super) prayer: ProtectPrayer,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
pub(super) enum ProtectPrayer {
    #[serde(rename = "protect_from_magic")]
    Magic,
    #[serde(rename = "protect_from_missiles")]
    Missiles,
    #[serde(rename = "protect_from_melee")]
    Melee,
}

impl ProtectPrayer {
    fn config_name(self) -> &'static str {
        match self {
            Self::Magic => "Protect from Magic",
            Self::Missiles => "Protect from Missiles",
            Self::Melee => "Protect from Melee",
        }
    }
}

pub(super) fn compile_prayer_active(
    arg: PrayerArg,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    let name = arg.prayer.config_name();
    let row = api::prayer::lookup(cx.selected, name)
        .ok_or_else(|| CompileError::code("unresolved-prayer").with_detail(name))?;
    Ok(Arc::new(PrayerActive { varp: row.varp }))
}

struct PrayerActive {
    varp: i32,
}

impl PredicatePlan for PrayerActive {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let Some(varps) = cx.cx.snapshot().varps() else {
            return Truth::Unknown;
        };
        let mut observation = api::prayer::PrayerObservation::empty();
        for row in varps.value.iter().filter(|row| row.index == self.varp) {
            observation.set_varp(row.index, row.value);
        }
        if observation.varp_observed(self.varp) {
            truth(observation.is_on(self.varp))
        } else {
            Truth::Unknown
        }
    }
}

#[cfg(test)]
#[path = "predicate_player_tests.rs"]
mod tests;
