//! The environment-driven `quester_path` scenario and its settings gates.

use super::anchors::{quester_path_stand, quester_path_start_anchor};
use super::fixture::QuesterPathFixture;
use super::fixture_build::build_quester_path_fixture;
use super::path_source::{load_quester_path_document, reload_quester_path_source};
use super::profiles::{fixture_row, QuestFixtureProfile};
use super::seed_mode::{bank_seed_steps, prereq_seed_vars, QuesterSeedMode};
use super::seeds::{parse_quester_path_seeds, QuesterPathSeeds};
use super::{apply_quester_fast_settings, QuesterFastSettings};
use crate::Scenario;
use api::selected::ClientRevision;
use api::snapshot::WorldTile;
use script::quester::path::PathDocument;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

/// Runtime-selected `quester_path` scenario used by panel-play and tui-play.
pub fn quester_path_scenario_from_env() -> Result<Scenario, String> {
    let fast_settings = QuesterFastSettings::from_env()?;
    let quest = require_quester_path(std::env::var("QUESTER_PATH").ok())?;
    let deadline = quester_path_deadline()?;
    let inputs = path_inputs(quest)?;
    let seed_mode = QuesterSeedMode::from_env()?;
    let allow_unqualified = allow_unqualified_from_env()?;
    let seeds = seeds_from_env()?;
    smoke_mode(seeds.as_ref())?;
    let stand = quester_path_stand(inputs.start, seeds.as_ref());
    let loadout = match &seeds {
        Some(seeds) => seeds.fixture_loadout()?,
        None => None,
    };
    let (extra_items, explicit_seed_vars, skills) = seed_lists(seeds.as_ref());
    let merged_seed_vars = resolve_seed_vars(&inputs, seed_mode, &explicit_seed_vars)?;
    let seed_var_refs = as_seed_var_refs(&merged_seed_vars);
    let before_relog = collect_before_relog(&inputs.path, seed_mode, seeds.as_ref());
    let mut fixture = build_quester_path_fixture(QuesterPathFixture {
        name: "quester_path",
        quest_display: inputs.row.display,
        path: &inputs.path,
        selected: &inputs.selected,
        stage: seeds.as_ref().map(|seeds| seeds.stage.as_str()),
        loadout,
        extra_items: &extra_items,
        skills: &skills,
        seed_vars: &seed_var_refs,
        stand,
        before_relog,
    })?;
    apply_start_overrides(&mut fixture.start_settings, allow_unqualified);
    fixture.scenario.settings.script_settings_overrides = Some(fixture.start_settings);
    fixture.scenario.settings.deadline = deadline;
    fixture.scenario.settings.terminal_shot = Some("quester_path");
    apply_quester_fast_settings(&mut fixture.scenario, fast_settings);
    Ok(fixture.scenario)
}

/// The Path, qualification profile, anchor and selected content a
/// `quester_path` run needs from the environment.
struct PathInputs {
    path: PathDocument,
    row: QuestFixtureProfile,
    start: WorldTile,
    selected: std::sync::Arc<api::game_data::SelectedGameData>,
}

/// Reload the Path source from the environment's folder and gather the
/// fixture's Path-side inputs.
fn path_inputs(quest: String) -> Result<PathInputs, String> {
    let folder = std::env::var_os("QUESTER_PATH_DIR").map(PathBuf::from);
    reload_quester_path_source(&quest, folder.as_deref())?;
    let (path, _) = load_quester_path_document(&quest)?;
    let row = fixture_row(&quest)?;
    let start = quester_path_start_anchor(&path)?;
    let selected =
        api::game_data::for_revision(ClientRevision::R289).map_err(|error| error.to_string())?;
    Ok(PathInputs {
        path,
        row,
        start,
        selected,
    })
}

/// The `QUESTER_SEEDS` seed document, if the environment names one.
fn seeds_from_env() -> Result<Option<QuesterPathSeeds>, String> {
    let Some(path) = std::env::var_os("QUESTER_SEEDS").map(PathBuf::from) else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    parse_quester_path_seeds(&text, "QUESTER_SEEDS").map(Some)
}

/// The seed document's smoke mode, refused when it is not one of the three.
fn smoke_mode(seeds: Option<&QuesterPathSeeds>) -> Result<(), String> {
    if let Some(mode) = seeds.and_then(|seeds| seeds.mode.as_deref()) {
        if !matches!(mode, "stage" | "clean" | "path_terminal") {
            return Err(format!("unknown smoke mode {mode:?}"));
        }
    }
    Ok(())
}

/// Whether `QUESTER_ALLOW_UNQUALIFIED` enables draft/unqualified guides for this run.
fn allow_unqualified_from_env() -> Result<bool, String> {
    let Some(raw) = std::env::var_os("QUESTER_ALLOW_UNQUALIFIED") else {
        return Ok(false);
    };
    let text = raw
        .into_string()
        .map_err(|_| "QUESTER_ALLOW_UNQUALIFIED must be UTF-8".to_owned())?;
    match text.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "false" | "no" => Ok(false),
        "1" | "true" | "yes" => Ok(true),
        other => Err(format!(
            "invalid QUESTER_ALLOW_UNQUALIFIED {other:?}; expected 0/1 or false/true"
        )),
    }
}

/// Resolve automatic prerequisite varps merged with explicit `QUESTER_SEEDS` varps.
fn resolve_seed_vars(
    inputs: &PathInputs,
    seed_mode: QuesterSeedMode,
    explicit_vars: &[(&str, i32)],
) -> Result<Vec<(String, i32)>, String> {
    let prereq_vars = prereq_seed_vars(&inputs.path, &inputs.selected, seed_mode)?;
    Ok(merge_seed_vars(prereq_vars, explicit_vars))
}

/// Borrow owned `(varp, value)` pairs as slice-compatible references for the fixture.
fn as_seed_var_refs(vars: &[(String, i32)]) -> Vec<(&str, i32)> {
    vars.iter()
        .map(|(varp, value)| (varp.as_str(), *value))
        .collect()
}

/// Combine automatic bank-kit seed steps with any explicit `QUESTER_SEEDS` steps.
fn collect_before_relog(
    path: &PathDocument,
    seed_mode: QuesterSeedMode,
    seeds: Option<&QuesterPathSeeds>,
) -> Vec<crate::Step> {
    let mut steps = bank_seed_steps(path, seed_mode);
    if let Some(seeds) = seeds {
        steps.extend(seeds.before_relog_steps());
    }
    steps
}

/// Apply env-controlled script setting overrides on top of the fixture defaults.
fn apply_start_overrides(
    start_settings: &mut serde_json::Map<String, serde_json::Value>,
    allow_unqualified: bool,
) {
    if allow_unqualified {
        start_settings.insert("include_draft_guides".into(), serde_json::json!(true));
    }
}

/// Merge automatic prerequisite varps with explicit `QUESTER_SEEDS` varps;
/// explicit seeds win on duplicate varp names.
fn merge_seed_vars(
    prereq_vars: Vec<(String, i32)>,
    explicit_vars: &[(&str, i32)],
) -> Vec<(String, i32)> {
    let mut merged = Vec::with_capacity(prereq_vars.len() + explicit_vars.len());
    for (varp, value) in prereq_vars {
        if !contains_varp(explicit_vars, &varp) {
            merged.push((varp, value));
        }
    }
    for &(varp, value) in explicit_vars {
        merged.push((varp.to_owned(), value));
    }
    merged
}

fn contains_varp(vars: &[(&str, i32)], target: &str) -> bool {
    vars.iter().any(|(name, _)| *name == target)
}

/// The `(name, count)` shape shared by the item, varp and skill seed lists.
type SeedList<'a> = Vec<(&'a str, i32)>;

/// The item, varp and skill seed lists the seed document names.
fn seed_lists(seeds: Option<&QuesterPathSeeds>) -> (SeedList<'_>, SeedList<'_>, SeedList<'_>) {
    let extra_items = seeds
        .map(QuesterPathSeeds::extra_item_refs)
        .unwrap_or_default();
    let seed_vars = seeds
        .map(QuesterPathSeeds::seed_var_refs)
        .unwrap_or_default();
    let skills = seeds.map(QuesterPathSeeds::skill_refs).unwrap_or_default();
    (extra_items, seed_vars, skills)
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
        .map(deadline_raw_string)
        .transpose()?;
    quester_path_deadline_from(raw.as_deref())
}

/// `QUESTER_PATH_DEADLINE_S` as UTF-8 text.
fn deadline_raw_string(raw: OsString) -> Result<String, String> {
    raw.into_string()
        .map_err(|_| "QUESTER_PATH_DEADLINE_S must be UTF-8 seconds".to_owned())
}

fn quester_path_deadline_from(raw: Option<&str>) -> Result<Duration, String> {
    const DEFAULT_SECONDS: u64 = 45 * 60;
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
