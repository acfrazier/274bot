use super::*;
/// Ported from rs2b0t `e2e/jivechests-live.ts` @2de6bb23.
/// Changed: upstream's `[chests] opened/banked` log milestones and exact
/// 7-keys-a-trip log count become pack/bank item proofs; the chest
/// always adds an Uncut dragonstone before its random extra
/// (`content/scripts/areas/area_taverly/scripts/crystal_chest.rs2:24`),
/// so 7 banked dragonstones prove 7 opens banked. The junk-came-home
/// log gate is not ported (a negative pack state at an arbitrary
/// terminal instant is not a function proof).
/// One banked trip is upstream's pass bar (`opens >= 7`, `trips >= 1`);
/// the second withdrawal of 7 keys proves the loop closed.
pub(crate) fn jive_chests_scenario() -> Scenario {
    let bank = FALADOR_WEST_BANK;
    let mut cmds = stat_cmds(&[("magic", 55)]);
    for cmd in [
        "givebank crystal_key 14",
        "givebank lawrune 50",
        "givebank airrune 150",
        "givebank waterrune 50",
        "give lawrune 20",
        "give airrune 60",
        "give waterrune 20",
    ] {
        cmds.push(cmd.to_string());
    }
    cmds.push(tele_args(bank.level, bank.x, bank.z));
    let mut steps = script_live_seed_steps();
    steps.push(jive_seed(
        "seed Magic 55, fourteen banked crystal keys and teleport runes, stand at Falador West",
        cmds,
        Proof::ArrivedNear {
            x: bank.x,
            z: bank.z,
            level: bank.level,
            radius: 6,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge Magic 55 before Start",
        Proof::Stat {
            id: MAGIC_STAT,
            min: 55,
        },
    ));
    steps.push(bank_fletcher_watch(
        "confirm no crystal key in pack before Start",
        Proof::ItemAtMost {
            name: "Crystal key",
            count: 0,
        },
    ));
    steps.push(bank_fletcher_watch(
        "confirm no dragonstone in pack before Start",
        Proof::ItemAtMost {
            name: "Uncut dragonstone",
            count: 0,
        },
    ));
    steps.push(tanner_open_seed_bank(
        "open and acknowledge the fourteen-key seed bank",
        Proof::BankItem {
            name: "Crystal key",
            count: 14,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge no seeded dragonstone in bank",
        Proof::BankItemAtMost {
            name: "Uncut dragonstone",
            count: 0,
        },
    ));
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(start_catalog_step());
    for (name, arm, ticks) in [
        (
            "watch a full trip of seven keys withdrawn",
            Proof::Item {
                name: "Crystal key",
                count: 7,
            },
            300,
        ),
        (
            "watch the walk end on the Taverley chest stand",
            Proof::ArrivedNear {
                x: CHEST_STAND.x,
                z: CHEST_STAND.z,
                level: CHEST_STAND.level,
                radius: 2,
            },
            900,
        ),
        (
            "watch the first chest open pay its dragonstone",
            Proof::Item {
                name: "Uncut dragonstone",
                count: 1,
            },
            300,
        ),
        (
            "watch seven opens' dragonstones reach the bank",
            Proof::BankItem {
                name: "Uncut dragonstone",
                count: 7,
            },
            1500,
        ),
        (
            "watch the next trip's seven keys withdrawn",
            Proof::Item {
                name: "Crystal key",
                count: 7,
            },
            // When chest #6/#7 overflows the pack onto the ground, JiveChests sets
            // pendingLoot=true, banks dragonstones with want=0 keys, runs back to
            // Taverley to collect/clear the ground drop, teleports back to Falador
            // West, and then withdraws the next 7 keys (~310-350 ticks).
            600,
        ),
    ] {
        steps.push(jive_watch(name, arm, ticks));
    }
    jive_scenario(JiveScenarioPlan {
        name: "jive_chests",
        card: "JiveChests",
        steps,
        proof: Proof::Item {
            name: "Crystal key",
            count: 7,
        },
        deadline: Duration::from_secs(900),
        inject: JIVE_CHESTS_INJECT,
        fixture_loadouts: None,
    })
}

const JIVE_CHESTS_INJECT: &[ScriptSettingInject] = &[inj_bool("teleportHome", true)];
