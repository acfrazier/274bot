//! Path-backed Quester qualification fixtures, never product gameplay.
//!
//! New Paths use [`quester_stage`] here. The older numeric
//! [`crate::quester_stage`] remains the low-level seed used by the shipped
//! S2 and combat/WalkGuard cells; their bespoke stat tuples are unchanged.
use crate::{start_compiled_step, Proof, Scenario, ScenarioSettings, Seed, Step, StepKind, Wait};
use api::game_data::{QuestIdentityRow, SelectedGameData};
use api::selected::ClientRevision;
use api::selected::SkillMinimum;
use api::snapshot::{GameSnapshot, WorldTile};
use client::client::skill::Skill;
use script::preparation::{self, PreparationInput, PreparationKind};
use script::quester::path::{
    LoadoutCarryDocument, PathDocument, QuestLoadoutDocument, QuestRequirementKindDocument,
};
use script::quester::registry::{self, FolderSource};
use serde::Deserialize;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Runtime controls for the live `quester_path` cell. `::speed` changes the
/// world-wide tick rate, so use it only with isolated Engine Q.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuesterFastSettings {
    pub tick_ms: Option<u32>,
    pub sustain_run: bool,
}

impl QuesterFastSettings {
    pub fn from_env() -> Result<Self, String> {
        let read = |name: &str| {
            std::env::var_os(name)
                .map(|value| {
                    value
                        .into_string()
                        .map_err(|_| format!("{name} must be UTF-8"))
                })
                .transpose()
        };
        Self::parse(
            read("QUESTER_TICK_MS")?.as_deref(),
            read("QUESTER_SUSTAIN_RUN")?.as_deref(),
        )
    }

    pub fn parse(tick_ms: Option<&str>, sustain_run: Option<&str>) -> Result<Self, String> {
        let tick_ms = tick_ms
            .map(|raw| -> Result<u32, String> {
                let value = raw
                    .trim()
                    .parse::<u32>()
                    .map_err(|error| format!("invalid QUESTER_TICK_MS {raw:?}: {error}"))?;
                if value < 300 {
                    return Err("QUESTER_TICK_MS must be at least 300".into());
                }
                Ok(value)
            })
            .transpose()?;
        let sustain_run = match sustain_run.map(str::trim) {
            None => tick_ms.is_some(),
            Some("0") => false,
            Some("1") => true,
            Some(value) => {
                return Err(format!("QUESTER_SUSTAIN_RUN must be 0 or 1, got {value:?}"))
            }
        };
        Ok(Self {
            tick_ms,
            sustain_run,
        })
    }
}

/// Apply the opt-in live harness levers to one `quester_path` scenario.
/// The shared runner confirms the speed change and restores 600ms on teardown.
pub fn apply_quester_fast_settings(scenario: &mut Scenario, settings: QuesterFastSettings) {
    if let Some(ms) = settings.tick_ms {
        scenario.settings.nav.engine_speed_ms = Some(ms);
        scenario.settings.teardown_world_speed_ms = Some(600);
        scenario.steps.insert(
            0,
            Step {
                name: "confirm quest world tick speed",
                kind: StepKind::Perform {
                    send: Box::new(|_, _| true),
                },
                wait: Wait {
                    arm: Proof::WorldSpeedChanged { ms },
                    budget_ticks: 80,
                },
            },
        );
    }
    if settings.sustain_run {
        scenario
            .settings
            .sustains
            .extend(crate::nav_energy_sustains());
    }
}

/// Qualification floor, not an eligibility gate or a claim of live PASS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TestProfile {
    Base40,
    Base60,
}

impl TestProfile {
    pub const fn combat_level(self) -> u16 {
        match self {
            Self::Base40 => 40,
            Self::Base60 => 60,
        }
    }
}

/// Add one row per authored quest, in release order. Move to Base60 only
/// when the operator names it or a recorded live run establishes the need.
/// `display` is the selected quest-tab display; fixture builds check it
/// against selected content, so drift fails closed instead of seeding the
/// wrong quest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuestFixtureProfile {
    pub quest: &'static str,
    pub display: &'static str,
    pub profile: TestProfile,
}

pub const FIXTURE_PROFILES: &[QuestFixtureProfile] = &[
    QuestFixtureProfile {
        quest: "cook",
        display: "Cook's Assistant",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "sheep",
        display: "Sheep Shearer",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "runemysteries",
        display: "Rune Mysteries Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "romeojuliet",
        display: "Romeo & Juliet",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "imp",
        display: "Imp Catcher",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "prince",
        display: "Prince Ali Rescue",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "hunt",
        display: "Pirate's Treasure",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "priest",
        display: "The Restless Ghost",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "vampire",
        display: "Vampire Slayer",
        profile: TestProfile::Base40,
    },
    // PATHS-OVERNIGHT folder Paths. Base40 unless the operator names Base60
    // or a recorded live run establishes the need.
    QuestFixtureProfile {
        quest: "arthur",
        display: "Merlin's Crystal",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "cog",
        display: "Clock Tower",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "death",
        display: "Death Plateau",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "demon",
        display: "Demon Slayer",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "desertrescue",
        display: "The Tourist Trap",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "doric",
        display: "Doric's Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "gobdip",
        display: "Goblin Diplomacy",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "hetty",
        display: "Witch's Potion",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "priestperil",
        display: "Priest in Peril",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "squire",
        display: "The Knight's Sword",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "drunkmonk",
        display: "Monk's Friend",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "hazeelcult",
        display: "Hazeel Cult",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "elena",
        display: "Plague City",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "druid",
        display: "Druidic Ritual",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "fluffs",
        display: "Gertrude's Cat",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "junglepotion",
        display: "Jungle Potion",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "seaslug",
        display: "Sea Slug Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "totem",
        display: "Tribal Totem",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "itexam",
        display: "Digsite Quest",
        profile: TestProfile::Base40,
    },
    // Operator-mandated Base60 quests (README, Q-RESET qualification floor).
    QuestFixtureProfile {
        quest: "dragon",
        display: "Dragon Slayer",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "ikov",
        display: "Temple of Ikov",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "upass",
        display: "Underground Pass",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "legends",
        display: "Legends Quest",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "elemental_workshop",
        display: "Elemental Workshop",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "horror",
        display: "Horror from the Deep",
        profile: TestProfile::Base60,
    },
    QuestFixtureProfile {
        quest: "blackarmgang",
        display: "Shield of Arrav",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "hero",
        display: "Hero's Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "barcrawl",
        display: "Alfred Grimhand's Barcrawl",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "fortress",
        display: "Black Knight's Fortress",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "haunted",
        display: "Ernest the Chicken",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "fishingcompo",
        display: "Fishing Contest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "zanaris",
        display: "Lost City",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "tree",
        display: "Tree Gnome Village",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "scorpcatcher",
        display: "Scorpion Catcher",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "itgronigen",
        display: "Observatory Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "grail",
        display: "Holy Grail",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "itwatchtower",
        display: "Watch Tower",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "biohazard",
        display: "Biohazard",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "murder",
        display: "Murder Mystery",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "ball",
        display: "Witch's House",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "chompybird",
        display: "Big Chompy Bird Hunting",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "mcannon",
        display: "Dwarf Cannon",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "crest",
        display: "Family Crest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "arena",
        display: "Fight Arena",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "grandtree",
        display: "The Grand Tree",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "zombiequeen",
        display: "Shilo Village",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "tbwt",
        display: "Tai Bwo Wannai Trio",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "druidspirit",
        display: "Nature Spirit",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "routequest",
        display: "In Search of the Myreque",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "troll",
        display: "Troll Stronghold",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "eadgar",
        display: "Eadgar's Ruse",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "troll_love",
        display: "Troll Romance",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "misc",
        display: "Throne of Miscellania",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "waterfall",
        display: "Waterfall Quest",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "sheepherder",
        display: "Sheep Herder",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "regicide",
        display: "Regicide",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "mortton",
        display: "Shades of Mortton",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "viking",
        display: "The Fremennik Trials",
        profile: TestProfile::Base40,
    },
    QuestFixtureProfile {
        quest: "mm",
        display: "Monkey Madness",
        profile: TestProfile::Base40,
    },
];

pub fn fixture_profile(quest: &str) -> Result<TestProfile, String> {
    fixture_row(quest).map(|row| row.profile)
}

/// The full harness row for a quest: static id, display and profile, so
/// env-driven cells need no allocation to satisfy fixture lifetimes.
pub fn fixture_row(quest: &str) -> Result<QuestFixtureProfile, String> {
    FIXTURE_PROFILES
        .iter()
        .find(|row| row.quest == quest)
        .copied()
        .ok_or_else(|| format!("no qualification profile for quest {quest}"))
}

/// The operator's three starting kits. These are item seeds, not permission
/// to raise stats to an item's wearing requirement. A Base40 ranged fixture
/// still has Ranged40; any refused black-d'hide/yew piece must be reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandardKit {
    Melee,
    Magic,
    Ranged,
}

pub fn standard_kit(style: StandardKit) -> QuestLoadoutDocument {
    let (worn, carry) = match style {
        StandardKit::Melee => (
            &[
                ("hat", "rune_full_helm"),
                ("torso", "rune_chainbody"),
                ("legs", "rune_platelegs"),
                ("lefthand", "rune_kiteshield"),
                ("righthand", "rune_scimitar"),
            ][..],
            &[][..],
        ),
        StandardKit::Magic => (
            &[("righthand", "staff_of_air")][..],
            &[("airrune", 600), ("chaosrune", 300)][..],
        ),
        StandardKit::Ranged => (
            &[
                ("torso", "black_dragonhide_body"),
                ("legs", "black_dragonhide_chaps"),
                ("hands", "black_dragon_vambraces"),
                ("righthand", "yew_shortbow"),
                ("quiver", "rune_arrow"),
            ][..],
            &[("rune_arrow", 300)][..],
        ),
    };
    QuestLoadoutDocument {
        worn: worn
            .iter()
            .map(|(slot, obj)| ((*slot).into(), (*obj).into()))
            .collect(),
        carry: carry
            .iter()
            .map(|(item, qty)| LoadoutCarryDocument {
                item: (*item).into(),
                qty: *qty,
            })
            .collect(),
    }
}

/// A fixture's loadout is either an actual named Path kit or one of the
/// operator's standard kits. None seeds no gear; it does not invent a kit.
#[derive(Debug, Clone, Copy)]
pub enum FixtureLoadout<'a> {
    Path(&'a str),
    Standard(StandardKit),
}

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

struct FixtureSeed<'a> {
    name: &'static str,
    path: &'a PathDocument,
    selected: &'a SelectedGameData,
    loadout: Option<FixtureLoadout<'a>>,
    extra_items: &'a [(&'a str, i32)],
    stand: WorldTile,
    seed_vars: &'a [(&'a str, i32)],
    skills: &'a [(&'a str, i32)],
    proof: Proof,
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
    expected_inventory: Vec<(i32, i32)>,
    expected_equipment: Vec<i32>,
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
                let stat = snapshot
                    .stats()
                    .iter()
                    .find(|stat| stat.index == i32::from(minimum.skill))
                    .expect("validated fixture stat");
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

fn stats_for(path: &PathDocument, profile: TestProfile) -> Result<Vec<SkillMinimum>, String> {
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
fn apply_skill_seeds(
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

fn command_step(name: &'static str, command: String, proof: Proof) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |client, _| api::interact::cheat(client, &command).is_sent()),
        },
        wait: Wait {
            arm: proof,
            budget_ticks: 100,
        },
    }
}

/// Jump to one authored stage, stage the exact qualification profile and
/// loadout, then Start. All cheats precede Start; the post-Start steps only
/// observe completion. Always relog after the seed, including permanent
/// non-transmitted varps, so quest-tab colours cannot be stale.
pub fn quester_stage(request: QuesterStage<'_>) -> Result<QuesterFixture, String> {
    quester_stage_with_seeds(request, &[])
}

/// [`quester_stage`] with explicit caller seeds for stages the Path does not
/// hint. The released Cook/Sheep/Rune/Romeo/Imp Paths carry no progress varp
/// hints; for those stages the caller must name the stage varp and value in
/// `seed_vars` (an operator seed recorded in `seed_commands`, never a
/// substituted zero). Stages with hints use the hint for the stage value and
/// `seed_vars` only for auxiliary seeds, as before.
pub fn quester_stage_with_seeds(
    request: QuesterStage<'_>,
    seed_vars: &[(&str, i32)],
) -> Result<QuesterFixture, String> {
    let role = request
        .path
        .roles
        .first()
        .filter(|_| request.path.roles.len() == 1)
        .ok_or("single-account fixture needs exactly one Path role")?;
    let stage_varp = request.identity.varp.as_str();
    build_quest_fixture(request, role, stage_varp, seed_vars)
}

/// Build a single-account fixture using the quest's declared qualification
/// profile for headed and headless Path runs. `stage: None` starts from a clean
/// quest account; an explicit stage uses the shared stage-seeding builder.
pub fn build_quester_path_fixture(
    request: QuesterPathFixture<'_>,
) -> Result<QuesterFixture, String> {
    let row = fixture_row(request.path.id.0.as_ref())?;
    if row.display != request.quest_display {
        return Err(format!(
            "{} fixture display {:?} differs from requested {:?}",
            request.path.id.0, row.display, request.quest_display
        ));
    }
    if request.path.kind != script::quester::path::PathKind::Quest
        || request.path.partner.is_some()
        || request.path.roles.len() != 1
    {
        return Err("Path fixture needs one single-account quest role".into());
    }
    let identity = request
        .selected
        .quest_identity()
        .and_then(|table| {
            table
                .rows
                .iter()
                .find(|row| row.id == request.path.id.0.as_ref())
        })
        .ok_or_else(|| format!("no quest identity row for {}", request.path.id.0))?;
    let mut fixture = if let Some(stage) = request.stage {
        quester_stage_with_seeds(
            QuesterStage {
                name: request.name,
                quest_display: request.quest_display,
                path: request.path,
                identity,
                selected: request.selected,
                stage,
                loadout: request.loadout,
                extra_items: request.extra_items,
                skills: request.skills,
                stand: request.stand,
            },
            request.seed_vars,
        )?
    } else {
        validate_path_identity(
            request.path,
            identity,
            request.selected,
            request.quest_display,
        )?;
        build_fixture(FixtureSeed {
            name: request.name,
            path: request.path,
            selected: request.selected,
            loadout: request.loadout,
            extra_items: request.extra_items,
            skills: request.skills,
            stand: request.stand,
            seed_vars: request.seed_vars,
            proof: Proof::QuestDone {
                name: request.quest_display,
            },
        })?
    };
    if !request.before_relog.is_empty() {
        let relog = fixture
            .scenario
            .steps
            .iter()
            .rposition(|step| matches!(step.kind, StepKind::Relog))
            .ok_or("Path fixture has no final relog")?;
        fixture
            .scenario
            .steps
            .splice(relog..relog, request.before_relog);
    }
    Ok(fixture)
}

/// Prepare one explicitly selected paired role; the shared pair runner starts both.
/// `stage_varp` names the pinned role's real content variable, not a synthetic identity.
pub fn quester_role_stage(
    request: QuesterStage<'_>,
    gang: script::quester::pair::Gang,
    stage_varp: &str,
    seed_vars: &[(&str, i32)],
) -> Result<QuesterFixture, String> {
    let declaration = request
        .path
        .partner
        .as_ref()
        .ok_or("role fixture needs a partner declaration")?;
    let declared = declaration
        .roles
        .iter()
        .find(|role| role.gang == gang)
        .ok_or("fixture gang is not declared by the Path")?;
    let role = request
        .path
        .roles
        .iter()
        .find(|role| role.role.as_ref() == Some(&declared.id))
        .ok_or("fixture role is not authored by the Path")?;
    let mut fixture = build_quest_fixture(request, role, stage_varp, seed_vars)?;
    fixture.start_settings.insert(
        "gang".into(),
        json!(match gang {
            script::quester::pair::Gang::Phoenix => "phoenix",
            script::quester::pair::Gang::BlackArm => "blackarm",
        }),
    );
    Ok(fixture)
}

fn validate_path_identity(
    path: &PathDocument,
    identity: &QuestIdentityRow,
    selected: &SelectedGameData,
    quest_display: &str,
) -> Result<(), String> {
    if path.id.0.as_ref() != identity.id || quest_display != identity.display {
        return Err("fixture Path/selected quest identity mismatch".into());
    }
    let selected_identity = selected
        .quest_identity()
        .and_then(|family| family.rows.iter().find(|row| row.id == identity.id))
        .ok_or("fixture quest identity is not in selected content")?;
    if selected_identity.varp != identity.varp
        || selected_identity.varp_id != identity.varp_id
        || selected_identity.display != identity.display
    {
        return Err("fixture quest identity differs from selected content".into());
    }
    Ok(())
}

fn validate_identity(request: &QuesterStage<'_>) -> Result<(), String> {
    validate_path_identity(
        request.path,
        request.identity,
        request.selected,
        request.quest_display,
    )
}

fn validate_stage(
    role: &script::quester::path::PathRoleDocument,
    stage: &str,
) -> Result<(), String> {
    if !role
        .sequences
        .iter()
        .any(|sequence| sequence.stage.0.as_ref() == stage)
    {
        return Err(format!("fixture stage {stage} has no sequence"));
    }
    Ok(())
}

/// Operator seed for a stage the Path does not hint. This is not a
/// substituted zero: the caller names the stage varp and value explicitly,
/// and the seed is recorded in `seed_commands` with every other cheat.
fn explicit_stage_seed(
    extra_vars: &[(&str, i32)],
    stage_varp: &str,
    stage: &str,
) -> Result<i32, String> {
    let mut explicit = extra_vars.iter().filter(|(varp, _)| *varp == stage_varp);
    let value = explicit
        .next()
        .ok_or_else(|| {
            format!("fixture stage {stage} has no varp hint; pass an explicit {stage_varp} seed")
        })?
        .1;
    if explicit.next().is_some() {
        return Err(format!(
            "fixture stage {stage} has contradictory explicit seeds"
        ));
    }
    Ok(value)
}

fn build_quest_fixture(
    request: QuesterStage<'_>,
    role: &script::quester::path::PathRoleDocument,
    stage_varp: &str,
    extra_vars: &[(&str, i32)],
) -> Result<QuesterFixture, String> {
    validate_identity(&request)?;
    validate_stage(role, request.stage)?;
    let progress = role
        .progress
        .as_ref()
        .ok_or("fixture Path has no progress program")?;
    let mut values = progress
        .rules
        .iter()
        .filter(|rule| rule.stage.0.as_ref() == request.stage)
        .filter_map(|rule| rule.varp);
    let (value, used_explicit) = match values.next() {
        Some(value) => {
            if values.any(|other| other != value) {
                return Err(format!(
                    "fixture stage {} has contradictory varp hints",
                    request.stage
                ));
            }
            (value, false)
        }
        // No authored hint (released Cook/Sheep/Rune/Romeo/Imp): accept one
        // explicit operator seed naming the stage varp, recorded below like
        // every other cheat. Anything else still fails closed.
        None => (
            explicit_stage_seed(extra_vars, stage_varp, request.stage)?,
            true,
        ),
    };
    let mut seed_vars = Vec::with_capacity(extra_vars.len() + 1);
    seed_vars.push((stage_varp, value));
    if used_explicit {
        // The explicit stage seed is already pushed; re-adding it would trip
        // the unique-alias check in `build_fixture`.
        seed_vars.extend(
            extra_vars
                .iter()
                .filter(|(varp, _)| *varp != stage_varp)
                .copied(),
        );
    } else {
        seed_vars.extend_from_slice(extra_vars);
    }
    build_fixture(FixtureSeed {
        name: request.name,
        path: request.path,
        selected: request.selected,
        loadout: request.loadout,
        extra_items: request.extra_items,
        skills: request.skills,
        stand: request.stand,
        seed_vars: &seed_vars,
        proof: Proof::QuestDone {
            name: request.quest_display,
        },
    })
}

/// The same qualification profile/loadout/Start proof as a quest, without a fake tab.
pub fn miniquest_stage(request: MiniquestStage<'_>) -> Result<QuesterFixture, String> {
    if request.path.kind != script::quester::path::PathKind::Miniquest
        || request.path.partner.is_some()
        || request.path.roles.len() != 1
    {
        return Err("miniquest fixture needs one real card-backed Path role".into());
    }
    validate_stage(&request.path.roles[0], request.stage)?;
    if request.seed_vars.is_empty() {
        return Err("miniquest fixture needs explicit content seeds".into());
    }
    build_fixture(FixtureSeed {
        name: request.name,
        path: request.path,
        selected: request.selected,
        loadout: request.loadout,
        extra_items: request.extra_items,
        skills: &[],
        stand: request.stand,
        seed_vars: request.seed_vars,
        proof: request.proof,
    })
}

fn build_fixture(request: FixtureSeed<'_>) -> Result<QuesterFixture, String> {
    let FixtureSeed {
        name,
        path,
        selected,
        loadout,
        extra_items,
        skills,
        stand,
        seed_vars,
        proof,
    } = request;
    if !(0..=16383).contains(&stand.x)
        || !(0..=16383).contains(&stand.z)
        || !(0..=3).contains(&stand.level)
    {
        return Err("fixture stand is outside world coordinates".into());
    }
    let profile = fixture_profile(path.id.0.as_ref())?;
    let mut stats = stats_for(path, profile)?;
    let seeded_skills = apply_skill_seeds(&mut stats, skills)?;
    let header = path
        .quest
        .as_ref()
        .ok_or("fixture Path has no quest header")?;
    let loadout = match loadout {
        None => None,
        Some(FixtureLoadout::Standard(style)) => Some(standard_kit(style)),
        Some(FixtureLoadout::Path(key)) => Some(
            header
                .loadouts
                .get(key)
                .ok_or_else(|| format!("fixture Path has no loadout {key}"))?
                .clone(),
        ),
    };
    let mut steps = crate::script_live_seed_steps();
    let mut seed_commands = Vec::new();
    {
        let mut push = |name, command: String, proof| {
            seed_commands.push(command.clone());
            steps.push(command_step(name, command, proof));
        };
        push(
            "reset qualification stats before seeding",
            "minme".into(),
            Proof::StatAtMost { id: 1, max: 1 },
        );
        push(
            "clear fixture equipment",
            "~clearinv worn".into(),
            Proof::SideTabAvailable { index: 3 },
        );
        push(
            "clear fixture inventory",
            "~clearinv".into(),
            Proof::SideTabAvailable { index: 3 },
        );
        for stat in &stats {
            // Proof::Stat slot 16 means run energy, not Agility. The full
            // direct-snapshot Await below checks every actual skill slot.
            push(
                "stage qualification skill",
                format!(
                    "setstat {} {}",
                    Skill::names[usize::from(stat.skill)],
                    stat.level
                ),
                Proof::SideTabAvailable { index: 3 },
            );
        }
        for (index, (varp, value)) in seed_vars.iter().enumerate() {
            if varp.is_empty()
                || !varp
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                || seed_vars[..index].iter().any(|(other, _)| other == varp)
            {
                return Err("fixture content variable must be a unique config alias".into());
            }
            push(
                "reset authored content stage",
                format!("setvar {varp} {value}"),
                Proof::SideTabAvailable { index: 3 },
            );
        }
    }
    let resolve = |name: &str| {
        let item = selected
            .item_by_alias(name)
            .or_else(|| {
                selected.items().iter().find(|item| {
                    item.name
                        .as_deref()
                        .is_some_and(|known| known.eq_ignore_ascii_case(name))
                })
            })
            .ok_or_else(|| format!("fixture item {name} is not in selected content"))?;
        let alias = item
            .alias
            .as_deref()
            .ok_or_else(|| format!("fixture item {name} has no config alias for give"))?;
        Ok::<_, String>((item, alias))
    };
    let mut expected_equipment = Vec::new();
    let mut inventory = BTreeMap::<i32, (&str, i32)>::new();
    if let Some(loadout) = &loadout {
        for name in loadout.worn.values() {
            let (item, alias) = resolve(name)?;
            let id = item.id;
            let command = format!("give {alias} 1");
            seed_commands.push(command.clone());
            steps.push(command_step(
                "seed qualification worn item",
                command,
                Proof::ItemId { id, count: 1 },
            ));
            steps.push(crate::scenarios::combat::wear_combat_item_step(
                "wear qualification kit item",
                id,
            ));
            expected_equipment.push(id);
        }
        for row in &loadout.carry {
            let qty = i32::try_from(row.qty).map_err(|_| "fixture carry quantity overflow")?;
            if qty < 1 {
                return Err("fixture carry quantity must be positive".into());
            }
            let (item, alias) = resolve(&row.item)?;
            let (_, count) = inventory.entry(item.id).or_insert((alias, 0));
            *count = count
                .checked_add(qty)
                .ok_or("fixture carry quantity overflow")?;
        }
    }
    for (name, qty) in extra_items {
        if *qty < 1 {
            return Err("fixture extra item quantity must be positive".into());
        }
        let (item, alias) = resolve(name)?;
        let (_, count) = inventory.entry(item.id).or_insert((alias, 0));
        *count = count
            .checked_add(*qty)
            .ok_or("fixture extra quantity overflow")?;
    }
    let mut expected_inventory = Vec::new();
    for (id, (alias, qty)) in inventory {
        let command = format!("give {alias} {qty}");
        seed_commands.push(command.clone());
        steps.push(command_step(
            "seed qualification carry item",
            command,
            Proof::ItemId { id, count: qty },
        ));
        expected_inventory.push((id, qty));
    }
    steps.push(Step {
        name: "relog after permanent quest stage and loadout seed",
        kind: StepKind::Relog,
        wait: Wait {
            arm: Proof::IngameScene2,
            budget_ticks: 600,
        },
    });
    // The fixture's final relog can reset tutorial to 1 again. The shared
    // seed already reseeded it before this login, so require a fresh reply.
    steps.push(Step {
        name: "reseed tutorial after the fixture relog",
        kind: StepKind::Repeat {
            send: Box::new(|client, _| {
                api::interact::cheat(client, crate::tutorial::TUTORIAL_SETVAR);
                api::interact::cheat(client, crate::tutorial::TUTORIAL_GETVAR);
                true
            }),
        },
        wait: Wait {
            arm: Proof::FreshTutorial,
            budget_ticks: 200,
        },
    });
    let teleport = api::interact::tele_args(stand.level, stand.x, stand.z);
    seed_commands.push(teleport.clone());
    steps.push(command_step(
        "stand at the authored sequence",
        teleport,
        Proof::Arrived {
            x: stand.x,
            z: stand.z,
            level: stand.level,
        },
    ));
    let start_gate = crate::named_predicates::NamedPredicateGate::bind(
        "quester_start_exact",
        crate::named_predicates::NamedPredicateParams::QuesterStartExact(
            crate::named_predicates::QuesterStartExactParams {
                stand,
                stats: stats.clone(),
                inventory: expected_inventory.clone(),
                equipment: expected_equipment.clone(),
                hitpoints_may_be_hurt: false,
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("quester_start_exact gate binds");
    steps.push(Step {
        name: "prove the whole fixture profile and loadout before Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_QUESTER_START_EXACT,
            ready: Box::new(move |snapshot| {
                start_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snapshot,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::SideTabAvailable { index: 3 },
            budget_ticks: 200,
        },
    });
    steps.push(start_compiled_step());
    steps.push(Step {
        name: "observe native quest completion",
        kind: StepKind::Perform {
            send: Box::new(|_, _| true),
        },
        wait: Wait {
            arm: proof,
            budget_ticks: 12_000,
        },
    });
    let scenario = Scenario {
        name,
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: Duration::from_secs(3600),
            start_script: Some("Quester"),
            terminal_shot: Some(name),
            nav: crate::gold_script_nav(),
            ..Default::default()
        },
    };
    Ok(QuesterFixture {
        scenario,
        start_settings: Map::from_iter([("quests".into(), json!([path.id.0.as_ref()]))]),
        seed: QuesterSeed {
            profile,
            stats,
            loadout,
            stand,
            expected_inventory,
            skills: seeded_skills,
            expected_equipment,
        },
        seed_commands,
    })
}

/// Load the currently published Path bytes. `reload_quester_path_source`
/// decides whether that snapshot is bundled or supplied by a folder.
pub fn load_quester_path_document(quest: &str) -> Result<(PathDocument, &'static str), String> {
    let paths = registry::snapshot();
    let source = paths.path_source(quest).label();
    let bytes = paths
        .bytes(quest)
        .ok_or_else(|| format!("{quest} is not available from the {source} Path registry"))?;
    let path: PathDocument =
        serde_json::from_slice(bytes.as_ref()).map_err(|error| format!("{quest}: {error}"))?;
    if path.id.0.as_ref() != quest {
        return Err(format!(
            "Path registry returned id {:?} for requested {quest}",
            path.id.0
        ));
    }
    Ok((path, source))
}

/// Publish one source in the existing Path registry and ensure it serves the
/// requested id. An explicitly supplied folder must contain that Path rather
/// than silently falling back to the embedded index.
pub fn reload_quester_path_source(
    quest: &str,
    folder: Option<&Path>,
) -> Result<&'static str, String> {
    let source = if let Some(folder) = folder {
        if !folder.is_absolute() || !folder.is_dir() {
            return Err(format!(
                "QUESTER_PATH_DIR must be an absolute directory: {}",
                folder.display()
            ));
        }
        FolderSource {
            enabled: true,
            folder: folder.to_owned(),
        }
    } else {
        FolderSource::default()
    };
    let previous = registry::source();
    registry::set_source(source.clone());
    let loaded = (|| {
        let nav = if source.enabled {
            std::env::var_os("WORLD_NAV_PACK")
                .or_else(|| std::env::var_os("NAV_PACK"))
                .map(|pack| {
                    let pack = PathBuf::from(pack);
                    let bytes = std::fs::read(&pack).map_err(|error| {
                        format!("read navigation pack {}: {error}", pack.display())
                    })?;
                    let world =
                        nav_planner::world::NavWorld::from_bytes(&bytes).map_err(|error| {
                            format!("load navigation pack {}: {error}", pack.display())
                        })?;
                    nav_planner::contract::NavLease::wrap(std::sync::Arc::new(world))
                        .map_err(|error| format!("bind navigation catalog: {error:?}"))
                })
                .transpose()?
        } else {
            None
        };
        let selected = preparation::submit(
            PreparationKind::Catalogue,
            api::identity::Scope::Process,
            PreparationInput::new(289, 0, 2 * 1024 * 1024, 2 * 1024 * 1024)
                .map_err(|error| format!("selected data charge: {error}"))?,
            |_| api::game_data::for_revision(ClientRevision::R289),
        )
        .map_err(|error| format!("selected data worker: {error}"))?
        .join()
        .map_err(|error| format!("selected data worker: {error}"))?
        .map_err(|error| format!("selected R289 data: {error}"))?;
        let data = std::sync::Arc::clone(&selected);
        use script::preparation::CooperativePreparationStep as Step;
        use script::quester::registry::RegistryPreparation;
        let input =
            PreparationInput::new(290, 64 * 1024 * 1024, 32 * 1024 * 1024, 32 * 1024 * 1024)
                .map_err(|error| format!("Path registry charge: {error}"))?
                .with_quester_registry_actions();
        let preparation_source = source.clone();
        let mut preparation = None;
        let mut actions = 0_u32;
        let worker = preparation::submit_cooperative(
            PreparationKind::Catalogue,
            api::identity::Scope::Process,
            input,
            move |worker| {
                actions = actions
                    .checked_add(1)
                    .expect("bounded registry action count");
                if preparation.is_none() {
                    match RegistryPreparation::from_source_without_catalog(
                        preparation_source.clone(),
                        std::sync::Arc::clone(&data),
                        nav.clone(),
                    ) {
                        Ok(candidate) => preparation = Some(candidate),
                        Err(error) => {
                            return Step::Complete {
                                output: Err(error),
                                completed: actions,
                                total: Some(actions),
                            };
                        }
                    }
                }
                match preparation
                    .as_mut()
                    .expect("registry preparation initialized")
                    .step(worker)
                {
                    Ok(Some(prepared)) => Step::Complete {
                        output: Ok(prepared),
                        completed: actions,
                        total: Some(actions),
                    },
                    Ok(None) => Step::Continue {
                        completed: actions,
                        total: None,
                    },
                    Err(error) => Step::Complete {
                        output: Err(error),
                        completed: actions,
                        total: Some(actions),
                    },
                }
            },
        )
        .map_err(|error| format!("Path registry worker: {error}"))?;
        let identity = worker.identity();
        let prepared = worker
            .join()
            .map_err(|error| format!("Path registry worker: {error}"))?
            .map_err(|error| format!("Path registry reload: {error:?}"))?;
        let loaded = registry::commit_snapshot(prepared, identity, identity)
            .map_err(|error| format!("Path registry reload: {error:?}"))?;
        let path_source = loaded.path_source(quest);
        if loaded.bytes(quest).is_none() {
            return Err(format!(
                "{quest} is not served by the {} Path registry",
                if source.enabled { "folder" } else { "embedded" }
            ));
        }
        if source.enabled
            && !matches!(
                path_source,
                script::quester::registry::PathSource::Folder
                    | script::quester::registry::PathSource::Draft
            )
        {
            return Err(folder_path_missing(
                quest,
                &source.folder,
                loaded.diagnostics(),
            ));
        }
        Ok(path_source.label())
    })();
    if loaded.is_err() {
        registry::set_source(previous);
    }
    loaded
}

/// Explain why a folder Path did not load: its own compile diagnostics when the
/// registry rejected the file, otherwise a missing file.
fn folder_path_missing(
    quest: &str,
    folder: &std::path::Path,
    diagnostics: &[script::quester::registry::PathDiagnostic],
) -> String {
    use std::fmt::Write as _;

    let mut own = diagnostics.iter().filter(|diagnostic| {
        diagnostic.file.file_stem().and_then(|stem| stem.to_str()) == Some(quest)
    });
    let Some(first) = own.next() else {
        return format!(
            "{quest} is not present in QUESTER_PATH_DIR {} ({} other Path diagnostics)",
            folder.display(),
            diagnostics.len()
        );
    };
    let mut message = format!(
        "{quest} in QUESTER_PATH_DIR {} failed to compile: {first}",
        folder.display()
    );
    for diagnostic in own {
        write!(message, "; {diagnostic}").expect("writing to a String cannot fail");
    }
    message
}

/// The first authored approach in the Path's not-started sequence. Path
/// scenarios use this as their default stand; an explicit seed stand may
/// override it.
pub fn quester_path_start_anchor(path: &PathDocument) -> Result<WorldTile, String> {
    let role = path
        .roles
        .first()
        .filter(|_| path.roles.len() == 1)
        .ok_or("Path start needs exactly one role")?;
    let progress = role
        .progress
        .as_ref()
        .ok_or("Path start role has no progress colours")?;
    let not_started = progress.colour.not_started.0.as_ref();
    let sequence = role
        .sequences
        .iter()
        .find(|sequence| sequence.stage.0.as_ref() == not_started)
        .ok_or_else(|| format!("Path has no not-started sequence {not_started}"))?;
    for step in &sequence.steps {
        if let Some(tile) = find_anchor_tile(&step.args)? {
            return Ok(tile);
        }
    }
    Err(format!(
        "Path not-started sequence {not_started} has no authored anchor.tile"
    ))
}

fn quester_path_stand(path_start: WorldTile, seeds: Option<&QuesterPathSeeds>) -> WorldTile {
    seeds.map_or(path_start, |seeds| WorldTile {
        x: seeds.stand[0],
        z: seeds.stand[1],
        level: seeds.stand[2],
    })
}

fn find_anchor_tile(value: &Value) -> Result<Option<WorldTile>, String> {
    if let Some(tile) = value.get("anchor").and_then(|anchor| anchor.get("tile")) {
        let coordinates = tile
            .as_array()
            .filter(|coordinates| coordinates.len() == 3)
            .ok_or("Path anchor.tile must contain [x,z,level]")?;
        let coordinate = |index: usize| {
            coordinates[index]
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .ok_or("Path anchor.tile coordinates must be integers")
        };
        let tile = WorldTile {
            x: coordinate(0)?,
            z: coordinate(1)?,
            level: coordinate(2)?,
        };
        if !(0..=16383).contains(&tile.x)
            || !(0..=16383).contains(&tile.z)
            || !(0..=3).contains(&tile.level)
        {
            return Err("Path anchor.tile is outside world coordinates".into());
        }
        return Ok(Some(tile));
    }
    match value {
        Value::Array(values) => {
            for value in values {
                if let Some(tile) = find_anchor_tile(value)? {
                    return Ok(Some(tile));
                }
            }
        }
        Value::Object(fields) => {
            for value in fields.values() {
                if let Some(tile) = find_anchor_tile(value)? {
                    return Ok(Some(tile));
                }
            }
        }
        _ => {}
    }
    Ok(None)
}

/// Runtime-selected `quester_path` scenario used by panel-play and tui-play.
pub fn quester_path_scenario_from_env() -> Result<Scenario, String> {
    let fast_settings = QuesterFastSettings::from_env()?;
    let quest = require_quester_path(std::env::var("QUESTER_PATH").ok())?;
    let deadline = quester_path_deadline()?;
    let folder = std::env::var_os("QUESTER_PATH_DIR").map(PathBuf::from);
    reload_quester_path_source(&quest, folder.as_deref())?;
    let (path, _) = load_quester_path_document(&quest)?;
    let row = fixture_row(&quest)?;
    let start = quester_path_start_anchor(&path)?;
    let selected =
        api::game_data::for_revision(ClientRevision::R289).map_err(|error| error.to_string())?;

    let seeds = std::env::var_os("QUESTER_SEEDS")
        .map(|path| {
            let path = PathBuf::from(path);
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("read {}: {error}", path.display()))?;
            parse_quester_path_seeds(&text, "QUESTER_SEEDS")
        })
        .transpose()?;
    if let Some(mode) = seeds.as_ref().and_then(|seeds| seeds.mode.as_deref()) {
        if !matches!(mode, "stage" | "clean" | "path_terminal") {
            return Err(format!("unknown smoke mode {mode:?}"));
        }
    }
    let stand = quester_path_stand(start, seeds.as_ref());
    let loadout = match &seeds {
        Some(seeds) => seeds.fixture_loadout()?,
        None => None,
    };
    let extra_items = seeds
        .as_ref()
        .map(QuesterPathSeeds::extra_item_refs)
        .unwrap_or_default();
    let seed_vars = seeds
        .as_ref()
        .map(QuesterPathSeeds::seed_var_refs)
        .unwrap_or_default();
    let skills = seeds
        .as_ref()
        .map(QuesterPathSeeds::skill_refs)
        .unwrap_or_default();
    let before_relog = seeds
        .as_ref()
        .map(QuesterPathSeeds::before_relog_steps)
        .unwrap_or_default();
    let mut fixture = build_quester_path_fixture(QuesterPathFixture {
        name: "quester_path",
        quest_display: row.display,
        path: &path,
        selected: &selected,
        stage: seeds.as_ref().map(|seeds| seeds.stage.as_str()),
        loadout,
        extra_items: &extra_items,
        skills: &skills,
        seed_vars: &seed_vars,
        stand,
        before_relog,
    })?;
    fixture.scenario.settings.script_settings_overrides = Some(fixture.start_settings);
    fixture.scenario.settings.deadline = deadline;
    fixture.scenario.settings.terminal_shot = Some("quester_path");
    apply_quester_fast_settings(&mut fixture.scenario, fast_settings);
    Ok(fixture.scenario)
}

fn require_quester_path(value: Option<String>) -> Result<String, String> {
    let quest = value
        .ok_or_else(|| "QUESTER_PATH is required; set it to a Path id such as `cook`".to_owned())?;
    if quest.trim().is_empty() {
        return Err("QUESTER_PATH must be a non-empty Path id".into());
    }
    Ok(quest)
}

/// The whole-run deadline of a Quester Path cell, shared by the headed
/// `quester_path` scenario and the headless live smoke: 45 minutes, or the
/// `QUESTER_PATH_DEADLINE_S` seconds the runner passes for a long guide. A
/// run always has a finite bound, so zero, non-numeric, non-UTF-8 and
/// beyond-one-day values are refused.
pub fn quester_path_deadline() -> Result<Duration, String> {
    let raw = std::env::var_os("QUESTER_PATH_DEADLINE_S")
        .map(|raw| {
            raw.into_string()
                .map_err(|_| "QUESTER_PATH_DEADLINE_S must be UTF-8 seconds".to_owned())
        })
        .transpose()?;
    quester_path_deadline_from(raw.as_deref())
}

fn quester_path_deadline_from(raw: Option<&str>) -> Result<Duration, String> {
    const DEFAULT_SECONDS: u64 = 45 * 60;
    // One day: past it the bound no longer stops a stuck run in any useful
    // time, and a larger number could overflow the clock arithmetic.
    const MAX_SECONDS: u64 = 24 * 60 * 60;
    let Some(raw) = raw else {
        return Ok(Duration::from_secs(DEFAULT_SECONDS));
    };
    let seconds = raw
        .parse::<u64>()
        .map_err(|error| format!("invalid QUESTER_PATH_DEADLINE_S {raw:?}: {error}"))?;
    if seconds == 0 {
        return Err("QUESTER_PATH_DEADLINE_S must be greater than zero".into());
    }
    if seconds > MAX_SECONDS {
        return Err(format!(
            "QUESTER_PATH_DEADLINE_S must be at most {MAX_SECONDS} seconds, found {seconds}"
        ));
    }
    Ok(Duration::from_secs(seconds))
}
