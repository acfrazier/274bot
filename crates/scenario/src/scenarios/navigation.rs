use std::sync::{Arc, Mutex};

use api::snapshot::ChatLineView;

use super::combat::{BRASS_KEY_ID, RUNE_SCIMITAR_ID};
use super::pair::{follow_step, nav_kit_steps, tele_step};
use super::production::{COINS_ID, HITPOINTS_STAT, MAGIC_STAT};
use super::shop::{shop_buyout_open_npc_bank, GUNDAI_BANK_APPROACH};
use crate::*;
mod navigation_doors;
mod navigation_mage_bank;
mod navigation_routes;
mod navigation_shantay;

pub(crate) use navigation_doors::{nav_door_scenario, nav_quest_door_scenario, CLOSED_ID, OPEN_ID};
pub(crate) use navigation_mage_bank::nav_mage_arena_bank_scenario;
pub(crate) use navigation_routes::nav_routes_scenario;
pub(crate) use navigation_shantay::nav_shantay_scenario;

/// Vigroy's Shilo Village cart driver tile (npc 511, m44_46 local
/// (18,10)): the `at` of the packed Shilo→Brimhaven Npc edge.
const SHILO_DRIVER: WorldTile = WorldTile {
    x: 2834,
    z: 2954,
    level: 0,
};
/// The Shilo→Brimhaven cart's landing tile (m43_50 local (24,14)): the
/// packed edge's `to`.
const BRIM_CART: WorldTile = WorldTile {
    x: 2776,
    z: 3214,
    level: 0,
};

/// The `nav_cart` scenario: set `%zombiequeen` to 15 on the `test` account,
/// then relog so the completed Shilo Village journal row reaches the client.
/// Content defines `^zombiequeen_complete = 15`
/// (`content/scripts/general/configs/quest.constant:62`). Give the fare,
/// teleport to Vigroy and follow the cart hop to Brimhaven. Both drivers
/// refuse the journey below the completion value
/// (`area_shilo/scripts/vigroy.rs2:17-20`,
/// `area_brimhaven/scripts/hajedy.rs2:17-20,26-29`).
pub(crate) fn nav_cart_scenario() -> Scenario {
    let driver = SHILO_DRIVER;
    let dest = BRIM_CART;
    Scenario {
        name: "nav_cart",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "set Shilo Village complete on the test account",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        cheat(c, "setvar zombiequeen 15");
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: 3220,
                        z: 3220,
                        level: 0,
                    },
                    budget_ticks: 30,
                },
            },
            Step {
                name: "relog so the Shilo Village journal refreshes",
                kind: StepKind::Relog,
                wait: Wait {
                    arm: Proof::SideTabAvailable { index: 3 },
                    budget_ticks: 600,
                },
            },
            Step {
                name: "verify Shilo Village completion in the journal",
                kind: StepKind::Perform {
                    send: Box::new(|_, _| true),
                },
                wait: Wait {
                    arm: Proof::QuestDone {
                        name: "Shilo Village",
                    },
                    budget_ticks: 200,
                },
            },
            Step {
                name: "give the fare and tele to the Shilo cart driver",
                kind: StepKind::Perform {
                    send: Box::new(move |c, _| {
                        cheat(c, "give coins 500");
                        cheat(c, &tele_args(driver.level, driver.x, driver.z));
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: driver.x,
                        z: driver.z,
                        level: driver.level,
                    },
                    budget_ticks: 120,
                },
            },
            Step {
                name: "follow the cart to Brimhaven",
                kind: StepKind::Follow { dest },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: dest.x,
                        z: dest.z,
                        level: dest.level,
                    },
                    budget_ticks: 600,
                },
            },
        ],
        proof: Proof::Arrived {
            x: dest.x,
            z: dest.z,
            level: dest.level,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            nav: nav_test_paints(),
            deadline: Duration::from_secs(360),
            terminal_shot: Some("nav_cart terminal"),
            ..Default::default()
        },
    }
}

/// Aubury's Varrock rune-shop anchor (3253,3401): `^essence_mine_to_aubury`
/// = `0_50_53_53_9` — the tile the mine exit portal returns to after
/// entering through Aubury.
const AUBURY_ANCHOR: WorldTile = WorldTile {
    x: 3253,
    z: 3401,
    level: 0,
};
/// Shop-side setup beside Aubury's authored home (3253,3402), not the
/// essence session's separate return anchor.
const AUBURY_SHOP_STAND: WorldTile = WorldTile {
    x: 3254,
    z: 3402,
    level: 0,
};
/// The Rune Essence mine pad (m45_75 local (32,33)): the packed entry
/// edge's landing anchor (the real landing is randomised in the mine).
const MINE_PAD: WorldTile = WorldTile {
    x: 2912,
    z: 4833,
    level: 0,
};

/// The `nav_essence` scenario: the EssenceSession execute twin. Log in
/// `test`/`test`, mainland-hop into the Lumbridge courtyard, seed only
/// Rune Mysteries, and relog to observe its completed journal state.
/// Whole-world quest completion queues unrelated rewards and can still
/// own the player when the transport fixture starts. Enter from beside
/// Aubury, then follow the session-gated exit back to his return anchor.
pub(crate) fn nav_essence_scenario() -> Scenario {
    Scenario {
        name: "nav_essence",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "seed Rune Mysteries without unrelated quest rewards",
                kind: StepKind::Repeat {
                    send: Box::new(|c, _| {
                        cheat(c, "setvar tutorial 1000");
                        cheat(c, "setvar runemysteries 6");
                        cheat(c, "getvar runemysteries");
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Chat {
                        needle: "get runemysteries: 6",
                    },
                    budget_ticks: 120,
                },
            },
            Step {
                name: "relog so the Rune Mysteries journal refreshes",
                kind: StepKind::Relog,
                wait: Wait {
                    arm: Proof::QuestDone {
                        name: "Rune Mysteries Quest",
                    },
                    budget_ticks: 600,
                },
            },
            Step {
                name: "tele to Aubury's shop",
                kind: StepKind::Perform {
                    send: Box::new(move |c, _| {
                        cheat(
                            c,
                            &tele_args(
                                AUBURY_SHOP_STAND.level,
                                AUBURY_SHOP_STAND.x,
                                AUBURY_SHOP_STAND.z,
                            ),
                        );
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: AUBURY_SHOP_STAND.x,
                        z: AUBURY_SHOP_STAND.z,
                        level: AUBURY_SHOP_STAND.level,
                    },
                    budget_ticks: 120,
                },
            },
            Step {
                name: "follow into the essence mine",
                kind: StepKind::Follow { dest: MINE_PAD },
                wait: Wait {
                    arm: Proof::EssenceMine,
                    budget_ticks: 600,
                },
            },
            Step {
                name: "follow out to Aubury through the exit portal",
                kind: StepKind::Follow {
                    dest: AUBURY_ANCHOR,
                },
                wait: Wait {
                    arm: Proof::ArrivedNear {
                        x: AUBURY_ANCHOR.x,
                        z: AUBURY_ANCHOR.z,
                        level: AUBURY_ANCHOR.level,
                        radius: 2,
                    },
                    budget_ticks: 600,
                },
            },
        ],
        proof: Proof::ArrivedNear {
            x: AUBURY_ANCHOR.x,
            z: AUBURY_ANCHOR.z,
            level: AUBURY_ANCHOR.level,
            radius: 2,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            nav: nav_test_paints(),
            deadline: Duration::from_secs(360),
            terminal_shot: Some("nav_essence terminal"),
            ..Default::default()
        },
    }
}

/// Stand at the authored maze entrance, one tile north of Elkoy's home
/// (npc 473 at m39_49 local (8,55)). Never set up on the NPC's own tile.
const ELKOY_MAZE_SIDE: WorldTile = WorldTile {
    x: 2504,
    z: 3192,
    level: 0,
};
/// The village maze coord (`^elkoy_maze_coord = 0_39_49_19_23`): the
/// packed escort edge's `to` — the exact tile the maze-side Elkoy's
/// `p_telejump(` lands on (the script's own landing, never a snap).
const ELKOY_MAZE_COORD: WorldTile = WorldTile {
    x: 2515,
    z: 3159,
    level: 0,
};

/// The `nav_elkoy` scenario: the Elkoy OP_NPC execute twin. Log in
/// `test`/`test`, mainland-hop into the Lumbridge courtyard, seed only
/// Tree Gnome Village and relog to observe its completed journal state.
/// Follow from beside maze-side Elkoy through the real NPC escort and
/// its "Yes please." choice to the exact content landing (2515,3159).
pub(crate) fn nav_elkoy_scenario() -> Scenario {
    let driver = ELKOY_MAZE_SIDE;
    let dest = ELKOY_MAZE_COORD;
    Scenario {
        name: "nav_elkoy",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "seed Tree Gnome Village without unrelated quest rewards",
                kind: StepKind::Repeat {
                    send: Box::new(|c, _| {
                        cheat(c, "setvar tutorial 1000");
                        cheat(c, "setvar treequest 9");
                        cheat(c, "getvar treequest");
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Chat {
                        needle: "get treequest: 9",
                    },
                    budget_ticks: 120,
                },
            },
            Step {
                name: "relog so the Tree Gnome Village journal refreshes",
                kind: StepKind::Relog,
                wait: Wait {
                    arm: Proof::QuestDone {
                        name: "Tree Gnome Village",
                    },
                    budget_ticks: 600,
                },
            },
            Step {
                name: "tele to the maze-side Elkoy",
                kind: StepKind::Perform {
                    send: Box::new(move |c, _| {
                        cheat(c, &tele_args(driver.level, driver.x, driver.z));
                        true
                    }),
                },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: driver.x,
                        z: driver.z,
                        level: driver.level,
                    },
                    budget_ticks: 120,
                },
            },
            Step {
                name: "follow Elkoy into the village",
                kind: StepKind::Follow { dest },
                wait: Wait {
                    arm: Proof::Arrived {
                        x: dest.x,
                        z: dest.z,
                        level: dest.level,
                    },
                    budget_ticks: 600,
                },
            },
        ],
        proof: Proof::Arrived {
            x: dest.x,
            z: dest.z,
            level: dest.level,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            nav: nav_test_paints(),
            deadline: Duration::from_secs(360),
            terminal_shot: Some("nav_elkoy terminal"),
            ..Default::default()
        },
    }
}

/// The packed dueling-ring landing: the Al Kharid Duel Arena (m51_50
/// local (51,35)) — the `to` of the packed `ring_of_dueling_8` rub edge
/// (obj 2552, `opheld4`), a random standable tile within the
/// `map_findsquare` scatter, never the tile exactly.
const DUEL_ARENA: WorldTile = WorldTile {
    x: 3315,
    z: 3235,
    level: 0,
};

/// The `nav_tele` scenario: the packed Teleport execute twin. Log in
/// `test`/`test`, mainland-hop into the Lumbridge courtyard, clear the
/// persistent slot's backpack (`~clearinv`) and cheat-give a charged
/// dueling ring (the packed jewellery rub edge's `item_req`), then
/// `Follow` with `allow_teleports` on to the Al Kharid Duel Arena —
/// a destination the 2-game-tick rub edge always beats (the walk is toll-
/// gated and over a hundred game ticks, so the packed leg only ever routes
/// when the layer is on and the item is held). The traveller rubs the
/// held ring (`OpTarget::Item` + option 4 — never the WalkTo `::tele`
/// cheat), answers the destination choice the rub opens, and PASSes on
/// `TravelOutcome::Arrived` within the packed landing's scatter radius.
/// Relog after the mainland hop is required: `mainland_hop` does not
/// refresh tutorial-locked side icons, and the jewellery arm waits on
/// `inventory()` (the bound inv tab), not the `inv()` fallback.
pub(crate) fn nav_tele_scenario() -> Scenario {
    let dest = DUEL_ARENA;
    Scenario {
        name: "nav_tele",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps: vec![
            Step {
                name: "relog so the inventory tab binds",
                kind: StepKind::Relog,
                wait: Wait {
                    // mainlandAccount tele+setvar does not relog; side icons
                    // stay tutorial-locked. The jewellery hop reads
                    // snapshot.inventory(), which needs side tab 3.
                    arm: Proof::SideTabAvailable { index: 3 },
                    budget_ticks: 600,
                },
            },
            Step {
                name: "clear the backpack and give the charged dueling ring",
                kind: StepKind::Perform {
                    send: Box::new(|c, _| {
                        // The persistent `test` slot's backpack fills up
                        // across prior live twins, so the give silently
                        // drops when there is no room — clear the default
                        // inventory first (`[debugproc,clearinv]`).
                        cheat(c, "~clearinv");
                        cheat(c, "give ring_of_dueling_8 1");
                        true
                    }),
                },
                // The arm waits for the ring to actually land in the
                // inventory: the WorldState of the follow step then proves
                // the packed rub edge's `item_req`, or the router falls
                // back to the walk.
                wait: Wait {
                    arm: Proof::Item {
                        name: "Ring of dueling(8)",
                        count: 1,
                    },
                    budget_ticks: 60,
                },
            },
            Step {
                name: "follow the packed ring rub to the Duel Arena",
                kind: StepKind::FollowTele { dest },
                wait: Wait {
                    arm: Proof::ArrivedNear {
                        x: dest.x,
                        z: dest.z,
                        level: dest.level,
                        radius: 2,
                    },
                    budget_ticks: 600,
                },
            },
        ],
        proof: Proof::ArrivedNear {
            x: dest.x,
            z: dest.z,
            level: dest.level,
            radius: 2,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            nav: nav_test_paints(),
            deadline: Duration::from_secs(360),
            terminal_shot: Some("nav_tele terminal"),
            ..Default::default()
        },
    }
}

/// One tile south of packed 1804 `at` (3115,3449). A headed follow that
/// teled onto the `at` refused `StaleTarget` with hops=0 while a continue
/// dialog was still up.
const BRASS_HUT_APPROACH: WorldTile = WorldTile {
    x: 3115,
    z: 3448,
    level: 0,
};
/// Inside the hut, the stand south of the cellar ladder. North of 1804, so a
/// follow from `BRASS_HUT_APPROACH` has to take the keyed door. The ladder
/// itself (`ladder_cellar` loc 1754, `m48_53.jm2` LOC `0 44 60: 1754 10 3`
/// = (3116,3452), shape 10) blocks its own tile, so a walk can never end
/// there; `ladders.rs2` `[oploc1,ladder_cellar]` climbs from the player's
/// own stand.
const BRASS_HUT_INSIDE: WorldTile = WorldTile {
    x: 3116,
    z: 3451,
    level: 0,
};
/// Varrock West bank stand HillGiant walks after the hut exit.
const VARROCK_WEST_BANK: WorldTile = WorldTile {
    x: 3185,
    z: 3440,
    level: 0,
};

fn drain_brass_hut_continues(name: &'static str) -> Step {
    Step {
        name,
        kind: StepKind::DrainDialogs { choice: 1 },
        wait: Wait {
            arm: Proof::NoActiveContinue,
            budget_ticks: 60,
        },
    }
}

/// Native Traveller follow through brass-hut door loc 1804 in both
/// directions: outside → hut interior (1804 N, into the dungeon hut),
/// then hut → Varrock West bank (1804 S, back out). Does not Start a
/// catalog card; hill_giant_bank's Strength-XP watch never reached this
/// door on headed 289 because the isolate did not run Eat/SetAttackStyle.
pub(crate) fn nav_brass_hut_scenario() -> Scenario {
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "clear the backpack and give the Brass key",
        kind: StepKind::Perform {
            send: Box::new(|c, _| {
                cheat(c, "~clearinv");
                cheat(c, "give edgevilledungeonkey 1");
                true
            }),
        },
        wait: Wait {
            arm: Proof::ItemId {
                id: BRASS_KEY_ID,
                count: 1,
            },
            budget_ticks: 80,
        },
    });
    steps.push(drain_brass_hut_continues(
        "drain Inventory-wiped continue before the hut tele",
    ));
    steps.push(tele_step(
        "tele one tile south of the brass-key hut door",
        BRASS_HUT_APPROACH,
    ));
    steps.push(drain_brass_hut_continues(
        "drain speed/tele continues before the inbound follow",
    ));
    steps.push(Step {
        name: "follow north through loc 1804 into the hut",
        kind: StepKind::Follow {
            dest: BRASS_HUT_INSIDE,
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: BRASS_HUT_INSIDE.x,
                z: BRASS_HUT_INSIDE.z,
                level: BRASS_HUT_INSIDE.level,
                radius: 2,
            },
            budget_ticks: 600,
        },
    });
    steps.push(Step {
        name: "shot inside the hut after the 1804 north hop",
        kind: StepKind::Shot {
            label: "nav_brass_hut_in",
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: BRASS_HUT_INSIDE.x,
                z: BRASS_HUT_INSIDE.z,
                level: BRASS_HUT_INSIDE.level,
                radius: 2,
            },
            budget_ticks: 30,
        },
    });
    steps.push(Step {
        name: "follow south through loc 1804 out to Varrock West",
        kind: StepKind::Follow {
            dest: VARROCK_WEST_BANK,
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: VARROCK_WEST_BANK.x,
                z: VARROCK_WEST_BANK.z,
                level: VARROCK_WEST_BANK.level,
                radius: 4,
            },
            budget_ticks: 600,
        },
    });
    Scenario {
        name: "nav_brass_hut",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: Proof::ArrivedNear {
            x: VARROCK_WEST_BANK.x,
            z: VARROCK_WEST_BANK.z,
            level: VARROCK_WEST_BANK.level,
            radius: 4,
        },
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            nav: nav_test_paints(),
            deadline: Duration::from_secs(420),
            terminal_shot: Some("nav_brass_hut"),
            ..Default::default()
        },
    }
}
