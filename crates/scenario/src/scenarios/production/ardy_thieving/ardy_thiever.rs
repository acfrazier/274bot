use super::*;

struct ArdyThieverSpec {
    name: &'static str,
    inject: &'static [ScriptSettingInject],
    thieving: i32,
}

pub(crate) fn ardy_thiever_scenario() -> Scenario {
    ardy_thiever_variant(ArdyThieverSpec {
        name: "ardy_thiever",
        inject: ARDY_THIEVER_INJECT,
        thieving: 40,
    })
}

pub(crate) fn ardy_thiever_knight_scenario() -> Scenario {
    ardy_thiever_variant(ArdyThieverSpec {
        name: "ardy_thiever_knight",
        inject: ARDY_THIEVER_KNIGHT_INJECT,
        thieving: 55,
    })
}

#[derive(Default)]
struct ArdyGuardAttackState {
    /// NPC slot the fixture already sent Attack to and still waits on.
    sent_index: Option<usize>,
}

/// The fixture Attack that starts the prepared Guard fight. The
/// readiness watch and this step read different snapshots, so a
/// Guard that moved out of range, left, or became busy between the
/// two must not fail the cell at once: admission re-selects from
/// each new snapshot, once per observed game tick, until some real
/// Guard targets the player (the wait arm) or the step's game-tick
/// budget runs out. A sent Attack is not re-sent while its Guard is
/// still free to engage the player. Only a non-transient dispatch
/// refusal fails the send. The step never spawns a Guard and never
/// attacks one that is already engaged.
fn ardy_guard_attack_step() -> Step {
    let state = std::sync::Mutex::new(ArdyGuardAttackState::default());
    Step {
        name: "Attack a real market Guard and acknowledge its target before Start",
        kind: StepKind::Repeat {
            send: Box::new(move |c, snapshot| {
                let Ok(mut state) = state.lock() else {
                    return false;
                };
                ardy_guard_attack_send(c, snapshot, &mut state)
            }),
        },
        wait: Wait {
            arm: Proof::NpcNameTargetingLocal { name: "Guard" },
            budget_ticks: 150,
        },
    }
}

fn ardy_guard_attack_send(
    c: &mut Client,
    snapshot: &GameSnapshot,
    state: &mut ArdyGuardAttackState,
) -> bool {
    // The wait arm already holds on this snapshot. Send nothing; the
    // runner advances the step on this same poll.
    if (Proof::NpcNameTargetingLocal { name: "Guard" }).check(snapshot, None) {
        return true;
    }
    if let Some(index) = state.sent_index {
        let waiting_on_sent_guard = snapshot.npcs().iter().any(|npc| {
            npc.index == index
                && npc.name.as_deref() == Some("Guard")
                && npc.target.is_none()
                && (npc.total_health == 0 || npc.health > 0)
        });
        if waiting_on_sent_guard {
            return true;
        }
        // The sent Guard left, died, or engaged someone else before
        // it targeted the player. Release it and re-select below.
        state.sent_index = None;
    }
    let Some((x, z, level)) = snapshot.tile() else {
        return true;
    };
    let here = WorldTile { x, z, level };
    let Some(guard) = snapshot
        .npcs()
        .iter()
        .filter_map(|npc| {
            let distance = api::query::chebyshev_to(here, npc.network);
            (npc.name.as_deref() == Some("Guard")
                && distance <= 5
                && !npc.in_combat
                && npc.target.is_none()
                && (npc.total_health == 0 || npc.health > 0))
                .then_some((npc, distance))
        })
        .min_by_key(|(_, distance)| *distance)
        .map(|(npc, _)| npc)
    else {
        // No eligible Guard in this snapshot. Wait for the next one;
        // the step's game-tick budget bounds the admission wait.
        return true;
    };
    let index = guard.index;
    let mut interactions = Interactions::new(snapshot, c);
    match interactions.interact(OpTarget::Npc(guard), ActionSpec::Label("Attack".into())) {
        SendResult::Sent { .. } => {
            state.sent_index = Some(index);
            true
        }
        // The snapshot raced the client's live state between rebuild
        // and dispatch. Retry on the next observed game tick. The
        // shop-banker opener treats the same reasons as transient.
        SendResult::Refused {
            reason: SendReason::SceneUnavailable | SendReason::OffScene | SendReason::StaleTarget,
            ..
        } => true,
        SendResult::Refused { reason, .. } => {
            eprintln!("[scenario] market Guard Attack send refused: {reason:?}");
            false
        }
    }
}

/// `guardResponse=Fight` on ArdyThiever: prepare food and use an ordinary
/// Attack on a real market Guard before Start. FightBack then handles the
/// attacker, followed by the pickpocket bank/return/further cycle.
///
/// A failed pickpocket only stuns and damages the player
/// (`thieving.rs2:fail_pick_pocket`). A Guard catch during a stall steal is
/// a secondary chance outcome (`stealing.rs2:stealing_check_for_guard`), so
/// it cannot trigger this cell. Prepared cake also avoids an opening stall
/// restock. The catalog still requires a Guard defeat without the Flee path.
/// Thieving 99 gives the Guard's primary success roll 241/256. Three misses
/// have probability (15/256)^3 < 1/1000 (`PlayerOps.ts:591-599` and
/// `pickpocket.dbrow:68-79`), without changing the post-Start watch.
pub(crate) fn ardy_thiever_fight_scenario() -> Scenario {
    let stand = ARDOUGNE_GUARD;
    let first_xp = Proof::StatXpGain {
        id: THIEVING_STAT,
        min: 1,
    };
    let coins = Proof::ItemId {
        id: COINS_ID,
        count: 1,
    };
    let style_xp = Proof::StatXpGain {
        id: STRENGTH_STAT,
        min: 1,
    };
    let mut steps = script_live_seed_steps();
    steps.push(ardy_fight_seed_step(stand));
    for (step_name, arm) in [
        (
            "confirm prepared Thieving before Start",
            Proof::Stat {
                id: THIEVING_STAT,
                min: 99,
            },
        ),
        (
            "confirm Attack 40 before Start",
            Proof::Stat {
                id: 0,
                min: COMBAT_ATTACK_LEVEL,
            },
        ),
        (
            "confirm Strength 40 before Start",
            Proof::Stat {
                id: STRENGTH_STAT,
                min: COMBAT_ATTACK_LEVEL,
            },
        ),
        (
            "confirm Hitpoints 40 before Start",
            Proof::Stat {
                id: HITPOINTS_STAT,
                min: COMBAT_ATTACK_LEVEL,
            },
        ),
        (
            "confirm prepared scimitar before wielding",
            Proof::ItemId {
                id: COMBAT_SCIMITAR_ID,
                count: 1,
            },
        ),
        (
            "confirm no seeded coins in pack before Start",
            Proof::ItemIdAtMost {
                id: COINS_ID,
                count: 0,
            },
        ),
        (
            "confirm prepared cake before Start",
            Proof::ItemId {
                id: CAKE_ID,
                count: 8,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(wear_combat_item_step(
        "wield and acknowledge Adamant scimitar before Start",
        COMBAT_SCIMITAR_ID,
    ));
    steps.push(select_strength_combat_style_step());
    steps.push(bank_fletcher_watch(
        "acknowledge an unengaged market Guard before the fixture Attack",
        ARDY_CAKES_GUARD_READY,
    ));
    steps.push(ardy_guard_attack_step());
    steps.push(start_catalog_step());
    for (step_name, arm) in [
        (
            "watch Strength XP from FightBack on the prepared Guard after Start",
            style_xp,
        ),
        ("watch Thieving XP after Start", first_xp),
        ("watch exact Coins 995 pickpocketed after Start", coins),
        (
            "watch script-pickpocketed coins enter a fresh Ardougne bank",
            Proof::BankItemId {
                id: COINS_ID,
                count: 1,
            },
        ),
        (
            "watch the pack empty of coins after deposit",
            Proof::ItemIdAtMost {
                id: COINS_ID,
                count: 0,
            },
        ),
        (
            "watch return to the market stand after deposit",
            Proof::ArrivedNear {
                x: stand.x,
                z: stand.z,
                level: stand.level,
                radius: 6,
            },
        ),
        (
            "watch the pickpocket bank close after deposit",
            Proof::BankClosed,
        ),
        ("watch another exact Coins 995 after return", coins),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    Scenario {
        name: "ardy_thiever_fight",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: coins,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: ARDY_THIEVER_FIGHT_DEADLINE,
            start_script: Some("ArdyThiever"),
            script_settings_inject: Some(ARDY_THIEVER_FIGHT_INJECT),
            terminal_shot: Some("ardy_thiever_fight"),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

/// The pre-Start seed step for the Ardougne thieving fight scenario.
fn ardy_fight_seed_step(stand: WorldTile) -> Step {
    Step {
        name: "seed thieving, combat stats, scimitar, cake and market stand before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "setstat thieving 99");
                cheat(c, &format!("setstat attack {COMBAT_ATTACK_LEVEL}"));
                cheat(c, &format!("setstat strength {COMBAT_ATTACK_LEVEL}"));
                cheat(c, &format!("setstat hitpoints {COMBAT_ATTACK_LEVEL}"));
                cheat(c, "give adamant_scimitar 1");
                cheat(c, "give cake 8");
                cheat(c, &tele_args(stand.level, stand.x, stand.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: stand.x,
                z: stand.z,
                level: stand.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    }
}

/// Empty pack at the Guard/Knight stand. Flee, clues off, loot-count bank
/// at 1 slot. Script restocks one stall food, pickpockets coins with
/// Thieving XP, deposits those coins, returns to the stand and pickpockets
/// again. PeriodicBank Off is not the bank proof. Fight stays pending.
///
/// **Windows under the Baker owner model** (see `ARDY_CAKES_BANK_WATCH_TICKS`):
/// 0.63 refusals per attempt, guard catch 0.12. Only one stall success is
/// needed (`foodTarget` 1), so the historical 150-dirty counter window
/// (~143 game ticks) holds. A 20k-run simulation gives P(first Thieving XP
/// within 143 game ticks) = 0.962 for the Guard and 0.964 for the Knight
/// (p95 132 / 128). It gives P(coins within 143 game ticks after that XP)
/// = 0.986 / 0.989 (p95 68 / 60). That counts pickpockets at 126/256 and
/// 155/256, stun damage 2 / 3, and a stall revisit when a one-bite food is eaten.
fn ardy_thiever_variant(spec: ArdyThieverSpec) -> Scenario {
    let ArdyThieverSpec {
        name,
        inject,
        thieving,
    } = spec;
    let stand = ARDOUGNE_GUARD;
    let first_xp = Proof::StatXpGain {
        id: THIEVING_STAT,
        min: 1,
    };
    let coins = Proof::ItemId {
        id: COINS_ID,
        count: 1,
    };
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed thieving, hitpoints, empty pack and market stand before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, &format!("setstat thieving {thieving}"));
                cheat(c, "setstat hitpoints 40");
                cheat(c, &tele_args(stand.level, stand.x, stand.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: stand.x,
                z: stand.z,
                level: stand.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    });
    for (step_name, arm) in [
        (
            "confirm prepared Thieving before Start",
            Proof::Stat {
                id: THIEVING_STAT,
                min: thieving,
            },
        ),
        (
            "confirm Hitpoints 40 before Start",
            Proof::Stat {
                id: HITPOINTS_STAT,
                min: 40,
            },
        ),
        (
            "confirm no seeded coins in pack before Start",
            Proof::ItemIdAtMost {
                id: COINS_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded cake in pack before Start",
            Proof::ItemIdAtMost {
                id: CAKE_ID,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(start_catalog_step());
    for (step_name, arm) in [
        ("watch Thieving XP after Start", first_xp),
        ("watch exact Coins 995 pickpocketed after Start", coins),
        (
            "watch script-pickpocketed coins enter a fresh Ardougne bank",
            Proof::BankItemId {
                id: COINS_ID,
                count: 1,
            },
        ),
        (
            "watch the pack empty of coins after deposit",
            Proof::ItemIdAtMost {
                id: COINS_ID,
                count: 0,
            },
        ),
        (
            "watch return to the market stand after deposit",
            Proof::ArrivedNear {
                x: stand.x,
                z: stand.z,
                level: stand.level,
                radius: 6,
            },
        ),
        (
            "watch the pickpocket bank close after deposit",
            Proof::BankClosed,
        ),
        ("watch another exact Coins 995 after return", coins),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    Scenario {
        name,
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: coins,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: SCRIPT_GOLD_DEADLINE,
            start_script: Some("ArdyThiever"),
            script_settings_inject: Some(inject),
            terminal_shot: Some(name),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}
