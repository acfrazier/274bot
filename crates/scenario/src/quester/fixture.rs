//! The fixture documents and the Start receipt validation.

use super::profiles::{FixtureLoadout, TestProfile};
use crate::{Scenario, Step};
use api::game_data::SelectedGameData;
use api::selected::SkillMinimum;
use api::snapshot::{GameSnapshot, StatView, WorldTile};
use client::client::skill::Skill;
use script::quester::path::{PathDocument, QuestLoadoutDocument, QuestRequirementKindDocument};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// Inputs shared by the headless Path cell and the headed catalog scenario.
pub struct QuesterPathFixture<'a> {
    pub name: &'static str,
    pub quest_display: &'static str,
    pub path: &'a PathDocument,
    pub selected: &'a SelectedGameData,
    pub stage: Option<&'a str>,
    pub loadout: Option<FixtureLoadout<'a>>,
    pub extra_items: &'a [(&'a str, i32)],
    pub skills: &'a [(&'a str, i32)],
    pub seed_vars: &'a [(&'a str, i32)],
    pub stand: WorldTile,
    pub before_relog: Vec<Step>,
}
/// Scenario ownership is independent of the cloneable Start observation.
pub struct QuesterFixture {
    pub scenario: Scenario,
    pub start_settings: Map<String, Value>,
    pub seed: QuesterSeed,
    pub seed_commands: Vec<String>,
}

/// Keep this receipt with the live observations. `stats` is the planned
/// profile; [`Self::observe_start`] proves what actually landed.
#[derive(Debug, Clone)]
pub struct QuesterSeed {
    pub profile: TestProfile,
    pub stats: Vec<SkillMinimum>,
    /// Seed-file skill levels already merged into `stats`.
    pub skills: Vec<SkillMinimum>,
    pub loadout: Option<QuestLoadoutDocument>,
    pub stand: WorldTile,
    pub(super) expected_inventory: Vec<(i32, i32)>,
    pub(super) expected_equipment: Vec<i32>,
}

impl QuesterSeed {
    /// Call immediately before the harness emits Start. A stale, higher
    /// stat or a missing/refused kit cannot turn into invented TestedStats.
    pub fn observe_start(&self, snapshot: &GameSnapshot) -> Result<Value, String> {
        validate_start_seed_with(
            snapshot,
            &self.stats,
            &self.expected_inventory,
            &self.expected_equipment,
            false,
        )?;
        validate_start_stand(snapshot.tile(), self.stand)?;
        Ok(self.start_receipt(snapshot))
    }

    /// [`Self::observe_start`] for a cell whose Start tile is inside an
    /// aggressive NPC's hunt range: a hit that landed first may leave the
    /// hitpoints below the seeded level. Every other stat, the carried items
    /// and the worn kit are checked exactly as in `observe_start`. The tile is
    /// not checked here; the caller states how far the fixture may have moved.
    pub fn observe_start_after_hit(&self, snapshot: &GameSnapshot) -> Result<Value, String> {
        validate_start_seed_with(
            snapshot,
            &self.stats,
            &self.expected_inventory,
            &self.expected_equipment,
            true,
        )?;
        if snapshot.tile().is_none() {
            return Err("fixture Start observed no local tile".into());
        }
        Ok(self.start_receipt(snapshot))
    }

    fn start_receipt(&self, snapshot: &GameSnapshot) -> Value {
        let (x, z, level) = snapshot.tile().expect("validated fixture tile");
        let observed: Vec<_> = self
            .stats
            .iter()
            .map(|minimum| {
                let stat = stat_row(snapshot, minimum);
                json!({"skill": minimum.skill, "base": stat.base, "effective": stat.effective})
            })
            .collect();
        let mut receipt = json!({"profile": self.profile, "stats": observed,
            "loadout": self.loadout, "inventory": self.expected_inventory,
            "equipment": self.expected_equipment, "tile": {"x": x, "z": z, "level": level}});
        if !self.skills.is_empty() {
            receipt["seeded_skills"] = json!(self.skills);
        }
        receipt
    }
}

/// The snapshot's row for one planned minimum.
fn stat_row<'a>(snapshot: &'a GameSnapshot, minimum: &SkillMinimum) -> &'a StatView {
    snapshot
        .stats()
        .iter()
        .find(|stat| stat.index == i32::from(minimum.skill))
        .expect("validated fixture stat")
}

fn validate_start_stand(tile: Option<(i32, i32, i32)>, stand: WorldTile) -> Result<(), String> {
    crate::named_predicates::validate_quester_start_stand(tile, stand)
}

fn validate_start_seed_with(
    snapshot: &GameSnapshot,
    stats: &[SkillMinimum],
    inventory: &[(i32, i32)],
    equipment: &[i32],
    hitpoints_may_be_hurt: bool,
) -> Result<(), String> {
    crate::named_predicates::validate_quester_start_seed_with(
        snapshot,
        stats,
        inventory,
        equipment,
        hitpoints_may_be_hurt,
    )
}

pub(super) fn stats_for(
    path: &PathDocument,
    profile: TestProfile,
) -> Result<Vec<SkillMinimum>, String> {
    let mut levels = BTreeMap::from([
        (0, profile.combat_level()),
        (1, profile.combat_level()),
        (2, profile.combat_level()),
        (3, profile.combat_level()),
        (4, profile.combat_level()),
        (5, 43),
        (6, profile.combat_level()),
    ]);
    let header = path
        .quest
        .as_ref()
        .ok_or("qualification Path has no quest header")?;
    for requirement in &header.requirements {
        let QuestRequirementKindDocument::Skill { skill, level } = &requirement.kind else {
            continue;
        };
        let index = Skill::names
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(skill))
            .ok_or_else(|| format!("unknown fixture skill {skill}"))? as u8;
        if !(1..=99).contains(level) {
            return Err("malformed fixture Skill level".into());
        }
        levels
            .entry(index)
            .and_modify(|floor| *floor = (*floor).max(*level))
            .or_insert(*level);
    }
    Ok(levels
        .into_iter()
        .map(|(skill, level)| SkillMinimum { skill, level })
        .collect())
}

/// Lay seed-file skill levels over the planned profile stats. A seed level
/// replaces the profile level for that skill. Returns the seeded minimums.
pub(super) fn apply_skill_seeds(
    stats: &mut Vec<SkillMinimum>,
    skills: &[(&str, i32)],
) -> Result<Vec<SkillMinimum>, String> {
    let mut seeded: Vec<SkillMinimum> = Vec::with_capacity(skills.len());
    for (name, level) in skills {
        let index = Skill::names
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("unknown seed skill {name:?}"))? as u8;
        if !(1..=99).contains(level) {
            return Err(format!("seed skill {name:?} level {level} is outside 1-99"));
        }
        if seeded.iter().any(|done| done.skill == index) {
            return Err(format!("duplicate seed skill {name:?}"));
        }
        let level = *level as u16;
        seeded.push(SkillMinimum {
            skill: index,
            level,
        });
        match stats.iter_mut().find(|stat| stat.skill == index) {
            Some(stat) => stat.level = level,
            None => stats.push(SkillMinimum {
                skill: index,
                level,
            }),
        }
    }
    stats.sort_by_key(|stat| stat.skill);
    Ok(seeded)
}
