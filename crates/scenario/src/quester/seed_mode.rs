//! Declarative execution-path bank seeding (`QUESTER_SEED_MODE`).
//!
//! Keeps product RNG loops unbounded while letting execution-path sweeps seed
//! declared kits/tools (`kit`) and pure RNG quest drops (`exec`) into the bank,
//! so every seeded item still flows through real bank-withdrawal code.

use super::fixture_build::command_step;
use super::path_source::load_quester_path_document;
use crate::{Proof, Step};
use api::game_data::SelectedGameData;
use script::quester::path::{PathDocument, QuestRequirementKindDocument, StepDocument};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Automatic bank seeding for `script_quester_path` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QuesterSeedMode {
    /// Seed nothing beyond `QUESTER_SEEDS`.
    #[default]
    None,
    /// Seed the Path's declared loadouts, coin float, and basic gather tools into bank.
    Kit,
    /// `Kit` plus pure RNG quest drops into bank for deterministic execution-path sweeps.
    Exec,
}

impl QuesterSeedMode {
    pub fn from_env() -> Result<Self, String> {
        let Some(raw) = std::env::var_os("QUESTER_SEED_MODE") else {
            return Ok(Self::None);
        };
        let text = raw
            .into_string()
            .map_err(|_| "QUESTER_SEED_MODE must be UTF-8".to_owned())?;
        Self::parse(&text)
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Ok(Self::None),
            "kit" => Ok(Self::Kit),
            "exec" => Ok(Self::Exec),
            other => Err(format!(
                "invalid QUESTER_SEED_MODE {other:?}; expected none, kit, or exec"
            )),
        }
    }
}

/// Pure RNG quest-drop items seeded into bank under `QUESTER_SEED_MODE=exec`.
pub fn execution_rng_bank_seeds(quest: &str) -> &'static [(&'static str, i32)] {
    match quest {
        "imp" => &[
            ("red_bead", 1),
            ("yellow_bead", 1),
            ("black_bead", 1),
            ("white_bead", 1),
        ],
        "gobdip" => &[("goblin_armour", 3)],
        "ikov" => &[("limpwurt_root", 20), ("ice_arrow", 125)],
        "eadgar" => &[("unidentified_ranarr", 1), ("troll_key_eadgar", 1)],
        "tbwt" => &[("iron_spear", 1), ("tbwt_poorly_cooked_karambwan", 1)],
        "hero" => &[("unidentified_harralander", 1)],
        "itexam" => &[
            ("rock_sample1", 1),
            ("rock_sample2", 1),
            ("opal", 1),
            ("specimen_brush", 1),
            ("digtalisman", 1),
            ("charcoal", 1),
        ],
        "dragon" => &[
            ("redkey", 1),
            ("orangekey", 1),
            ("yellowkey", 1),
            ("bluekey", 1),
        ],
        _ => &[],
    }
}

/// `givebank` commands for `path` under `mode`.
pub fn bank_seed_commands(path: &PathDocument, mode: QuesterSeedMode) -> Vec<String> {
    if mode == QuesterSeedMode::None {
        return Vec::new();
    }
    let mut items = BTreeMap::<String, i32>::new();
    collect_kit_items(path, &mut items);
    if mode == QuesterSeedMode::Exec {
        for &(alias, qty) in execution_rng_bank_seeds(path.id.0.as_ref()) {
            add_max(&mut items, alias, qty);
        }
    }
    items
        .into_iter()
        .map(|(alias, qty)| format!("givebank {alias} {qty}"))
        .collect()
}

/// Prerequisite quest completion varps and quest points for `path` under `mode`.
///
/// Follows transitive quest prerequisites through bundled Path documents so
/// multi-quest chains (e.g. `regicide -> upass -> biohazard -> elena`) satisfy
/// both Quester's start gate and engine quest triggers before the final relog.
pub fn prereq_seed_vars(
    path: &PathDocument,
    selected: &SelectedGameData,
    mode: QuesterSeedMode,
) -> Result<Vec<(String, i32)>, String> {
    if mode == QuesterSeedMode::None {
        return Ok(Vec::new());
    }
    let Some(identity) = selected.quest_identity() else {
        return Err("selected game data has no quest identity table".into());
    };
    let self_id = path.id.0.as_ref();
    let mut vars = BTreeMap::<String, i32>::new();
    let mut visited = BTreeSet::<String>::from([self_id.to_owned()]);
    let mut queue = VecDeque::<String>::new();
    let mut max_qp = 0u16;
    collect_path_prereqs(path, &mut queue, &mut max_qp);

    while let Some(req_id) = queue.pop_front() {
        if !visited.insert(req_id.clone()) {
            continue;
        }
        let row = identity
            .rows
            .iter()
            .find(|row| row.id == req_id)
            .ok_or_else(|| format!("prerequisite quest {req_id:?} has no quest identity row"))?;
        vars.entry(row.varp.clone()).or_insert(row.complete);
        if let Ok((prereq_path, _)) = load_quester_path_document(&req_id) {
            collect_path_prereqs(&prereq_path, &mut queue, &mut max_qp);
        }
    }
    if max_qp > 0 {
        vars.insert("qp".to_owned(), i32::from(max_qp));
    }
    Ok(vars.into_iter().collect())
}

fn collect_path_prereqs(path: &PathDocument, queue: &mut VecDeque<String>, max_qp: &mut u16) {
    let Some(header) = path.quest.as_ref() else {
        return;
    };
    for req in &header.requirements {
        match &req.kind {
            QuestRequirementKindDocument::Quest(id) => queue.push_back(id.clone()),
            QuestRequirementKindDocument::QuestPoints(points) => {
                *max_qp = (*max_qp).max(*points);
            }
            _ => {}
        }
    }
}

/// Pre-relog scenario steps for `bank_seed_commands`.
pub fn bank_seed_steps(path: &PathDocument, mode: QuesterSeedMode) -> Vec<Step> {
    bank_seed_commands(path, mode)
        .into_iter()
        .map(|command| {
            command_step(
                "seed execution bank stock before the final relog",
                command,
                Proof::SideTabAvailable { index: 3 },
            )
        })
        .collect()
}

fn add_max(items: &mut BTreeMap<String, i32>, alias: &str, qty: i32) {
    if qty <= 0 {
        return;
    }
    items
        .entry(alias.to_owned())
        .and_modify(|existing| *existing = (*existing).max(qty))
        .or_insert(qty);
}

fn collect_kit_items(path: &PathDocument, items: &mut BTreeMap<String, i32>) {
    let Some(header) = path.quest.as_ref() else {
        return;
    };
    for loadout in header.loadouts.values() {
        for alias in loadout.worn.values() {
            add_max(items, alias, 1);
        }
        for row in &loadout.carry {
            if let Ok(qty) = i32::try_from(row.qty) {
                add_max(items, &row.item, qty);
            }
        }
    }
    if let Ok(coins) = i32::try_from(header.coin_float) {
        add_max(items, "coins", coins);
    }
    let mut scan = StepScan::default();
    for recipe in header.acquire.values() {
        scan.visit(recipe);
    }
    for role in &path.roles {
        scan.visit(&role.prelude);
        for sequence in &role.sequences {
            scan.visit(&sequence.steps);
        }
    }
    scan.apply(items);
}

#[derive(Default)]
struct StepScan {
    has_buy: bool,
    has_combat: bool,
    mining: bool,
    woodcutting: bool,
    fishing: bool,
}

impl StepScan {
    fn visit(&mut self, steps: &[StepDocument]) {
        for step in steps {
            match step.kind.as_str() {
                "buy" => self.has_buy = true,
                "combat" => self.has_combat = true,
                "gather" => self.record_gather_skill(step),
                _ => {}
            }
        }
    }

    fn record_gather_skill(&mut self, step: &StepDocument) {
        let Some(skill) = step.args.get("skill").and_then(serde_json::Value::as_str) else {
            return;
        };
        match skill {
            "mining" => self.mining = true,
            "woodcutting" => self.woodcutting = true,
            "fishing" => self.fishing = true,
            _ => {}
        }
    }

    fn apply(self, items: &mut BTreeMap<String, i32>) {
        if self.has_buy {
            add_max(items, "coins", 5000);
        }
        if self.has_combat {
            add_max(items, "lobster", 12);
        }
        if self.mining {
            add_max(items, "bronze_pickaxe", 1);
        }
        if self.woodcutting {
            add_max(items, "bronze_axe", 1);
        }
        if self.fishing {
            add_max(items, "small_fishing_net", 1);
            add_max(items, "fishing_rod", 1);
            add_max(items, "fishing_bait", 50);
            add_max(items, "fly_fishing_rod", 1);
            add_max(items, "feather", 50);
        }
    }
}

#[cfg(test)]
#[path = "seed_mode_tests.rs"]
mod tests;
