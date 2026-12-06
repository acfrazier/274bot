use super::*;

/// Irena's desert-side stand (m51_48 local (38,42) = (3302,3114)).
const SHANTAY_DESERT_START: WorldTile = WorldTile {
    x: 3302,
    z: 3114,
    level: 0,
};
/// The Shantay bank chest's stand on the pass side (3308,3120).
const SHANTAY_PASS_DEST: WorldTile = WorldTile {
    x: 3308,
    z: 3120,
    level: 0,
};

/// Upstream `shantay-pass-route-test` start, west of the Shantay pass
/// (3246,3092); the tail reaches it with the same `tele` the upstream
/// fixture uses.
const SHANTAY_TOLL_START: WorldTile = WorldTile {
    x: 3246,
    z: 3092,
    level: 0,
};
/// Upstream `shantay-pass-route-test` destination: Varrock (3213,3424),
/// arrival radius 3.
const SHANTAY_VARROCK: WorldTile = WorldTile {
    x: 3213,
    z: 3424,
    level: 0,
};
/// Melee and Hitpoints seeded to 99 before the toll tail: combat 113, above
/// the 84 cap of the Ugthanki zones on the desert route.
const SHANTAY_TOLL_COMBAT_SKILLS: [&str; 4] = ["attack", "strength", "defence", "hitpoints"];

/// The `nav_shantay` scenario exercises both henge branches with exact
/// WalkTo arrival: from Irena, it walks to the Shantay bank chest with no
/// pass, using the free desert exit; it then gets a pass and walks back to
/// Irena through the paid branch. Both routes use the real loc and content.
/// The tail then ports upstream `shantay-pass-route-test`: from the
/// desert start with 10 coins and no pass, it walks to Varrock and must
/// finish with the toll paid.
pub(crate) fn nav_shantay_scenario() -> Scenario {
    Scenario {
        name: "nav_shantay",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "clear the backpack and teleport to Irena",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        cheat(c, "~clearinv");
                        cheat(c, "tele 0,51,48,38,42");
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: SHANTAY_DESERT_START.x,
                        z: SHANTAY_DESERT_START.z,
                        level: 0,
                    },
                    budget_ticks: 120,
                },
            },
            Step {
                name: "WalkTo the bank chest through the free desert exit",
                kind: StepKind::Walk {
                    dest: SHANTAY_PASS_DEST,
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: SHANTAY_PASS_DEST.x,
                        z: SHANTAY_PASS_DEST.z,
                        level: 0,
                    },
                    budget_ticks: 600,
                },
            },
            Step {
                name: "clear the backpack and give the Shantay pass",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        cheat(c, "~clearinv");
                        // The gated branch shows its first-crossing
                        // disclaimer dialog (three mesboxes + a "Go into
                        // Desert?" choice) when the player lacks the
                        // disclaimer item — give the disclaimer the script
                        // hands out after any prior crossing so the branch
                        // goes straight to the pass-handover chat the
                        // traveller drives for the loc-4031 hop.
                        cheat(c, "give thshantaydisc 1");
                        cheat(c, "give shantay_pass 1");
                        true
                    }),
                },
                // Wait for the pass to land so the following Walk's
                // WorldState can prove its consumed-item requirement.
                wait: Wait {
                    arm: Proof::Item {
                        name: "Shantay pass",
                        count: 1,
                    },
                    budget_ticks: 60,
                },
            },
            Step {
                name: "WalkTo back to Irena through the paid henge",
                kind: StepKind::Walk {
                    dest: SHANTAY_DESERT_START,
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: SHANTAY_DESERT_START.x,
                        z: SHANTAY_DESERT_START.z,
                        level: 0,
                    },
                    budget_ticks: 600,
                },
            },
            // This scenario's Never routing overlay refuses the desert walk
            // for the new level-3 account: Ugthanki (L42) and Desert Wolves
            // (L27) hunt (`desert.npc` `huntmode=cowardly`,
            // `check_nottoostrong=outside_wilderness`) players up to combat
            // 84 and 54. Seed the account's own melee stats to 99 (combat
            // 113), so neither can hunt it and the route is safe under the
            // overlay, then drain the level-up dialogs.
            Step {
                name: "set melee stats to 99 so the desert hunters ignore the account",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        for skill in SHANTAY_TOLL_COMBAT_SKILLS {
                            cheat(c, &format!("setstat {skill} 99"));
                        }
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Stat {
                        id: HITPOINTS_STAT,
                        min: 99,
                    },
                    budget_ticks: 60,
                },
            },
            drain_setstat_levelups_before_hostile_tele(),
            // ported from rs2b0t e2e/shantay-pass-route-test.ts @2de6bb23:
            // upstream fixture is the desert start with 10 coins only, an empty
            // bank and no pass (`~clearbank` and `~clearinv worn` here). The walk
            // is a plain Walk; walkResilient retries are the planner's job. The
            // upstream crossing-tile watcher (x3300-3306, z3118-3122, level 0) is
            // the walk's VisitedWithin latch. The "Go-through Shantay pass" and
            // "Al Kharid toll gate: crossed" lines are bot `log` output, not game
            // chat, and no proof reads them, so the toll is checked as the coins
            // reaching zero. Upstream's `speed 300` is not ported (the harness keeps
            // the 600ms engine speed), and its `--expect-unreachable` baseline is
            // not ported: that mode passes only when the route fails (upstream
            // `shantay-pass-route-test.ts:348-351`), which inverts this cell's oracle.
            Step {
                name: "clear the backpack, give the toll coins, and teleport to the desert start",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        cheat(c, "~clearinv");
                        cheat(c, "~clearinv worn");
                        cheat(c, "~clearbank");
                        cheat(c, "give coins 10");
                        cheat(
                            c,
                            &tele_args(
                                SHANTAY_TOLL_START.level,
                                SHANTAY_TOLL_START.x,
                                SHANTAY_TOLL_START.z,
                            ),
                        );
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: SHANTAY_TOLL_START.x,
                        z: SHANTAY_TOLL_START.z,
                        level: 0,
                    },
                    budget_ticks: 120,
                },
            },
            // The upstream fixture check before the walk: the toll coins are in
            // the backpack. ItemId is a lower bound (>= 10); the cleared
            // inventory and worn slots are the fixture's exact-stack part.
            Step {
                name: "the backpack holds the 10 toll coins before the walk",
                kind: StepKind::Perform {
                    send: Box::new(|_, _| true),
                },
                wait: Wait {
                    arm: Proof::ItemId {
                        id: COINS_ID,
                        count: 10,
                    },
                    budget_ticks: 60,
                },
            },
            Step {
                name: "WalkTo Varrock through the Shantay Pass and the Al Kharid toll gate",
                kind: StepKind::Walk {
                    dest: SHANTAY_VARROCK,
                },
                wait: Wait {
                    arm: Proof::VisitedWithin {
                        min_x: 3300,
                        max_x: 3306,
                        min_z: 3118,
                        max_z: 3122,
                        level: 0,
                    },
                    budget_ticks: 800,
                },
            },
            Step {
                name: "the walk ended within the Varrock arrival radius",
                kind: StepKind::Perform {
                    send: Box::new(|_, _| true),
                },
                wait: Wait {
                    arm: Proof::ArrivedNear {
                        x: SHANTAY_VARROCK.x,
                        z: SHANTAY_VARROCK.z,
                        level: 0,
                        radius: 3,
                    },
                    budget_ticks: 60,
                },
            },
            Step {
                name: "the Al Kharid toll took the 10 coins",
                kind: StepKind::Perform {
                    send: Box::new(|_, _| true),
                },
                wait: Wait {
                    arm: Proof::ItemIdAtMost {
                        id: COINS_ID,
                        count: 0,
                    },
                    budget_ticks: 20,
                },
            },
        ],
        proof: Proof::ArrivedNear {
            x: SHANTAY_VARROCK.x,
            z: SHANTAY_VARROCK.z,
            level: 0,
            radius: 3,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            nav: nav_test_paints(),
            deadline: Duration::from_secs(600),
            terminal_shot: Some("nav_shantay terminal"),
            ..Default::default()
        },
    }
}
