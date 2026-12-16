use super::*;

fn marker(mapfunction: Option<u16>, name: &str) -> LocDefinition {
    LocDefinition {
        name: name.to_string(),
        operations: Default::default(),
        active: false,
        mapfunction,
        width: 1,
        length: 1,
    }
}

#[test]
fn rev_289_and_377_high_mapfunction_ids_are_named_not_dropped() {
    assert_eq!(
        poi_name(274, &marker(Some(49), ""))
            .unwrap()
            .unwrap()
            .as_str(),
        "Agility Training"
    );
    assert_eq!(
        poi_name(289, &marker(Some(50), ""))
            .unwrap()
            .unwrap()
            .as_str(),
        "Vegetable Store"
    );
    assert_eq!(
        poi_name(377, &marker(Some(51), ""))
            .unwrap()
            .unwrap()
            .as_str(),
        "Slayer Master"
    );
    assert_eq!(
        poi_name(377, &marker(Some(56), ""))
            .unwrap()
            .unwrap()
            .as_str(),
        "Transportation"
    );
    assert_eq!(
        poi_name(377, &marker(Some(62), ""))
            .unwrap()
            .unwrap()
            .as_str(),
        "Stagnant Water"
    );
}

#[test]
fn unknown_mapfunction_falls_back_instead_of_dropping() {
    assert_eq!(
        poi_name(377, &marker(Some(57), ""))
            .unwrap()
            .unwrap()
            .as_str(),
        "Map Symbol 57"
    );
    assert_eq!(
        poi_name(377, &marker(Some(99), ""))
            .unwrap()
            .unwrap()
            .as_str(),
        "Map Symbol 99"
    );
    assert_eq!(poi_name(289, &marker(None, "")).unwrap(), None);
}
