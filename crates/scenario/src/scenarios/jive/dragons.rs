use super::*;
/// Upstream Jive combat stat line (`jivedragons-live.ts` `LEVELS`, also the
/// black fixture's): 85 Ranged / 80 Magic / 99 Hitpoints puts combat above
/// 97, so Taverley baby blues never aggress on the safespot.
const DRAGON_LEVELS: &[(&str, i32)] = &[
    ("attack", 75),
    ("strength", 75),
    ("defence", 75),
    ("hitpoints", 99),
    ("prayer", 70),
    ("ranged", 85),
    ("magic", 80),
    ("agility", 40),
    ("woodcutting", 45),
];

/// The dragon-table loot list upstream's ranged kits inject (`loot` for
/// blue, `lootBlack` for black: same names, different setting keys).
const DRAGON_LOOT: &[&str] = &[
    "Dragon bones",
    "Dragonhide",
    "Uncut diamond",
    "Uncut ruby",
    "Uncut emerald",
    "Uncut sapphire",
];

/// Ported from rs2b0t `e2e/jivedragons-live.ts` @2de6bb23 at its defaults
/// (site blue, style range, leave teleport) with `--dusty` (key banked).
/// Changed: started on the site's own safespot after acknowledged seeding
/// (the black-range fixture's start shape; the Falador walk-in and Jailer key
/// leg are separate from this card's combat proof). Upstream's log/counter
/// milestones (wielded, kill, loot, banktrip) become worn-bow, Ranged XP
/// (a blue dragon's 105 HP at
/// the content 0.4 XP/damage ranged rate is 42 XP, `skill_combat/scripts/
/// combat.rs2` `give_combat_experience`), pack then banked Dragon bones
/// (the guaranteed drop). Bank timing: with `combatStyle` range at a site
/// without a ranged threat, the script keeps no food back from slot-freeing
/// (`JiveDragons.ts:431-433` `slotFoodReserve()` is 0 unless the bot is too
/// hurt to loot, so upstream's `foodReserve` 4 is kept) and banks only once
/// the pack is full and the food is spent (`:1074-1086`). The pack's ~22
/// non-kit slots fill at two drops a kill, about 11 blue kills before the
/// trip; the live receipt `REFREEZE-MERGE-023/live` measured ~138 server
/// ticks a kill. The
/// bankCommonJunk/solveClues/buryBones/leaveVia settings are upstream's.
pub(crate) fn jive_dragons_scenario() -> Scenario {
    let mut cmds = stat_cmds(DRAGON_LEVELS);
    for cmd in [
        "givebank lobster 400",
        "givebank lawrune 200",
        "givebank airrune 5000",
        "givebank waterrune 200",
        "givebank earthrune 200",
        "givebank magic_shortbow 1",
        "givebank rune_arrow 5000",
        "givebank 4doserangerspotion 5",
        "givebank dusty_key 1",
        "give magic_shortbow 1",
        "give rune_arrow 500",
        "give 4doserangerspotion 1",
        "give lobster 20",
        "give dusty_key 1",
        "give airrune 30",
        "give waterrune 10",
        "give lawrune 10",
    ] {
        cmds.push(cmd.to_string());
    }
    let mut steps = script_live_seed_steps();
    steps.push(jive_seed(
        "seed the ranged dragon stat line, stocked pack and bank on the safe tile",
        cmds,
        Proof::Stat {
            id: RANGED_STAT,
            min: 85,
        },
    ));
    for (name, arm) in [
        (
            "acknowledge Hitpoints 99 before Start",
            Proof::Stat {
                id: HITPOINTS_STAT,
                min: 99,
            },
        ),
        (
            "acknowledge the carried magic shortbow before Start",
            Proof::ItemId {
                id: MAGIC_SHORTBOW_ID,
                count: 1,
            },
        ),
        (
            "acknowledge five hundred carried rune arrows before Start",
            Proof::ItemId {
                id: RUNE_ARROW_ID,
                count: 500,
            },
        ),
        (
            "acknowledge twenty carried lobsters before Start",
            Proof::ItemId {
                id: LOBSTER_ID,
                count: 20,
            },
        ),
        (
            "confirm no seeded dragon bones in pack before Start",
            Proof::ItemIdAtMost {
                id: DRAGON_BONES_ID,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(name, arm));
    }
    steps.push(jive_tele(
        "teleport to the Taverley blue dragon safespot after preparation is acknowledged",
        BLUE_DRAGON_SAFESPOT,
        3,
    ));
    steps.push(start_catalog_step());
    for (name, arm, ticks) in [
        (
            "watch the script wield the magic shortbow",
            Proof::EquipmentId {
                id: MAGIC_SHORTBOW_ID,
            },
            300,
        ),
        (
            "watch a blue dragon kill's worth of Ranged XP",
            Proof::StatXpGain {
                id: RANGED_STAT,
                min: 42,
            },
            900,
        ),
        (
            "watch looted dragon bones reach the pack",
            Proof::ItemId {
                id: DRAGON_BONES_ID,
                count: 1,
            },
            600,
        ),
        (
            "watch the bones reach the Falador bank",
            Proof::BankItemId {
                id: DRAGON_BONES_ID,
                count: 1,
            },
            3000,
        ),
    ] {
        steps.push(jive_watch(name, arm, ticks));
    }
    // About 11 kills at ~138 server ticks each (~15 min), the Falador
    // teleport and the deposit, plus seeding, the walk-in and margin.
    jive_scenario(JiveScenarioPlan {
        name: "jive_dragons",
        card: "JiveDragons",
        steps,
        proof: Proof::StatXpGain {
            id: RANGED_STAT,
            min: 42,
        },
        deadline: Duration::from_secs(1800),
        inject: JIVE_DRAGONS_BLUE_INJECT,
        fixture_loadouts: combat_fixture_loadouts("GreenDragon"),
    })
}

const JIVE_DRAGONS_BLUE_INJECT: &[ScriptSettingInject] = &[
    inj_str("loadout", JIVE_FOOD_LOADOUT),
    inj_str("site", "taverley-blue"),
    inj_str("combatStyle", "range"),
    inj_str("bow", "Magic shortbow"),
    inj_str("ammo", "Rune arrow"),
    inj_str("rangeStyle", "rapid"),
    inj_num("ammoWithdraw", 500.0),
    inj_bool("useSpecial", true),
    inj_bool("rangingPotion", true),
    inj_num("foodWithdraw", 20.0),
    inj_num("panicHp", 30.0),
    inj_num("foodReserve", 4.0),
    inj_num("healTo", 90.0),
    inj_num("teleStock", 2.0),
    inj_bool("buryBones", false),
    inj_bool("solveClues", false),
    inj_bool("bankCommonJunk", false),
    inj_str("leaveVia", "teleport"),
    inj_list("loot", DRAGON_LOOT),
    inj_str("logDetail", "Verbose"),
];

/// Ported from rs2b0t `e2e/jivedragons-black-range-live.ts` @2de6bb23
/// (fixture/settings in `e2e/jivedragons-black-fixture.ts`).
/// Changed: upstream runs on a private world at a 200 ms tick collecting
/// an event trace; neither exists here (shared Engine A stays at its
/// 600 ms default), so the same fixture is started on the same corridor
/// stand and the trace contract's kill/loot outcome becomes game-state
/// proofs. The private 'Private Sharks' loadout becomes the existing
/// GreenDragon scenario food loadout (Lobster), so bank/pack food is
/// Lobster where upstream seeds Shark; the full-28-slot food pack (a
/// slot-freeing-policy probe) becomes upstream's black ranged kit pack.
/// `buryBones` is on in `blackSettings`, so one kill proves itself as
/// 72 Prayer XP from the buried bones plus the hide in pack, not banked
/// bones.
pub(crate) fn jive_dragons_black_range_scenario() -> Scenario {
    let mut cmds = stat_cmds(DRAGON_LEVELS);
    for cmd in [
        "givebank lobster 400",
        "givebank rune_arrow 5000",
        "givebank magic_shortbow 1",
        "givebank 4doserangerspotion 5",
        "givebank 4dose2antipoison 20",
        "givebank airrune 5000",
        "givebank waterrune 200",
        "givebank lawrune 200",
        "give magic_shortbow 1",
        "give rune_arrow 500",
        "give 4doserangerspotion 1",
        "give lobster 20",
        "give 4dose2antipoison 1",
        "give airrune 30",
        "give waterrune 10",
        "give lawrune 10",
        "give dusty_key 1",
    ] {
        cmds.push(cmd.to_string());
    }
    let mut steps = script_live_seed_steps();
    steps.push(jive_seed(
        "seed the black ranged stat line, stocked pack and bank on the safe tile",
        cmds,
        Proof::Stat {
            id: RANGED_STAT,
            min: 85,
        },
    ));
    for (name, arm) in [
        (
            "acknowledge the carried magic shortbow before Start",
            Proof::ItemId {
                id: MAGIC_SHORTBOW_ID,
                count: 1,
            },
        ),
        (
            "acknowledge twenty carried lobsters before Start",
            Proof::ItemId {
                id: LOBSTER_ID,
                count: 20,
            },
        ),
        (
            "confirm no seeded black dragonhide in pack before Start",
            Proof::ItemIdAtMost {
                id: BLACK_DRAGONHIDE_ID,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(name, arm));
    }
    steps.push(jive_tele(
        "teleport to the Taverley black dragon corridor stand after preparation is acknowledged",
        BLACK_DRAGON_STAND,
        3,
    ));
    steps.push(start_catalog_step());
    for (name, arm, ticks) in [
        (
            "watch the script wield the magic shortbow",
            Proof::EquipmentId {
                id: MAGIC_SHORTBOW_ID,
            },
            300,
        ),
        (
            "watch Ranged XP from the black dragon fight",
            Proof::StatXpGain {
                id: RANGED_STAT,
                min: 1,
            },
            900,
        ),
        (
            "watch the kill's dragon bones buried for Prayer XP",
            Proof::StatXpGain {
                id: PRAYER_STAT_ID,
                min: 72,
            },
            1800,
        ),
        (
            "watch the black dragonhide reach the pack",
            Proof::ItemId {
                id: BLACK_DRAGONHIDE_ID,
                count: 1,
            },
            300,
        ),
    ] {
        steps.push(jive_watch(name, arm, ticks));
    }
    // One 190-HP black dragon at 85 Ranged from the corridor stand.
    jive_scenario(JiveScenarioPlan {
        name: "jive_dragons_black_range",
        card: "JiveDragons",
        steps,
        proof: Proof::StatXpGain {
            id: PRAYER_STAT_ID,
            min: 72,
        },
        deadline: Duration::from_secs(1200),
        inject: JIVE_DRAGONS_BLACK_INJECT,
        fixture_loadouts: combat_fixture_loadouts("GreenDragon"),
    })
}

const JIVE_DRAGONS_BLACK_INJECT: &[ScriptSettingInject] = &[
    inj_str("loadout", JIVE_FOOD_LOADOUT),
    inj_str("site", "taverley-black"),
    inj_num("stand", 1.0),
    inj_str("combatStyle", "range"),
    inj_str("bow", "Magic shortbow"),
    inj_str("ammo", "Rune arrow"),
    inj_str("rangeStyle", "rapid"),
    inj_num("ammoWithdraw", 500.0),
    inj_bool("useSpecial", true),
    inj_bool("rangingPotion", true),
    inj_num("foodWithdraw", 20.0),
    inj_num("panicHp", 30.0),
    inj_num("foodReserve", 4.0),
    inj_num("healTo", 90.0),
    inj_num("teleStock", 2.0),
    inj_bool("buryBones", true),
    inj_bool("solveClues", false),
    inj_bool("bankCommonJunk", true),
    inj_bool("usePotions", false),
    inj_str("leaveVia", "teleport"),
    inj_list("lootBlack", DRAGON_LOOT),
    inj_str("logDetail", "Verbose"),
];

/// Ported from rs2b0t `e2e/jivedragons-potion-restock-live.ts` @2de6bb23.
/// Changed: upstream stops the script after its first bank trip and reads
/// pack+bank through the page API; here the same end state is watched
/// while the script runs (fresh three-dose supers held, partials gone
/// from pack, exact 35 banked lobsters: 20 seeded plus 20 noted deposited
/// minus 5 withdrawn, upstream's `assert.equal(result.foodBanked, 35)` at
/// `jivedragons-potion-restock-live.ts:59`). The `loadout` is the
/// existing GreenDragon scenario food loadout: its carry names no
/// potions, so the script's own fallback (one three-dose flask of each
/// super) is the behaviour under test, exactly as upstream's blank
/// loadout. The `>= 35` bank watch is armed first so it observes the
/// script's own open bank session; the closing `<= 35` watch re-reads
/// that same open bank after the withdraw watches, so the pair pins the
/// end count at exactly 35 (the `>=` watch alone already passes at the
/// 40 the noted deposit makes, before the 5 are withdrawn).
pub(crate) fn jive_dragons_potion_restock_scenario() -> Scenario {
    let bank = FALADOR_WEST_BANK;
    let mut cmds: Vec<String> = vec!["~clearinv".to_string(), "~clearbank".to_string()];
    for cmd in [
        "givebank lobster 20",
        "givebank dusty_key 1",
        "givebank 3dose2attack 2",
        "givebank 3dose2strength 2",
        "givebank 3dose2defense 2",
        "give bronze_sword 1",
        "give antidragonbreathshield 1",
        "give 1dose2attack 1",
        "give 2dose2strength 1",
        "give 3dose2defense 1",
        "give cert_lobster 20",
    ] {
        cmds.push(cmd.to_string());
    }
    cmds.push(tele_args(bank.level, bank.x, bank.z));
    let mut steps = script_live_seed_steps();
    steps.push(jive_seed(
        "seed partial supers and noted lobsters in pack, fresh supers in the Falador West bank",
        cmds,
        Proof::ArrivedNear {
            x: bank.x,
            z: bank.z,
            level: bank.level,
            radius: 6,
        },
    ));
    for (name, arm) in [
        (
            "acknowledge the partial super attack(1) in pack before Start",
            Proof::ItemId {
                id: SUPER_ATTACK_1_ID,
                count: 1,
            },
        ),
        (
            "acknowledge the partial super strength(2) in pack before Start",
            Proof::ItemId {
                id: SUPER_STRENGTH_2_ID,
                count: 1,
            },
        ),
        (
            "acknowledge twenty noted lobsters in pack before Start",
            Proof::ItemId {
                id: NOTED_LOBSTER_ID,
                count: 20,
            },
        ),
        (
            "confirm no unnoted lobster food in pack before Start",
            Proof::ItemIdAtMost {
                id: LOBSTER_ID,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(name, arm));
    }
    steps.push(wear_combat_item_step(
        "wear and acknowledge the bronze sword before Start",
        BRONZE_SWORD_ID,
    ));
    steps.push(wear_combat_item_step(
        "wear and acknowledge the dragonfire shield before Start",
        DRAGONFIRE_SHIELD_ID,
    ));
    steps.push(tanner_open_seed_bank(
        "open and acknowledge the two fresh super attack(3) seed bank",
        Proof::BankItemId {
            id: SUPER_ATTACK_3_ID,
            count: 2,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge the twenty lobster seed bank",
        Proof::BankItemId {
            id: LOBSTER_ID,
            count: 20,
        },
    ));
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(start_catalog_step());
    for (name, arm, ticks) in [
        (
            "watch the restock leave exactly thirty-five lobsters in the open bank",
            Proof::BankItemId {
                id: LOBSTER_ID,
                count: 35,
            },
            450,
        ),
        (
            "watch a fresh super attack(3) held",
            Proof::ItemId {
                id: SUPER_ATTACK_3_ID,
                count: 1,
            },
            300,
        ),
        (
            "watch a fresh super strength(3) held",
            Proof::ItemId {
                id: SUPER_STRENGTH_3_ID,
                count: 1,
            },
            150,
        ),
        (
            "watch the full super defence(3) retained",
            Proof::ItemId {
                id: SUPER_DEFENCE_3_ID,
                count: 1,
            },
            150,
        ),
        (
            "watch the partial super attack(1) leave the pack",
            Proof::ItemIdAtMost {
                id: SUPER_ATTACK_1_ID,
                count: 0,
            },
            150,
        ),
        (
            "watch the partial super strength(2) leave the pack",
            Proof::ItemIdAtMost {
                id: SUPER_STRENGTH_2_ID,
                count: 0,
            },
            150,
        ),
        (
            "watch five restocked lobsters held",
            Proof::ItemId {
                id: LOBSTER_ID,
                count: 5,
            },
            150,
        ),
        (
            "watch the noted lobsters leave the pack",
            Proof::ItemIdAtMost {
                id: NOTED_LOBSTER_ID,
                count: 0,
            },
            150,
        ),
        (
            "watch the open bank hold at most thirty-five lobsters after the withdraw",
            Proof::BankItemIdAtMost {
                id: LOBSTER_ID,
                count: 35,
            },
            150,
        ),
    ] {
        steps.push(jive_watch(name, arm, ticks));
    }
    // One at-booth restock: upstream allows its bank trip 60 s.
    jive_scenario(JiveScenarioPlan {
        name: "jive_dragons_potion_restock",
        card: "JiveDragons",
        steps,
        proof: Proof::ItemId {
            id: SUPER_ATTACK_3_ID,
            count: 1,
        },
        deadline: Duration::from_secs(300),
        inject: JIVE_DRAGONS_POTION_INJECT,
        fixture_loadouts: combat_fixture_loadouts("GreenDragon"),
    })
}

/// The potion-restock bank trip with edible Lobsters beside the noted ones
/// (`FIX-024-COMBAT-BANK-R3`): three edible Lobsters are given before the
/// twenty notes, so the edible row comes first on the bank side. The trip
/// must deposit only the noted row (bank 20 + 20 = 40), keep the three
/// edible Lobsters and withdraw two more to `foodWithdraw` 5 (bank 38). A
/// name-only deposit takes the edible row instead (bank 23, then 18 after a
/// five-Lobster withdraw) and keeps the notes. The edible food means the
/// card's food check does not start the trip: the Bronze sword waits in the
/// bank, and the melee card banks for its missing weapon (frozen
/// `JiveDragons.ts` `needStyleSupplies`, `BankRun.validate`).
pub(crate) fn jive_dragons_mixed_food_restock_scenario() -> Scenario {
    let bank = FALADOR_WEST_BANK;
    let mut cmds: Vec<String> = vec!["~clearinv".to_string(), "~clearbank".to_string()];
    for cmd in [
        "givebank lobster 20",
        "givebank dusty_key 1",
        "givebank bronze_sword 1",
        "givebank 3dose2attack 2",
        "givebank 3dose2strength 2",
        "givebank 3dose2defense 2",
        "give antidragonbreathshield 1",
        "give 1dose2attack 1",
        "give 2dose2strength 1",
        "give 3dose2defense 1",
        "give lobster 3",
        "give cert_lobster 20",
    ] {
        cmds.push(cmd.to_string());
    }
    cmds.push(tele_args(bank.level, bank.x, bank.z));
    let mut steps = script_live_seed_steps();
    steps.push(jive_seed(
        "seed edible and noted lobsters in pack, the sword and fresh supers in the Falador West bank",
        cmds,
        Proof::ArrivedNear {
            x: bank.x,
            z: bank.z,
            level: bank.level,
            radius: 6,
        },
    ));
    for (name, arm) in [
        (
            "acknowledge twenty noted lobsters in pack before Start",
            Proof::ItemId {
                id: NOTED_LOBSTER_ID,
                count: 20,
            },
        ),
        (
            "acknowledge three edible lobsters in pack before Start",
            Proof::ItemId {
                id: LOBSTER_ID,
                count: 3,
            },
        ),
        (
            "confirm no more than three edible lobsters in pack before Start",
            Proof::ItemIdAtMost {
                id: LOBSTER_ID,
                count: 3,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(name, arm));
    }
    steps.push(wear_combat_item_step(
        "wear and acknowledge the dragonfire shield before Start",
        DRAGONFIRE_SHIELD_ID,
    ));
    steps.push(tanner_open_seed_bank(
        "open and acknowledge the twenty lobster seed bank",
        Proof::BankItemId {
            id: LOBSTER_ID,
            count: 20,
        },
    ));
    steps.push(bank_fletcher_watch(
        "acknowledge the bronze sword in the seed bank",
        Proof::BankItemId {
            id: BRONZE_SWORD_ID,
            count: 1,
        },
    ));
    steps.push(bank_fletcher_watch(
        "confirm no more than twenty lobsters in the seed bank",
        Proof::BankItemIdAtMost {
            id: LOBSTER_ID,
            count: 20,
        },
    ));
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(start_catalog_step());
    for (name, arm, ticks) in [
        (
            "watch the noted deposit leave at least thirty-eight lobsters in the open bank",
            Proof::BankItemId {
                id: LOBSTER_ID,
                count: 38,
            },
            450,
        ),
        (
            "watch the noted lobsters leave the pack",
            Proof::ItemIdAtMost {
                id: NOTED_LOBSTER_ID,
                count: 0,
            },
            150,
        ),
        (
            "watch five edible lobsters held",
            Proof::ItemId {
                id: LOBSTER_ID,
                count: 5,
            },
            150,
        ),
        (
            "watch the open bank hold at most thirty-eight lobsters after the withdraw",
            Proof::BankItemIdAtMost {
                id: LOBSTER_ID,
                count: 38,
            },
            150,
        ),
        (
            "watch the bronze sword worn after the trip",
            Proof::EquipmentId {
                id: BRONZE_SWORD_ID,
            },
            300,
        ),
    ] {
        steps.push(jive_watch(name, arm, ticks));
    }
    // The same at-booth restock as `jive_dragons_potion_restock`.
    jive_scenario(JiveScenarioPlan {
        name: "jive_dragons_mixed_food_restock",
        card: "JiveDragons",
        steps,
        proof: Proof::ItemId {
            id: LOBSTER_ID,
            count: 5,
        },
        deadline: Duration::from_secs(300),
        inject: JIVE_DRAGONS_POTION_INJECT,
        fixture_loadouts: combat_fixture_loadouts("GreenDragon"),
    })
}

const JIVE_DRAGONS_POTION_INJECT: &[ScriptSettingInject] = &[
    inj_str("loadout", JIVE_FOOD_LOADOUT),
    inj_str("site", "taverley-blue"),
    inj_str("combatStyle", "melee"),
    inj_str("weapon", "Bronze sword"),
    inj_bool("usePotions", true),
    inj_bool("useSpecial", false),
    inj_bool("solveClues", false),
    inj_num("foodWithdraw", 5.0),
    inj_str("leaveVia", "walk"),
];
