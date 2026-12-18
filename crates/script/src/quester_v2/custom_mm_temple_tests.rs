use super::*;

#[test]
fn aunt_safe_window_excludes_garden_and_approaching_patrol8() {
    assert!(!aunt_tile_safe(tile(2742, 2794)));
    assert!(!aunt_tile_safe(tile(2743, 2792)));
    assert!(!aunt_tile_safe(tile(2737, 2794)));
    assert!(aunt_tile_safe(tile(2743, 2787)));
    assert!(aunt_tile_safe(tile(2733, 2792)));
}

#[test]
fn blocked_when_all_three_guards_at_spawn() {
    let guards = [tile(2803, 2785), tile(2805, 2783), tile(2805, 2786)];
    assert_eq!(
        next_live_step(tile(2803, 2784), APPROACH_TILE, &guards, true),
        None
    );
}

#[test]
fn sprints_south_middle_lane_without_entering_firepit_pocket() {
    let guards = [tile(2803, 2785), tile(2805, 2782), tile(2805, 2786)];
    let step = next_live_step(tile(2803, 2784), APPROACH_TILE, &guards, true);
    assert_eq!(step, Some(tile(2806, 2784)));
    let step2 = next_live_step(tile(2806, 2784), APPROACH_TILE, &guards, true);
    assert_eq!(step2, Some(APPROACH_TILE));
    // Even if south guard steps west to (2804, 2783), never enter the firepit pocket (2805..2806, 2782).
    let pocket_trap = [tile(2803, 2785), tile(2804, 2783), tile(2805, 2786)];
    assert_eq!(
        next_live_step(tile(2803, 2782), APPROACH_TILE, &pocket_trap, true),
        None
    );
}

#[test]
fn uses_north_lane_when_north_guard_steps_west() {
    let guards = [tile(2803, 2785), tile(2805, 2783), tile(2804, 2787)];
    let step = next_live_step(tile(2804, 2786), APPROACH_TILE, &guards, true);
    assert_eq!(step, Some(tile(2806, 2786)));
}

#[test]
fn exits_temple_around_north_guard_from_climb_landing() {
    let guards = [tile(2803, 2785), tile(2804, 2783), tile(2805, 2786)];
    let step = EXIT_TILES
        .iter()
        .find_map(|&goal| next_live_step(tile(2806, 2787), goal, &guards, false));
    assert_eq!(step, Some(tile(2806, 2788)));
    let next = next_live_step(tile(2806, 2788), tile(2800, 2787), &guards, false);
    assert_eq!(next, Some(tile(2804, 2788)));
}

#[test]
fn exits_from_east_alcove_around_south_guard() {
    // Trapdoor (2807, 2785) is statically blocked (f1), so landing at (2807, 2784)
    // must walk south along x=2807 around a guard on (2805, 2783).
    let guards = [tile(2803, 2785), tile(2805, 2783), tile(2805, 2786)];
    assert_eq!(
        next_live_step(tile(2807, 2784), TRAPDOOR_TILE, &guards, false),
        None
    );
    let step = EXIT_TILES
        .iter()
        .find_map(|&goal| next_live_step(tile(2807, 2784), goal, &guards, false));
    assert_eq!(step, Some(tile(2807, 2782)));
}

#[test]
fn escapes_west_when_guards_pin_player_at_south_entry() {
    let guards = [tile(2802, 2783), tile(2803, 2782), tile(2805, 2786)];
    assert_eq!(
        next_live_step(tile(2802, 2782), tile(2803, 2782), &guards, true),
        None
    );
    assert_eq!(
        next_live_step(tile(2802, 2782), ENTRY_TILE, &guards, true),
        None
    );
    let step = LURE_TILES
        .iter()
        .find_map(|&goal| next_live_step(tile(2802, 2782), goal, &guards, true));
    assert!(step.is_some());
}

#[test]
fn flanks_south_or_north_around_three_guard_wall() {
    // R126 pincer: all three 2x2 guards lined up on x=2802..=2803 covering z=2782..=2787.
    // The 13-tile-tall temple wing (z=2779..=2791) lets the player reach wing lures without
    // ever entering the firepit edge pockets (x>=2804, z in {2782, 2788}).
    let guards = [tile(2802, 2782), tile(2802, 2784), tile(2802, 2786)];
    let step = LURE_TILES
        .iter()
        .find_map(|&goal| next_live_step(tile(2800, 2784), goal, &guards, true));
    assert!(step.is_some());
    // Never step into the static 4x4 firepits at (2804..=2807, z<=2781 or z>=2789).
    assert!(is_blocked(tile(2804, 2781), &[], false));
    assert!(is_blocked(tile(2804, 2789), &[], false));
}
