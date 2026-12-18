use api::snapshot::WorldTile;
use nav_planner::router::AvoidRect;
use nav_planner::transport::WildernessRules;
use nav_planner::zones::{
    CatalogAvoidError, Zone, ZoneClass, ZoneGrid, ZoneGroup, ZoneKind, ZoneKindFlags, ZoneTable,
    ZoneTableParts,
};

fn sample_table(include_wwm: bool, include_draynor: bool) -> ZoneTable {
    let mut zones = Vec::new();
    let mut kinds = Vec::new();
    let mut groups = Vec::new();

    if include_wwm {
        let kind_idx = kinds.len() as u16;
        kinds.push(ZoneKind::new(
            "wolf",
            "Wolf",
            96,
            25,
            ZoneKindFlags {
                ap: true,
                vis_off: false,
            },
        ));
        let zone_idx = zones.len() as u16;
        let mut zone = Zone::npc(
            WorldTile::new(2850, 3480, 0),
            4,
            ZoneClass::LevelRule,
            50,
            kind_idx,
        );
        zone.group = groups.len() as u16;
        zones.push(zone);
        groups.push(ZoneGroup::new(
            "white-wolf-mountain",
            "White Wolf Mountain",
            AvoidRect {
                min_x: 2828,
                max_x: 2878,
                min_z: 3436,
                max_z: 3538,
                level: None,
            },
            vec![zone_idx],
        ));
    }

    if include_draynor {
        let kind_idx = kinds.len() as u16;
        kinds.push(ZoneKind::new(
            "jail-guard",
            "Jail guard",
            917,
            26,
            ZoneKindFlags {
                ap: true,
                vis_off: false,
            },
        ));
        let group_idx = groups.len() as u16;
        let first_idx = zones.len() as u16;
        let mut first = Zone::npc(
            WorldTile::new(3110, 3240, 0),
            2,
            ZoneClass::LevelRule,
            52,
            kind_idx,
        );
        first.group = group_idx;
        zones.push(first);
        let second_idx = zones.len() as u16;
        let mut second = Zone::npc(
            WorldTile::new(3125, 3245, 0),
            3,
            ZoneClass::LevelRule,
            52,
            kind_idx,
        );
        second.group = group_idx;
        zones.push(second);
        groups.push(ZoneGroup::new(
            "draynor-jail-guards",
            "Draynor jail guards",
            AvoidRect {
                min_x: 3096,
                max_x: 3140,
                min_z: 3224,
                max_z: 3262,
                level: Some(0),
            },
            vec![first_idx, second_idx],
        ));
    }

    ZoneTable::from_parts(
        ZoneTableParts {
            zones,
            kinds,
            groups,
            carves: Vec::new(),
            shapes: Vec::new(),
        },
        ZoneGrid {
            origin: WorldTile::new(2800, 3200, 0),
            cols: 400,
            rows: 400,
        },
        &WildernessRules::default(),
    )
    .expect("valid sample zone table")
}

#[test]
fn white_wolf_mountain_emits_group_rect_unconditionally() {
    let table = sample_table(true, false);
    let mut out = Vec::new();
    table
        .push_catalog_avoid(
            "white-wolf-mountain",
            WorldTile::new(2850, 3480, 0),
            WorldTile::new(2851, 3481, 0),
            Some(126),
            &mut out,
        )
        .expect("wwm resolves");
    assert_eq!(
        out,
        vec![AvoidRect {
            min_x: 2828,
            max_x: 2878,
            min_z: 3436,
            max_z: 3538,
            level: None,
        }]
    );
}

#[test]
fn draynor_jail_guards_member_rects_and_eligibility() {
    let table = sample_table(false, true);
    let outside_a = WorldTile::new(3090, 3240, 0);
    let outside_b = WorldTile::new(3150, 3240, 0);
    let inside_first = WorldTile::new(3110, 3240, 0);
    let expected_members = vec![
        AvoidRect {
            min_x: 3108,
            max_x: 3112,
            min_z: 3238,
            max_z: 3242,
            level: Some(0),
        },
        AvoidRect {
            min_x: 3122,
            max_x: 3128,
            min_z: 3242,
            max_z: 3248,
            level: Some(0),
        },
    ];

    let mut at_cap = Vec::new();
    table
        .push_catalog_avoid(
            "draynor-jail-guards",
            outside_a,
            outside_b,
            Some(50),
            &mut at_cap,
        )
        .expect("draynor resolves at combat 50");
    assert_eq!(at_cap, expected_members);

    let mut unknown_combat = Vec::new();
    table
        .push_catalog_avoid(
            "draynor-jail-guards",
            outside_a,
            outside_b,
            None,
            &mut unknown_combat,
        )
        .expect("draynor resolves with unknown combat");
    assert_eq!(unknown_combat, expected_members);

    let mut above_cap = Vec::new();
    table
        .push_catalog_avoid(
            "draynor-jail-guards",
            outside_a,
            outside_b,
            Some(51),
            &mut above_cap,
        )
        .expect("draynor skipped above combat 50");
    assert!(above_cap.is_empty());

    let mut endpoint_inside = Vec::new();
    table
        .push_catalog_avoid(
            "draynor-jail-guards",
            inside_first,
            outside_b,
            Some(3),
            &mut endpoint_inside,
        )
        .expect("draynor skipped when endpoint inside member");
    assert!(endpoint_inside.is_empty());
}

#[test]
fn catalog_avoid_errors_for_unknown_id_and_missing_geometry() {
    let table = sample_table(false, false);
    let mut out = Vec::new();
    let from = WorldTile::new(3090, 3240, 0);
    let to = WorldTile::new(3150, 3240, 0);

    assert_eq!(
        table.push_catalog_avoid("death-plateau-throwers", from, to, Some(3), &mut out),
        Err(CatalogAvoidError::UnknownId)
    );
    assert_eq!(
        table.push_catalog_avoid("draynor-jail-guards", from, to, Some(99), &mut out),
        Err(CatalogAvoidError::MissingGroupGeometry)
    );
    assert!(out.is_empty());
}
