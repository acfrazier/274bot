use super::production::*;
use crate::*;

/// A Perform-step sender that always succeeds; watch steps only observe a
/// proof within their tick budget, so nothing is sent.
pub(crate) fn watch_send_noop(_client: &mut Client, _snapshot: &GameSnapshot) -> bool {
    true
}
/// Run the real catalog BoneBurier through inventory depletion, off-scene
/// banking, withdrawal and another burial. All stock is prepared before Start;
/// the harness only observes after that boundary.
pub(crate) fn bone_burier_scenario() -> Scenario {
    let watch = |name, arm| Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(watch_send_noop),
        },
        wait: Wait {
            // The off-scene trip may legitimately outlast the ordinary
            // 150-game-tick action watch. This budget was historically sized
            // from runner dirty snapshots (~1.25–1.5 per game tick): covering
            // the script's 120-second (200-game-tick) travel timeout needed
            // 200 * 1.5 = 300 old dirty increments, rounded to 320. That
            // numeric cap now allows 320 game ticks (192s). Without coins,
            // the Lumbridge -> Al Kharid route detours north (~155 game ticks
            // of walking); the old 240-dirty cap expired mid-walk.
            budget_ticks: if matches!(arm, Proof::BankItem { .. }) {
                320
            } else {
                SCRIPT_GOLD_WATCH_TICKS
            },
            arm,
        },
    };
    Scenario {
        name: "bone_burier",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "prepare five carried bones and twenty-eight banked bones",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        cheat(c, "setvar tutorial 1000");
                        cheat(c, "getvar tutorial");
                        cheat(c, "give bones 5");
                        cheat(c, "givebank bones 28");
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Chat {
                        needle: "get tutorial: 1000",
                    },
                    budget_ticks: 200,
                },
            },
            Step {
                name: "relog so the inv tab binds",
                kind: StepKind::Relog,
                wait: Wait {
                    arm: Proof::SideTabAvailable { index: 3 },
                    budget_ticks: 600,
                },
            },
            start_catalog_step(),
            watch(
                "watch the first five burials",
                Proof::StatXpGain { id: 5, min: 22 },
            ),
            watch(
                "watch the carried bones run out",
                Proof::ItemAtMost {
                    name: "Bones",
                    count: 0,
                },
            ),
            watch(
                "watch the script reach and open its stocked bank",
                Proof::BankItem {
                    name: "Bones",
                    count: 28,
                },
            ),
            watch(
                "watch the script withdraw a full pack",
                Proof::Item {
                    name: "Bones",
                    count: 28,
                },
            ),
            watch(
                "watch the bank stock decrease",
                Proof::BankItemAtMost {
                    name: "Bones",
                    count: 0,
                },
            ),
            watch("watch the script close its bank", Proof::BankClosed),
            // XP baselines are retained for the scenario: six normal bones
            // yield 27 integer XP. Five seed bones alone can yield only 22.
            watch(
                "watch a burial from the withdrawn pack",
                Proof::StatXpGain { id: 5, min: 27 },
            ),
        ],
        proof: Proof::StatXpGain { id: 5, min: 27 },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: SCRIPT_GOLD_DEADLINE,
            start_script: Some("BoneBurier"),
            terminal_shot: Some("bone_burier terminal"),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

const GENIE_LAMP_ID: i32 = 2528;
const LAMP_STRENGTH_STAT: i32 = 2;
pub(crate) const PRAYER_STAT: i32 = 5;

/// Real selected-289 lamp redemption while the existing BoneBurier catalog
/// script remains running. The fixture injects only the authentic lamp item;
/// the shared guardian owns Rub, skill selection, Confirm and dialogue drain.
pub(crate) fn lamp_redemption_scenario() -> Scenario {
    let watch = |name, arm| Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(watch_send_noop),
        },
        wait: Wait {
            arm,
            budget_ticks: SCRIPT_GOLD_WATCH_TICKS,
        },
    };
    let fresh_prayer = Proof::FreshStatXpGain {
        id: PRAYER_STAT,
        min: 1,
    };
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "prepare twenty-seven ordinary bones before Start",
        kind: StepKind::Perform {
            send: Box::new(|c, _| cheat(c, "give bones 27").is_sent()),
        },
        wait: Wait {
            arm: Proof::Item {
                name: "Bones",
                count: 27,
            },
            budget_ticks: 60,
        },
    });
    steps.push(start_catalog_step());
    steps.push(watch(
        "watch BoneBurier do real work before the lamp",
        fresh_prayer,
    ));
    steps.push(watch(
        "confirm no pre-injection continuation can seed the lamp episode",
        Proof::NoActiveContinue,
    ));
    steps.push(Step {
        name: "inject one authentic selected-289 genie lamp after Start",
        kind: StepKind::Perform {
            send: Box::new(|c, _| cheat(c, "give macro_genilamp 1").is_sent()),
        },
        wait: Wait {
            arm: Proof::ItemId {
                id: GENIE_LAMP_ID,
                count: 1,
            },
            budget_ticks: 60,
        },
    });
    steps.push(Step {
        name: "observe native lamp reward dialogue drain and hold release",
        kind: StepKind::ObserveLampRedemption {
            lamp_id: GENIE_LAMP_ID,
            reward_stat: LAMP_STRENGTH_STAT,
        },
        wait: Wait {
            arm: Proof::NoActiveContinue,
            budget_ticks: 60,
        },
    });
    steps.push(watch(
        "watch fresh BoneBurier Prayer XP after lamp release",
        fresh_prayer,
    ));

    Scenario {
        name: "lamp_redemption",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: fresh_prayer,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: SCRIPT_GOLD_DEADLINE,
            start_script: Some("BoneBurier"),
            terminal_shot: Some("lamp_redemption"),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

/// Shared live-script seed: stick `tutorial=1000`, then require an observed
/// relog and a fresh inventory tab before reseeding. The selected content's
/// `scripts/login_logout/logout.rs2:8,23` records `map_clock` then issues
/// `p_logout`; Engine 289's `engine/src/engine/World.ts:795-803,812-821`
/// retries pending logout saves every 15s and refuses a login while one is
/// pending. The host paces a same-world clean relog from its exit and probes
/// response 5 at 5s intervals within a 30s budget, under shared admission limits
/// (`crates/host-play/src/play_login.rs`, `clean_release_admission_at` and
/// `defer_clean_release_at`); generic fallback still waits 60s. Readiness is the
/// successful post-logout session, not a fixed sleep or the logout request itself.
/// Reseed tutorial in that session because the character-design kit close
/// queues `tutorial=1`, suppressing weapon tabs until `tutorial>400`.
pub(crate) fn script_live_seed_steps() -> Vec<Step> {
    vec![
        Step {
            name: "stick tutorial skip",
            kind: StepKind::Perform {
                send: Box::new(|c, _| {
                    cheat(c, crate::tutorial::TUTORIAL_SETVAR);
                    cheat(c, crate::tutorial::TUTORIAL_GETVAR);
                    true
                }),
            },
            wait: Wait {
                arm: Proof::Chat {
                    needle: crate::tutorial::TUTORIAL_CHAT_NEEDLE,
                },
                budget_ticks: 200,
            },
        },
        Step {
            name: "relog successfully so the inventory tab binds before Start",
            kind: StepKind::Relog,
            wait: Wait {
                arm: Proof::SideTabAvailable { index: 3 },
                budget_ticks: 600,
            },
        },
        Step {
            name: "reseed tutorial after relog and verify fresh value",
            kind: StepKind::Repeat {
                send: Box::new(|c, _| {
                    cheat(c, crate::tutorial::TUTORIAL_SETVAR);
                    cheat(c, crate::tutorial::TUTORIAL_GETVAR);
                    true
                }),
            },
            wait: Wait {
                // Fresh reply newer than the post-relog baseline the runner
                // latched at step start. A plain `Chat contains` can match a
                // pre-relog line in the same tick the reseed is sent.
                arm: Proof::FreshTutorial,
                budget_ticks: 200,
            },
        },
    ]
}

/// One real server-owned Strange Plant lifecycle. The upstream debugproc
/// spawns `macro_triffidseed` for the logged-in player; the shared Rust
/// guardian must probe the otherwise featureless adjacent seed, authenticate
/// the canonical growing response, retry without click spam, then pick the
/// ripe fruit. A send or growing message alone is not terminal evidence.
pub(crate) fn strange_plant_owned_scenario() -> Scenario {
    let fruit = Proof::Item {
        name: "Strange fruit",
        count: 1,
    };
    let mut steps = script_live_seed_steps();
    // Use the existing inert TradeBot file fixture so run-prepared can retain
    // the real post-Start macro injection while stripping every setup cheat.
    // An empty partner makes the fixture passive; the Rust guardian owns the
    // random lifecycle under test.
    steps.push(start_catalog_step());
    steps.push(Step {
        name: "spawn the upstream owned Strange Plant",
        kind: StepKind::Perform {
            send: Box::new(|c, _| cheat(c, "~macro_event 5").is_sent()),
        },
        wait: Wait {
            arm: Proof::Chat {
                needle: "The fruit isn't ready to be picked yet",
            },
            budget_ticks: 40,
        },
    });
    steps.push(Step {
        name: "watch the authenticated plant ripen and yield its fruit",
        kind: StepKind::Perform {
            send: Box::new(|_, _| true),
        },
        wait: Wait {
            arm: fruit,
            budget_ticks: 180,
        },
    });
    Scenario {
        name: "strange_plant_owned",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: fruit,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: Duration::from_secs(150),
            start_script: Some("TradeBot"),
            terminal_shot: Some("strange_plant_owned"),
            fixture_prereqs: Some(THIEVER_FIXTURE_PREREQS),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

pub(crate) const MAZE_SPAWNS: &[WorldTile] = &[
    WorldTile {
        x: 2891,
        z: 4597,
        level: 0,
    },
    WorldTile {
        x: 2933,
        z: 4597,
        level: 0,
    },
    WorldTile {
        x: 2933,
        z: 4555,
        level: 0,
    },
    WorldTile {
        x: 2891,
        z: 4555,
        level: 0,
    },
];
pub(crate) const MAZE_SHRINE: WorldTile = WorldTile {
    x: 2911,
    z: 4575,
    level: 0,
};

/// Verified unblocked Lumbridge courtyard tile. `mainlandAccount` hops to
/// `0_50_50_20_20` (3220,3220), which `map_blocked` rejects on return;
/// `macro_return_teleport` then Whoops-falls back to
/// `map_findsquare(0_50_50_21_18, 0, 2, lineofwalk)`. Live
/// `maze-native-fixed` stored baseline 3220,3220 and landed 3221,3218.
const MAZE_RETURN_STAND: WorldTile = WorldTile {
    x: 3221,
    z: 3218,
    level: 0,
};

/// One server-owned Maze lifecycle. `macro_mysterious_old_man_spawn` case
/// `macro_maze` is automatic (`npc_say` / `p_delay 1` / `npc_del` /
/// `start_macro_maze`); the fixture must not wait on that transient NPC.
/// After the mainland hop, stand on the unblocked courtyard tile so
/// `start_macro_maze` stores a return coord `macro_return_teleport` can
/// honour exactly. The observer captures that baseline, then sends one
/// authentic `~macro_event 8` and requires held canonical entry, door
/// progress, shrine, return/reward, and hold release.
pub(crate) fn maze_owned_scenario() -> Scenario {
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "stand on the unblocked Lumbridge courtyard return tile",
        kind: StepKind::Perform {
            send: Box::new(|c, _| {
                cheat(
                    c,
                    &tele_args(
                        MAZE_RETURN_STAND.level,
                        MAZE_RETURN_STAND.x,
                        MAZE_RETURN_STAND.z,
                    ),
                )
                .is_sent()
            }),
        },
        wait: Wait {
            arm: Proof::Arrived {
                x: MAZE_RETURN_STAND.x,
                z: MAZE_RETURN_STAND.z,
                level: MAZE_RETURN_STAND.level,
            },
            budget_ticks: 120,
        },
    });
    steps.push(start_catalog_step());
    steps.push(Step {
        name: "observe held Maze entry, door progress, shrine return, reward, and release",
        kind: StepKind::ObserveMazeCompletion {
            spawns: MAZE_SPAWNS,
            shrine: MAZE_SHRINE,
            shrine_radius: 4,
            min_progress: 8,
            entry_shot: "maze_owned entered",
            trigger: Some("~macro_event 8"),
        },
        wait: Wait {
            arm: Proof::IngameScene2,
            budget_ticks: 900,
        },
    });

    Scenario {
        name: "maze_owned",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: Proof::IngameScene2,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: Duration::from_secs(300),
            start_script: Some("TradeBot"),
            terminal_shot: Some("maze_owned final"),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

/// A Perform step whose sender does nothing: watch steps only observe their
/// `arm` proof within `budget_ticks`, so nothing is sent.
pub(crate) fn watch_step(name: &'static str, arm: Proof, budget_ticks: u32) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(watch_send_noop),
        },
        wait: Wait { arm, budget_ticks },
    }
}

/// A Perform step that sends one catalog cheat command and waits for `proof`.
pub(crate) fn command_step(name: &'static str, command: String, proof: Proof) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |client, _| api::interact::cheat(client, &command).is_sent()),
        },
        wait: Wait {
            arm: proof,
            budget_ticks: 100,
        },
    }
}
