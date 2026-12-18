use super::*;
use crate::{game_data::for_revision, selected::ClientRevision};

#[test]
fn ordinary_ids_follow_configs_even_when_renumbered_and_reordered() {
    let data = for_revision(ClientRevision::R289).unwrap();
    let mut second = data.loc_by_config("ironrock2").unwrap().clone();
    let mut first = data.loc_by_config("ironrock1").unwrap().clone();
    second.id = 23;
    first.id = 71;
    let rows = [second, first];
    assert_eq!(
        ordinary_rock_ids(&rows, "iron").unwrap().as_slice(),
        &[71, 23]
    );
    assert!(ordinary_rock_ids(&rows[..1], "iron").is_none());
}

#[test]
fn selected_mining_targets_keep_ordinary_quest_and_gas_rocks_separate() {
    for revision in [
        ClientRevision::R274,
        ClientRevision::R289,
        #[cfg(not(no_local_game_data_377))]
        ClientRevision::R377,
    ] {
        let data = for_revision(revision).unwrap();
        for (name, ids) in ROCK_TYPE_IDS {
            assert_eq!(
                selected_rock_ids_for_name(&data, name).as_deref(),
                Some(ids),
                "{revision:?} {name}"
            );
        }
        assert_eq!(
            selected_rock_ids_for_name(&data, "  cOpPeR ")
                .unwrap()
                .as_slice(),
            &[2090, 2091]
        );
        assert_eq!(
            selected_rock_ids_for_name(&data, "Blurite")
                .unwrap()
                .as_slice(),
            &[2110]
        );
        assert_eq!(
            selected_rock_ids_for_name(&data, "Limestone").as_deref(),
            (revision != ClientRevision::R377).then_some(&[4027, 4028, 4029][..])
        );
        assert!(selected_rock_ids_for_name(&data, "gems").is_none());
        assert!(selected_rock_ids_for_name(&data, "macro_copper").is_none());
        assert_eq!(
            gas_rock_ids(&data, data.mining_hazards()).unwrap(),
            (2119..=2139).collect::<Vec<_>>()
        );
        assert_eq!(gas_rock_ids(&data, None), Err(FAMILY_UNAVAILABLE));
    }
}
