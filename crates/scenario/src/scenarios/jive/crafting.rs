use super::*;
/// Ported from rs2b0t `e2e/jivecrafting-live.ts` @2de6bb23 (default
/// product Sapphire ring, Crafting 99, 30 seeded sets).
/// Changed: upstream's `[crafting] banked N` trip counting becomes exact
/// pack/bank ring counts (a full gem load is 13: mould + 13 bars + 13 gems
/// in a 28 pack, `JiveCrafting/logic.ts` `setsPerTrip`), and its
/// xp-resumed-after-trip gate becomes a cumulative XP gate past one full
/// load (14 rings x 40 Crafting XP, `logic.ts` `JEWELLERY`).
pub(crate) fn jive_crafting_scenario() -> Scenario {
    let bank = AL_KHARID_BANK;
    let mut cmds = stat_cmds(&[("crafting", 99)]);
    for cmd in [
        "givebank ring_mould 1",
        "givebank gold_bar 30",
        "givebank sapphire 30",
    ] {
        cmds.push(cmd.to_string());
    }
    cmds.push(tele_args(bank.level, bank.x, bank.z));
    let mut steps = script_live_seed_steps();
    steps.push(jive_seed(
        "seed Crafting 99 and thirty gold/sapphire sets in the Al Kharid bank",
        cmds,
        Proof::ArrivedNear {
            x: bank.x,
            z: bank.z,
            level: bank.level,
            radius: 6,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge Crafting 99 before Start",
        Proof::Stat {
            id: CRAFTING_STAT,
            min: 99,
        },
    ));
    steps.push(bank_fletcher_watch(
        "confirm no gold bar in pack before Start",
        Proof::ItemAtMost {
            name: "Gold bar",
            count: 0,
        },
    ));
    steps.push(bank_fletcher_watch(
        "confirm no sapphire ring in pack before Start",
        Proof::ItemIdAtMost {
            id: SAPPHIRE_RING_ID,
            count: 0,
        },
    ));
    steps.push(tanner_open_seed_bank(
        "open and acknowledge the thirty gold bar seed bank",
        Proof::BankItem {
            name: "Gold bar",
            count: 30,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge the thirty sapphire seed bank",
        Proof::BankItem {
            name: "Sapphire",
            count: 30,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge the ring mould seed bank",
        Proof::BankItem {
            name: "Ring mould",
            count: 1,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge no seeded sapphire ring in bank",
        Proof::BankItemIdAtMost {
            id: SAPPHIRE_RING_ID,
            count: 0,
        },
    ));
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(start_catalog_step());
    for (name, arm, ticks) in [
        (
            "watch Crafting XP from the first furnace ring",
            Proof::StatXpGain {
                id: CRAFTING_STAT,
                min: 40,
            },
            300,
        ),
        (
            "watch a full load of thirteen sapphire rings in pack",
            Proof::ItemId {
                id: SAPPHIRE_RING_ID,
                count: 13,
            },
            600,
        ),
        (
            "watch the full load enter the bank",
            Proof::BankItemId {
                id: SAPPHIRE_RING_ID,
                count: 13,
            },
            600,
        ),
        (
            "watch the second load's first ring after restock",
            Proof::ItemId {
                id: SAPPHIRE_RING_ID,
                count: 1,
            },
            600,
        ),
    ] {
        steps.push(jive_watch(name, arm, ticks));
    }
    // Two bank<->furnace loops of 13 makes each at Al Kharid, with margin.
    jive_scenario(JiveScenarioPlan {
        name: "jive_crafting",
        card: "JiveCrafting",
        steps,
        proof: Proof::StatXpGain {
            id: CRAFTING_STAT,
            min: 560,
        },
        deadline: Duration::from_secs(600),
        inject: JIVE_CRAFTING_INJECT,
        fixture_loadouts: None,
    })
}

const JIVE_CRAFTING_INJECT: &[ScriptSettingInject] = &[inj_str("product", "Sapphire ring")];
