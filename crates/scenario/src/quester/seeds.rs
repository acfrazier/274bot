//! Stage inputs and the JSON seed document shared by the Path harnesses.

use super::fixture_build::command_step;
use super::profiles::{FixtureLoadout, StandardKit};
use crate::{Proof, Step};
use api::game_data::{QuestIdentityRow, SelectedGameData};
use api::snapshot::WorldTile;
use script::quester::path::PathDocument;
use serde::Deserialize;

/// Inputs for one sequence fixture. `identity` and `selected` must come from
/// the same selected revision. Stage values come from the Path's varp hints;
/// zero is never substituted for an absent/synthetic hint — a hint-less stage
/// (released Cook/Sheep/Rune/Romeo/Imp) needs an explicit operator seed via
/// [`quester_stage_with_seeds`].
pub struct QuesterStage<'a> {
    pub name: &'static str,
    /// Quest-tab display from selected content, not a journal title.
    pub quest_display: &'static str,
    pub path: &'a PathDocument,
    pub identity: &'a QuestIdentityRow,
    pub selected: &'a SelectedGameData,
    pub stage: &'a str,
    pub loadout: Option<FixtureLoadout<'a>>,
    pub extra_items: &'a [(&'a str, i32)],
    /// Skill levels that replace the profile level, from a seed file.
    pub skills: &'a [(&'a str, i32)],
    pub stand: WorldTile,
}

/// A real card-backed miniquest: explicit content variable seeds, no quest identity.
pub struct MiniquestStage<'a> {
    pub name: &'static str,
    pub path: &'a PathDocument,
    pub selected: &'a SelectedGameData,
    pub stage: &'a str,
    pub loadout: Option<FixtureLoadout<'a>>,
    pub extra_items: &'a [(&'a str, i32)],
    pub stand: WorldTile,
    pub seed_vars: &'a [(&'a str, i32)],
    pub proof: Proof,
}

pub(super) struct FixtureSeed<'a> {
    pub(super) name: &'static str,
    pub(super) path: &'a PathDocument,
    pub(super) selected: &'a SelectedGameData,
    pub(super) loadout: Option<FixtureLoadout<'a>>,
    pub(super) extra_items: &'a [(&'a str, i32)],
    pub(super) stand: WorldTile,
    pub(super) seed_vars: &'a [(&'a str, i32)],
    pub(super) skills: &'a [(&'a str, i32)],
    pub(super) proof: Proof,
}

/// Optional JSON input shared by the headless and headed Path harnesses.
#[derive(Debug, Deserialize)]
pub struct QuesterPathSeeds {
    pub stage: String,
    pub stand: [i32; 3],
    #[serde(default)]
    pub loadout: Option<QuesterPathLoadout>,
    #[serde(default)]
    pub extra_items: Vec<(String, i32)>,
    #[serde(default)]
    pub seed_vars: Vec<(String, i32)>,
    /// Skill name and level (1-99) that replace the profile level for that
    /// skill. The planned stats, and so the exact Start check, include them.
    #[serde(default)]
    pub skills: Vec<(String, i32)>,
    #[serde(default)]
    pub before_relog: Vec<String>,
    #[serde(default)]
    pub expect: Vec<String>,
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Debug, Deserialize)]
pub enum QuesterPathLoadout {
    #[serde(rename = "path")]
    Path(String),
    #[serde(rename = "standard")]
    Standard(String),
}

impl QuesterPathSeeds {
    pub fn fixture_loadout(&self) -> Result<Option<FixtureLoadout<'_>>, String> {
        self.loadout
            .as_ref()
            .map(|loadout| match loadout {
                QuesterPathLoadout::Path(key) => Ok(FixtureLoadout::Path(key)),
                QuesterPathLoadout::Standard(style) => match style.as_str() {
                    "melee" => Ok(FixtureLoadout::Standard(StandardKit::Melee)),
                    "magic" => Ok(FixtureLoadout::Standard(StandardKit::Magic)),
                    "ranged" => Ok(FixtureLoadout::Standard(StandardKit::Ranged)),
                    other => Err(format!("unknown standard kit {other:?}")),
                },
            })
            .transpose()
    }

    pub fn extra_item_refs(&self) -> Vec<(&str, i32)> {
        self.extra_items
            .iter()
            .map(|(item, quantity)| (item.as_str(), *quantity))
            .collect()
    }

    pub fn seed_var_refs(&self) -> Vec<(&str, i32)> {
        self.seed_vars
            .iter()
            .map(|(varp, value)| (varp.as_str(), *value))
            .collect()
    }

    pub fn skill_refs(&self) -> Vec<(&str, i32)> {
        self.skills
            .iter()
            .map(|(skill, level)| (skill.as_str(), *level))
            .collect()
    }

    pub fn before_relog_steps(&self) -> Vec<Step> {
        self.before_relog
            .iter()
            .cloned()
            .map(|command| {
                command_step(
                    "seed account state before the final relog",
                    command,
                    Proof::SideTabAvailable { index: 3 },
                )
            })
            .collect()
    }
}

pub fn parse_quester_path_seeds(text: &str, source: &str) -> Result<QuesterPathSeeds, String> {
    serde_json::from_str(text).map_err(|error| format!("parse {source}: {error}"))
}
