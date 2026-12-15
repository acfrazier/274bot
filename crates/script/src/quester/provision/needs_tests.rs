//! Survival supply options built from the 289 combat tables.

use super::{cure_options, food_options, plan_runtime_supply};
use crate::acquire::plan::{Planner, SupplyOption};
use crate::acquire::{NeedKind, WorldFacts};
use crate::combat::guard::shared_tables_ref_for;
use crate::combat::tables::{CombatTables, PotionKind};
use crate::survival::math::{NeedWhy, SurvivalNeed};
use api::bank_memory::{BankMemory, Origin};
use api::selected::ClientRevision;
use api::stock::Stock;
use std::sync::Arc;

fn tables() -> Option<&'static CombatTables> {
    shared_tables_ref_for(ClientRevision::R289)
}

#[test]
fn food_options_are_ordinary_foods_sized_to_the_hp_ask_cheapest_first() {
    let Some(tables) = tables() else { return };
    let options = food_options(tables, &Stock::default(), 40, None, NeedKind::Required);
    assert!(
        options.len() > 4,
        "289 has several ordinary foods: {}",
        options.len()
    );
    let selected = tables.selected();
    let cost = |option: &SupplyOption| selected.item_by_id(option.need.item).map(|i| i.cost);
    assert!(
        options
            .windows(2)
            .all(|pair| cost(&pair[0]) <= cost(&pair[1])),
        "options run cheapest content value first"
    );
    for option in &options {
        let fact = tables.food(option.need.item).expect("option is a food");
        assert_eq!(fact.eat_delay_arg, Some(2), "ordinary foods only");
        assert!(
            option.need.target * fact.heal >= 40,
            "{} x{} heals {} each, short of 40",
            option.need.name,
            option.need.target,
            fact.heal
        );
        assert_eq!(option.need.kind, NeedKind::Required);
    }
}

#[test]
fn cure_options_name_every_antipoison_dose_and_ask_one() {
    let Some(tables) = tables() else { return };
    let options = cure_options(tables, &Stock::default(), NeedKind::Required);
    let names: Vec<&str> = options.iter().map(|o| o.need.name.as_ref()).collect();
    assert!(
        names
            .iter()
            .any(|name| name.to_lowercase().contains("antipoison")),
        "{names:?}"
    );
    assert!(options.iter().all(|option| option.need.target == 1));
}

/// The id of the ordinary food the selected content names `name`.
fn food_id(tables: &CombatTables, name: &str) -> i32 {
    tables
        .selected()
        .items()
        .iter()
        .find(|item| {
            !item.stack_variant
                && item.name.as_deref() == Some(name)
                && tables.food(item.id).is_some()
        })
        .unwrap_or_else(|| panic!("289 has an ordinary food named {name}"))
        .id
}

fn antipoison_id(tables: &CombatTables) -> i32 {
    tables
        .potion(PotionKind::Antipoison)
        .and_then(|family| family.doses.iter().flatten().next())
        .expect("289 has an antipoison potion")
        .id
}

/// What one runtime supply ask plans against a bank holding `bank`: the ids it
/// withdraws and the item it is blocked on. The pack is empty and carries no coins.
fn plan_supply(
    tables: &CombatTables,
    bank: &[(i32, i32)],
    want: SurvivalNeed,
) -> (Vec<i32>, Option<Arc<str>>) {
    let memory = BankMemory::seeded(bank, Origin::Session);
    let stock = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&memory),
    };
    let data = tables.selected();
    let world = WorldFacts {
        data: Some(&**data),
        owned_data: Some(data),
        recipes: None,
        gather: None,
        members: true,
        allow_wilderness: false,
        wilderness: None,
        stats: &[],
        quests: None,
        protected_slots: 0,
    };
    let mut planner = Planner::new(&stock, world);
    plan_runtime_supply(tables, &stock, want, &mut planner).expect("the ask plans");
    let withdrawn = planner.withdrawals().map(|row| row.id).collect();
    let blocked = planner.blocked().map(|need| Arc::clone(&need.item));
    (withdrawn, blocked)
}

#[test]
fn every_obtainable_food_is_an_option_even_when_cheap_unobtainable_ones_sort_first() {
    let Some(tables) = tables() else { return };
    let shark = food_id(tables, "Shark");
    let stock_bank = BankMemory::seeded(&[(shark, 4)], Origin::Session);
    let stock = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&stock_bank),
    };
    let options = food_options(tables, &stock, 36, Some(12), NeedKind::Required);
    let first = options.first().expect("an option");
    assert_eq!(first.need.item, shark, "the banked food leads the options");
    for name in ["Lobster", "Swordfish", "Shark", "Salmon", "Tuna"] {
        let id = food_id(tables, name);
        assert!(
            options.iter().any(|option| option.need.item == id),
            "{name} is an option"
        );
    }
}

#[test]
fn banked_food_is_withdrawn_instead_of_buying_cheap_food() {
    let Some(tables) = tables() else { return };
    let lobster = food_id(tables, "Lobster");
    let (withdrawn, blocked) = plan_supply(
        tables,
        &[(lobster, 10)],
        SurvivalNeed::Food {
            count: 3,
            ref_heal: 12,
        },
    );
    assert_eq!(blocked, None);
    assert_eq!(withdrawn, vec![lobster]);
}

#[test]
fn a_banked_shark_is_withdrawn_even_though_it_is_the_dearest_food() {
    let Some(tables) = tables() else { return };
    let shark = food_id(tables, "Shark");
    let (withdrawn, blocked) = plan_supply(
        tables,
        &[(shark, 5)],
        SurvivalNeed::Food {
            count: 3,
            ref_heal: 12,
        },
    );
    assert_eq!(blocked, None);
    assert_eq!(withdrawn, vec![shark]);
}

#[test]
fn a_cure_ask_that_wants_no_food_plans_only_antipoison() {
    let Some(tables) = tables() else { return };
    let cabbage = food_id(tables, "Cabbage");
    let cure = antipoison_id(tables);
    let want = SurvivalNeed::Cure {
        or_food: 0,
        ref_heal: 12,
        why: NeedWhy::Emergency,
    };
    let (withdrawn, blocked) = plan_supply(tables, &[(cure, 1), (cabbage, 30)], want);
    assert_eq!(blocked, None);
    assert_eq!(withdrawn, vec![cure], "the one dose, never a cabbage");

    let (withdrawn, blocked) = plan_supply(tables, &[(cabbage, 30)], want);
    assert!(withdrawn.is_empty(), "no food stands in for a cure");
    if let Some(blocked) = blocked {
        assert!(
            blocked.to_lowercase().contains("antipoison"),
            "the refusal names the cure: {blocked}"
        );
    }
}

#[test]
fn a_cure_is_preferred_over_food_when_both_are_obtainable() {
    let Some(tables) = tables() else { return };
    let cabbage = food_id(tables, "Cabbage");
    let cure = antipoison_id(tables);
    let want = SurvivalNeed::Cure {
        or_food: 2,
        ref_heal: 12,
        why: NeedWhy::Lethal,
    };
    let (withdrawn, blocked) = plan_supply(tables, &[(cure, 1), (cabbage, 30)], want);
    assert_eq!(blocked, None);
    assert_eq!(withdrawn, vec![cure]);
}

#[test]
fn food_above_the_room_over_the_eating_line_is_not_counted_at_its_full_heal() {
    let Some(tables) = tables() else { return };
    let shark = food_id(tables, "Shark");
    let heal = tables.food(shark).expect("shark is food").heal;
    assert!(
        heal > 12,
        "the test needs a food healing above the ref heal"
    );
    let options = food_options(tables, &Stock::default(), 36, Some(12), NeedKind::Required);
    let shark_option = options
        .iter()
        .find(|option| option.need.item == shark)
        .expect("shark is an option");
    assert_eq!(
        shark_option.need.target, 3,
        "a bigger food is credited the ref heal the want was sized with"
    );
}
