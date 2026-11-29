use super::*;

fn projectile_blocked_melee_threat(melee: bool, ap: bool) -> ThreatEnvelope {
    let mut collision = collision_with_flags(48, 48, &[]);
    let mut flags = vec![0u32; 4 * 48 * 48];
    for z in 0..48 {
        flags[z * 48 + 20] = CollisionFlag::V_E as u32;
        flags[z * 48 + 21] = CollisionFlag::V_W as u32;
    }
    collision.attach_flags(flags);
    let zone = Zone::npc(
        WorldTile {
            x: 21,
            z: 24,
            level: 0,
        },
        2,
        ZoneClass::Always,
        u16::MAX,
        0,
    );
    let (_, threat) = mobile_acquisition(
        &collision,
        &|x, z| collision.flag(x, z, 0),
        &zone,
        MobileReach {
            size: 1,
            move_radius: 0,
            hunt_range: 1,
            attack_range: 8,
            target_radius: 9,
            melee,
            ap,
            line_of_sight: false,
            strategy: StepStrategy::Normal,
        },
        0,
    )
    .unwrap();
    threat
}

#[test]
fn mixed_styles_preserve_melee_contact_when_projectile_sight_fails() {
    let ap_only = projectile_blocked_melee_threat(false, true);
    let mixed = projectile_blocked_melee_threat(true, true);

    assert!(!threat_bit(&ap_only, 20, 24));
    assert!(threat_bit(&mixed, 20, 24));
}

#[test]
fn parsed_mode_union_uses_the_ap_tether_after_melee_contact() {
    let content = SyntheticHunterContent::new(0, false, false);
    content.write(
        "scripts/configs/hunters.hunt",
        "[aggressive_ranged]\ntype=player\ncheck_nottoostrong=off\nfind_newmode=opplayer2\n\
         [support]\ntype=player\ncheck_nottoostrong=off\nfind_newmode=opplayer2\n",
    );
    content.write(
        "scripts/areas/style.rs2",
        "[ai_opplayer2,thrower]\nnpc_setmode(applayer2);\n",
    );
    let mut collision = collision_with_flags(64, 64, &[]);
    collision.origin = WorldTile {
        x: 2819,
        z: 3566,
        level: 0,
    };
    collision.attach_flags(vec![0u32; 4 * 64 * 64]);
    let derived = derive_synthetic_hunter_zones(&content, &collision);
    let zone_index = synthetic_thrower_zone_index(&derived.table);
    let threat = derived
        .table
        .threat_envelopes()
        .iter()
        .find(|threat| usize::from(threat.zone) == zone_index)
        .unwrap();

    assert_eq!((threat.min_x, threat.max_x), (2823, 2879));
    assert_eq!(
        derived.table.threat_contains(
            u16::try_from(zone_index).unwrap(),
            WorldTile {
                x: 2879,
                z: 3598,
                level: 0,
            },
        ),
        Some(true),
        "maxrange 2 plus AP attackrange 8 extends threat past the melee tether"
    );
}
