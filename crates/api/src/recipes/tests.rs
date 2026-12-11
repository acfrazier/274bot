//! Decode refusals and lookup order of the recipe catalog.

use super::*;
use serde_json::{json, Value};

fn recipe(id: &str, output: i32) -> Value {
    json!({
        "id": id, "kind": "smith", "skill": "smithing", "level": 5, "members": false,
        "station": "anvil", "inputs": [[2349, 1]], "tools": [2347], "outputs": [[output, 2]],
        "returns": [], "chance": null, "stat_roll": false, "source": "fixture"
    })
}

fn harvest(id: &str) -> Value {
    json!({
        "id": id, "kind": "loc_pick", "locs": [2646], "npcs": [], "held": null,
        "consumes_held": false, "outputs": [[1779, 1]], "members": true, "chance": null, "source": "fixture"
    })
}

fn shop(inv: &str) -> Value {
    json!({
        "inv": inv, "keepers": ["keeper"], "sell": 1000, "buy": 600, "delta": 20,
        "scope": "shared", "allstock": false, "source": "fixture"
    })
}

fn family(schema: u16, recipes: Vec<Value>, harvests: Vec<Value>, shops: Vec<Value>) -> Vec<u8> {
    let family = json!({
        "schema": schema,
        "facts": { "recipes": recipes, "harvests": harvests, "shops": shops }
    });
    family.to_string().into_bytes()
}

fn good() -> Vec<u8> {
    family(
        1,
        vec![recipe("a", 1), recipe("b", 2), recipe("c", 1)],
        vec![harvest("h")],
        vec![shop("x"), shop("y")],
    )
}

fn refusal(bytes: &[u8]) -> String {
    match wire::decode(bytes) {
        Err(error) => format!("{error:?}"),
        Ok(_) => panic!("decode accepted a malformed family"),
    }
}

#[test]
fn a_wrong_schema_is_refused() {
    assert!(matches!(
        wire::decode(&family(2, vec![recipe("a", 1)], vec![], vec![])),
        Err(FactError::Schema {
            expected: 1,
            actual: 2
        })
    ));
}

#[test]
fn rows_out_of_id_order_are_refused() {
    let bytes = family(1, vec![recipe("b", 2), recipe("a", 1)], vec![], vec![]);
    assert!(refusal(&bytes).contains("id order"));
}

#[test]
fn a_repeated_recipe_id_is_refused() {
    let bytes = family(1, vec![recipe("a", 1), recipe("a", 2)], vec![], vec![]);
    assert!(refusal(&bytes).contains("appears twice"));
}

#[test]
fn a_zero_count_or_a_missing_output_is_refused() {
    let mut zero = recipe("a", 1);
    zero["outputs"] = json!([[1, 0]]);
    assert!(refusal(&family(1, vec![zero], vec![], vec![])).contains("x0"));
    let mut none = recipe("a", 1);
    none["outputs"] = json!([]);
    assert!(refusal(&family(1, vec![none], vec![], vec![])).contains("no output"));
}

#[test]
fn a_chance_above_certainty_is_refused() {
    let mut odd = recipe("a", 1);
    odd["chance"] = json!([3, 2]);
    assert!(refusal(&family(1, vec![odd], vec![], vec![])).contains("chance 3/2"));
}

#[test]
fn a_level_without_a_skill_is_refused() {
    let mut bare = recipe("a", 1);
    bare["skill"] = Value::Null;
    assert!(refusal(&family(1, vec![bare], vec![], vec![])).contains("without a skill"));
}

#[test]
fn a_harvest_must_name_a_loc_or_an_npc_but_not_both() {
    let mut neither = harvest("h");
    neither["locs"] = json!([]);
    assert!(refusal(&family(1, vec![], vec![neither], vec![])).contains("exactly one"));
    let mut both = harvest("h");
    both["npcs"] = json!([43]);
    assert!(refusal(&family(1, vec![], vec![both], vec![])).contains("exactly one"));
}

#[test]
fn an_unknown_field_is_refused() {
    let mut extra = recipe("a", 1);
    extra["price"] = json!(5);
    assert!(refusal(&family(1, vec![extra], vec![], vec![])).contains("unknown field"));
}

#[test]
fn lookup_by_output_returns_every_recipe_in_id_order() {
    let catalog = wire::decode(&good()).expect("good family");
    let ids: Vec<&str> = catalog.by_output_id(1).map(|recipe| &*recipe.id).collect();
    assert_eq!(ids, ["a", "c"]);
    assert_eq!(catalog.by_output_id(2).count(), 1);
    assert_eq!(catalog.by_output_id(3).count(), 0);
    assert_eq!(catalog.harvests_by_output_id(1779).count(), 1);
}

#[test]
fn a_recipe_reports_its_yield_and_whether_it_can_fail() {
    let catalog = wire::decode(&good()).expect("good family");
    let nails = catalog.by_output_id(2).next().expect("recipe");
    assert_eq!(nails.yield_of(2), 2);
    assert_eq!(nails.yield_of(9), 0);
    assert!(!nails.may_fail());
}

#[test]
fn shop_terms_are_found_by_inv_name() {
    let catalog = wire::decode(&good()).expect("good family");
    assert_eq!(catalog.shop_terms("y").map(|terms| terms.delta), Some(20));
    assert!(catalog.shop_terms("z").is_none());
}
