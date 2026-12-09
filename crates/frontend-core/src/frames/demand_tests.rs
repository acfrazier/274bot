//! Tests of [`super`].

use super::*;

#[test]
fn only_the_demanded_slot_is_wanted() {
    let demand = SceneDemand::default();
    assert!(!demand.wanted("ada"), "nothing is demanded at first");
    demand.set(Some("ada"));
    assert!(demand.wanted("ada"));
    assert!(!demand.wanted("bjorn"));
    demand.set(Some("bjorn"));
    assert!(!demand.wanted("ada"), "the demand moved with the focus");
    assert!(demand.wanted("bjorn"));
    demand.set(None);
    assert!(!demand.wanted("bjorn"), "released");
}

#[test]
fn the_empty_name_is_not_the_released_state() {
    let demand = SceneDemand::default();
    demand.set(Some(""));
    assert!(demand.wanted(""));
    demand.set(None);
    assert!(!demand.wanted(""));
}
