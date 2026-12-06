use super::*;
/// Ported from rs2b0t `e2e/jiveenchanter-live.ts` @2de6bb23 (default jewel
/// Sapphire ring, staff banked, Magic 70, 60 seeded rings).
/// Changed: upstream's `[enchanter] wielding/banked` log milestones become
/// the worn staff, exact pack/bank Ring of recoil counts (a staffed full
/// load is 27: 28 slots minus the cosmic stack, `JiveEnchanter/logic.ts`),
/// and a cumulative Magic XP gate past one full load (28 casts x 17.5 XP,
/// Lvl-1 Enchant). The cast-pacing (1 cast/3 ticks) stays descriptive, as
/// upstream: no timing oracle.
pub(crate) fn jive_enchanter_scenario() -> Scenario {
    let bank = VARROCK_WEST_STAND;
    let mut cmds = stat_cmds(&[("magic", 70)]);
    for cmd in [
        "givebank sapphire_ring 60",
        "givebank cosmicrune 80",
        "givebank waterrune 80",
        "givebank staff_of_water 1",
    ] {
        cmds.push(cmd.to_string());
    }
    cmds.push(tele_args(bank.level, bank.x, bank.z));
    let mut steps = script_live_seed_steps();
    steps.push(jive_seed(
        "seed Magic 70, sixty banked sapphire rings, runes and a staff of water at Varrock West",
        cmds,
        Proof::ArrivedNear {
            x: bank.x,
            z: bank.z,
            level: bank.level,
            radius: 6,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge Magic 70 before Start",
        Proof::Stat {
            id: MAGIC_STAT,
            min: 70,
        },
    ));
    steps.push(bank_fletcher_watch(
        "confirm no sapphire ring in pack before Start",
        Proof::ItemIdAtMost {
            id: SAPPHIRE_RING_ID,
            count: 0,
        },
    ));
    steps.push(bank_fletcher_watch(
        "confirm no ring of recoil in pack before Start",
        Proof::ItemIdAtMost {
            id: RING_OF_RECOIL_ID,
            count: 0,
        },
    ));
    steps.push(tanner_open_seed_bank(
        "open and acknowledge the sixty sapphire ring seed bank",
        Proof::BankItemId {
            id: SAPPHIRE_RING_ID,
            count: 60,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge the banked staff of water",
        Proof::BankItemId {
            id: STAFF_OF_WATER_ID,
            count: 1,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge no seeded ring of recoil in bank",
        Proof::BankItemIdAtMost {
            id: RING_OF_RECOIL_ID,
            count: 0,
        },
    ));
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(start_catalog_step());
    for (name, arm, ticks) in [
        (
            "watch the banked staff of water get wielded",
            Proof::EquipmentId {
                id: STAFF_OF_WATER_ID,
            },
            300,
        ),
        (
            "watch Magic XP from the first enchant cast",
            Proof::StatXpGain {
                id: MAGIC_STAT,
                min: 17,
            },
            300,
        ),
        (
            "watch a full load of twenty-seven rings of recoil in pack",
            Proof::ItemId {
                id: RING_OF_RECOIL_ID,
                count: 27,
            },
            900,
        ),
        (
            "watch the full load enter the bank",
            Proof::BankItemId {
                id: RING_OF_RECOIL_ID,
                count: 27,
            },
            300,
        ),
        (
            "watch the second load's first ring of recoil after restock",
            Proof::ItemId {
                id: RING_OF_RECOIL_ID,
                count: 1,
            },
            600,
        ),
    ] {
        steps.push(jive_watch(name, arm, ticks));
    }
    // 28 casts at the script's own 3-tick pacing plus two bank visits.
    jive_scenario(JiveScenarioPlan {
        name: "jive_enchanter",
        card: "JiveEnchanter",
        steps,
        proof: Proof::StatXpGain {
            id: MAGIC_STAT,
            min: 490,
        },
        deadline: Duration::from_secs(600),
        inject: JIVE_ENCHANTER_INJECT,
        fixture_loadouts: None,
    })
}

const JIVE_ENCHANTER_INJECT: &[ScriptSettingInject] = &[inj_str("jewel", "Sapphire ring")];
