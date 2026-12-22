use super::script_basics::script_live_seed_steps;
use crate::*;
use script::bank::sort::{category_of, BankCategory, BankSortRow, BankSortScratch};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// FIXTURE: the Draynor bank stand of `compat_bank_live.rs` `DRAYNOR_BANK`,
// the pinned BankSorter live cell's start tile.
const DRAYNOR_BANK: WorldTile = WorldTile {
    x: 3093,
    z: 3243,
    level: 0,
};
// FIXTURE: banked in reverse category order, so the account's first bank
// layout (insertion order) is the opposite of the sorted order: ores, herbs,
// food, runes, then coins.
const BANK_SEED: &[&str] = &[
    "givebank iron_ore 5",
    "givebank unidentified_guam 3",
    "givebank lobster 4",
    "givebank airrune 50",
    "givebank coins 300",
];
const SEEDED_CATEGORIES: [BankCategory; 5] = [
    BankCategory::Coins,
    BankCategory::Runes,
    BankCategory::Food,
    BankCategory::Herbs,
    BankCategory::OresBarsGems,
];
const BANK_SORTER_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "sortBank",
        value: ScriptInjectValue::Bool(true),
    },
    ScriptSettingInject {
        id: "reportQuestJunk",
        value: ScriptInjectValue::Bool(true),
    },
    ScriptSettingInject {
        id: "dropQuestJunk",
        value: ScriptInjectValue::Bool(false),
    },
];
const SORT_WATCH_TICKS: u32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortState {
    Sorted,
    Unsorted,
}

fn sort_state<R: BankSortRow>(rows: &[R]) -> Option<SortState> {
    let mut scratch = BankSortScratch::new(rows.len()).ok()?;
    let plan = scratch.plan(rows, |_| None, None).ok()?;
    if !plan.is_dense {
        return None;
    }
    Some(if plan.move_count == 0 {
        SortState::Sorted
    } else {
        SortState::Unsorted
    })
}

fn holds_seeded_categories<R: BankSortRow>(rows: &[R]) -> bool {
    SEEDED_CATEGORIES
        .iter()
        .all(|category| rows.iter().any(|row| category_of(row) == *category))
}

fn bank_sorted_after_unsorted(snapshot: &GameSnapshot, saw_unsorted: &AtomicBool) -> bool {
    let open = snapshot.ingame()
        && snapshot.scene_state() == 2
        && snapshot.bank_component_id() >= 0
        && snapshot.bank_loaded();
    let rows = snapshot.bank();
    if !open || !holds_seeded_categories(rows) {
        return false;
    }
    match sort_state(rows) {
        Some(SortState::Unsorted) => {
            saw_unsorted.store(true, Ordering::Relaxed);
            false
        }
        Some(SortState::Sorted) => saw_unsorted.load(Ordering::Relaxed),
        None => false,
    }
}

/// Starts the catalog BankSorter at the Draynor bank over a bank seeded in
/// reverse category order. The run passes once the open bank is observed
/// unsorted and later observed in the planner's sorted order, then Stop
/// leaves the script idle.
pub(crate) fn bank_sorter_scenario() -> Scenario {
    let saw_unsorted = Arc::new(AtomicBool::new(false));
    let ready_flag = Arc::clone(&saw_unsorted);
    let summary_flag = Arc::clone(&saw_unsorted);
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed the unsorted bank and stand at the Draynor bank",
        kind: StepKind::Perform {
            send: Box::new(|client, _| {
                BANK_SEED.iter().all(|line| cheat(client, line).is_sent())
                    && cheat(
                        client,
                        &tele_args(DRAYNOR_BANK.level, DRAYNOR_BANK.x, DRAYNOR_BANK.z),
                    )
                    .is_sent()
            }),
        },
        wait: Wait {
            arm: Proof::Arrived {
                x: DRAYNOR_BANK.x,
                z: DRAYNOR_BANK.z,
                level: DRAYNOR_BANK.level,
            },
            budget_ticks: 120,
        },
    });
    steps.push(start_catalog_step());
    steps.push(Step {
        name: "watch the script sort the open bank from unsorted to planner order",
        kind: StepKind::Await {
            evidence: "bank_sorter_sorted",
            ready: Box::new(move |snapshot| bank_sorted_after_unsorted(snapshot, &ready_flag)),
            summary: Some(Box::new(move || {
                format!(
                    "saw the open bank unsorted: {}",
                    summary_flag.load(Ordering::Relaxed)
                )
            })),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: SORT_WATCH_TICKS,
        },
    });
    steps.push(Step {
        name: "stop BankSorter after the sorted bank",
        kind: StepKind::StopScript,
        wait: Wait {
            arm: Proof::ScriptIdle,
            budget_ticks: 10,
        },
    });

    Scenario {
        name: "bank_sorter",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: Proof::ScriptIdle,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: Duration::from_secs(240),
            start_script: Some("BankSorter"),
            script_settings_inject: Some(BANK_SORTER_INJECT),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Row {
        slot: i32,
        id: i32,
        name: &'static str,
    }

    impl BankSortRow for Row {
        fn slot(&self) -> i32 {
            self.slot
        }
        fn id(&self) -> i32 {
            self.id
        }
        fn name(&self) -> Option<&str> {
            Some(self.name)
        }
        fn cost(&self) -> i32 {
            1
        }
    }

    fn rows(layout: &[(i32, &'static str)]) -> Vec<Row> {
        layout
            .iter()
            .enumerate()
            .map(|(slot, (id, name))| Row {
                slot: slot as i32,
                id: *id,
                name,
            })
            .collect()
    }

    const SEED_ORDER: [(i32, &str); 5] = [
        (440, "Iron ore"),
        (199, "Grimy guam leaf"),
        (379, "Lobster"),
        (556, "Air rune"),
        (995, "Coins"),
    ];

    #[test]
    fn reverse_category_seed_is_unsorted() {
        let seed = rows(&SEED_ORDER);
        assert_eq!(sort_state(&seed), Some(SortState::Unsorted));
        assert!(holds_seeded_categories(&seed));
    }

    #[test]
    fn category_order_is_sorted() {
        let mut layout = SEED_ORDER;
        layout.reverse();
        let sorted = rows(&layout);
        assert_eq!(sort_state(&sorted), Some(SortState::Sorted));
        assert!(holds_seeded_categories(&sorted));
    }

    #[test]
    fn sparse_slots_and_missing_categories_are_not_judged() {
        let mut layout = SEED_ORDER;
        layout.reverse();
        let mut sparse = rows(&layout);
        sparse[2].slot = 9;
        assert_eq!(sort_state(&sparse), None);
        assert!(!holds_seeded_categories(&rows(&layout[..4])));
    }
}
