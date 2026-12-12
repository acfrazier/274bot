//! Survival supply options built from the 289 combat tables.

use super::{cure_options, food_options};
use crate::acquire::plan::SupplyOption;
use crate::acquire::NeedKind;
use crate::combat::guard::shared_tables_ref_for;
use crate::combat::tables::CombatTables;
use api::selected::ClientRevision;
use api::stock::Stock;

fn tables() -> Option<&'static CombatTables> {
    shared_tables_ref_for(ClientRevision::R289)
}

#[test]
fn food_options_are_ordinary_foods_sized_to_the_hp_ask_cheapest_first() {
    let Some(tables) = tables() else { return };
    let options = food_options(tables, &Stock::default(), 40, NeedKind::Required);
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
