use super::*;
use crate::snapshot::WorldTile;

#[test]
fn unpack_packed_coord_expands_map_and_local() {
    assert_eq!(
        unpack_packed_coord("0_44_52_2_23"),
        Some(WorldTile::new(2818, 3351, 0))
    );
    assert_eq!(
        unpack_packed_coord("3_50_50_63_0"),
        Some(WorldTile::new(3263, 3200, 3))
    );
}

#[test]
fn unpack_packed_coord_rejects_malformed_tokens() {
    for token in [
        "",
        "0_44_52_2",
        "0_44_52_2_23_1",
        "0_44_x_2_23",
        "0_44_52_2_",
        "4_44_52_2_23",
        "-1_44_52_2_23",
        "0_44_52_64_23",
        "0_44_52_2_-1",
        "0_44 _52_2_23",
    ] {
        assert_eq!(unpack_packed_coord(token), None, "{token:?}");
    }
}

#[test]
fn unpack_packed_coord_rejects_widening_overflow() {
    let huge = format!("0_{}_0_1_0", i32::MAX / 64 + 1);
    assert_eq!(unpack_packed_coord(&huge), None);
    let edge = format!("0_{}_0_63_0", i32::MAX / 64);
    assert_eq!(
        unpack_packed_coord(&edge),
        Some(WorldTile::new(i32::MAX, 0, 0))
    );
}

#[test]
fn skill_variants_sit_on_their_client_table_slots() {
    let mut named = Vec::new();
    for (index, name) in Skill::names.iter().enumerate() {
        match Skill::from_index(index) {
            Some(skill) => {
                assert_eq!(format!("{skill:?}").to_lowercase(), *name, "slot {index}");
                assert_eq!(skill.index(), index);
                named.push(*name);
            }
            None => assert_eq!(*name, "-unused-", "slot {index}"),
        }
    }
    assert_eq!(Skill::from_index(Skill::count), None);
    assert_eq!(Skill::playable_names().collect::<Vec<_>>(), named);
}

#[test]
fn entrana_cannon_parts_are_pack_only() {
    assert!(entrana_banned("cannon_parts", true));
    assert!(!entrana_banned("cannon_parts", false));
    assert!(entrana_banned("weapon_bow", false));
    assert!(!entrana_banned("food", true));
}
