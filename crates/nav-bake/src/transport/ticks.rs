//! Engine tick costs per transport kind: the operation base, the m8aq extras
//! table, and the fixed teleport channels.

/// Spell teleport ticks: OP_BASE 1 + the `player_teleport_normal` cast
/// `p_delay(2)` (the spell's whole channel).
pub(super) const SPELL_TELEPORT_TICKS: i32 = 3;
/// Jewellery rub teleport ticks: OP_BASE 1 + the rub script's `p_delay(1)`.
pub(super) const JEWELLERY_TELEPORT_TICKS: i32 = 2;
/// Spirit-tree teleport ticks: OP_BASE 1 + the `spirit_tree_tele` label's
/// `p_delay(0)` (the tree's whole channel).
pub(super) const SPIRIT_TREE_TICKS: i32 = 1;
/// Lever teleport ticks: OP_BASE 1 + the `p_delay(1)` + `p_delay(0)` in
/// `wilderness_lever.rs2` (the pull channel's whole channel; the once-only
/// warning dialog is execute, not search).
pub(super) const LEVER_TICKS: i32 = 2;
/// Essence-mine wizard teleport ticks: OP_BASE 1 + the `p_delay(4)` in
/// `teleport_to_essence_mine` (the portal channel's whole channel).
pub(super) const ESSENCE_MINE_TICKS: i32 = 5;

/// Engine operation cost for invoking a transport.
pub(super) const OP_BASE_TICKS: i32 = 1;
/// Standard ladder extras include the arrival delay and `p_delay(0)`.
pub(super) const ARRIVAL_DELAY_TICKS: i32 = 1;
pub(super) const P_DELAY_BASE_TICKS: i32 = 1;
pub(super) const LADDER_EXTRA_TICKS: i32 = ARRIVAL_DELAY_TICKS + P_DELAY_BASE_TICKS;

/// m8aq `costs.ts` `BY_NAME` extras (ladders/stairs/shortcuts relevant to the
/// parsed scripts). A loc name absent here is unpriced, like `SKIP_UNPRICED`.
/// Edge ticks = `OP_BASE_TICKS` + extra.
pub(super) const EXTRA_TICKS: &[(&str, i32)] = &[
    // ladders.rs2: two ticks for a climb, one for a shipladder / wizard tower.
    ("ship_ladder", LADDER_EXTRA_TICKS),
    ("ship_laddertop", LADDER_EXTRA_TICKS),
    ("laddertop", LADDER_EXTRA_TICKS),
    ("ladder", LADDER_EXTRA_TICKS),
    ("laddermiddle", LADDER_EXTRA_TICKS),
    ("laddertop_directional", LADDER_EXTRA_TICKS),
    ("ladder_directional", LADDER_EXTRA_TICKS),
    ("ladder_cellar", LADDER_EXTRA_TICKS),
    ("ladder_from_cellar", LADDER_EXTRA_TICKS),
    ("ladder_from_cellar_directional", LADDER_EXTRA_TICKS),
    ("ladder_cellar_inside_down", LADDER_EXTRA_TICKS),
    // trapdoors.rs2: Open then Climb-down / p_telejump z±6400.
    ("trapdoor", 2),
    ("trapdoor_open", 2),
    ("trapdoor_level1", 2),
    ("trapdoor_open_level1", 2),
    ("phoenixladder", 2),
    ("grandtree_laddermiddle", 2),
    ("laddertop_norim", 2),
    ("shipladder_angled", 1),
    ("shipladder_top_angled", 1),
    ("wizards_tower_laddertop", 1),
    ("wizards_tower_ladder", 1),
    // stairs.rs2.
    ("stairs", 1),
    ("stairstop", 1),
    ("spookystairs", 1),
    ("spookystairstop", 1),
    ("stairs_cellar", 1),
    ("loc_1734", 1),
    ("loc_1736", 1),
    ("outdoorstairs_wooden_bottom", 1),
    ("cryptstairsdown", 1),
    ("cryptstairsup", 1),
    ("board_game_stairs_top", 1),
    ("board_game_stairs_base", 1),
    ("board_game_stairs_grey_all", 1),
    ("board_game_stairs_grey_top", 1),
    ("board_game_stairs_grey_base", 1),
    ("board_game_stairs_grey_base2", 1),
    ("yanillestairsdown", 0),
    ("yanillestairsup", 0),
    ("spiralstairs", 0),
    ("spiralstairsmiddle", 0),
    ("spiralstairstop", 0),
    ("spiralstairs_wooden", 0),
    // Revision 377 stairs.rs2 names the Lumbridge spiral staircase by id.
    // These handlers have no p_arrivedelay or p_delay, like spiralstairs above.
    ("scenery_1738", 0),
    ("scenery_1739", 0),
    ("scenery_1740", 0),
    // Revision 377 stairs.rs2:1175-1201: Wizard's Tower's direct
    // p_telejump handlers have no arrival delay or p_delay.
    ("fai_wiztower_spiralstairs", 0),
    ("fai_wiztower_spiralstairs_middle", 0),
    ("fai_wiztower_spiralstairstop", 0),
    // Miscellania castle: the same `p_arrivedelay; p_telejump(movecoord(
    // coord, 0, ±1, 0))` Climb-up/-down bodies as `spiralstairsmiddle`.
    ("spiralstairsmiddle_wooden", 0),
    ("spiralstairstop_wooden", 0),
    ("balance40up", 0),
    ("woodenstairs", 0),
    ("woodenstairstop", 0),
    // agility shortcuts.
    ("fullstyle", 1),
    ("watchshortcut", 0),
    ("castlecrumbly", 2),
    // agility_dungeon.rs2: Walk-across the Yanille balancing ledge
    // (forcemove 8 tiles + p_delay).
    ("balancing_ledge3", 8),
    // island_rope_swing: curated extra=1 (ticks=2), fullstyle exactmove
    // analogue. Source does not publish a nav extra; unmeasured.
    ("tree_ropeswing1", 1),
    ("tree_ropeswing2", 1),
    ("tree_ropeswing3", 1),
];

pub(super) fn extra_ticks(name: &str) -> Option<i32> {
    EXTRA_TICKS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, extra)| *extra)
}
pub(super) fn edge_ticks(extra: i32) -> Option<i32> {
    OP_BASE_TICKS.checked_add(extra)
}

pub(super) fn delay_ticks(delay: i32) -> Option<i32> {
    if delay < 0 {
        None
    } else {
        delay.checked_add(P_DELAY_BASE_TICKS)
    }
}
