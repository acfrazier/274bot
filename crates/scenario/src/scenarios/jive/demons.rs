use super::*;
/// Ported from rs2b0t `e2e/jivedemons-live.ts` @2de6bb23 (default style
/// range, no banked key).
/// Changed: started on the pocket safespot with the Dusty key and the
/// Falador escape cast carried. The cold-key leg (bank read, Jailer fight,
/// Jail key) is separate from this proof. Carrying the key is what upstream's
/// `--dusty` variant proves; without a carried key or cast, a cell started in
/// the pocket could never leave it. Upstream's kill/loot/banktrip counter
/// milestones become Ranged XP only: a black demon's only guaranteed drop
/// drop is Ashes (`all.npc` `[black_demon]` `param=death_drop,ashes`;
/// `black_demon.rs2` rolls the rest of the table), and upstream's loot
/// list deliberately excludes Ashes, so no banked-loot watch can be a
/// non-chance oracle for this cell. Its safespot-soak and starve
/// gates are timing/post-Start-cheat oracles and are not ported.
/// As in `jive_dragons`, `foodReserve` is pinned to the seeded 20 so the
/// bank trip fires on loot fill within the deadline.
pub(crate) fn jive_demons_scenario() -> Scenario {
    let mut cmds = stat_cmds(&[
        ("attack", 75),
        ("strength", 75),
        ("defence", 75),
        ("hitpoints", 99),
        ("ranged", 85),
        ("magic", 80),
    ]);
    for cmd in [
        "givebank lobster 400",
        "givebank lawrune 200",
        "givebank airrune 5000",
        "givebank waterrune 200",
        "givebank magic_shortbow 1",
        "givebank rune_arrow 5000",
        "give magic_shortbow 1",
        "give rune_arrow 500",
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
        "seed the ranged demon stat line, stocked pack and bank on the safe tile",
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
            "confirm no seeded coins in pack before Start",
            Proof::ItemIdAtMost {
                id: COINS_ID,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(name, arm));
    }
    steps.push(jive_tele(
        "teleport to the Taverley black demon pocket safespot after preparation is acknowledged",
        BLACK_DEMON_SAFESPOT,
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
            "watch Ranged XP from the demon fight",
            Proof::StatXpGain {
                id: RANGED_STAT,
                min: 1,
            },
            900,
        ),
    ] {
        steps.push(jive_watch(name, arm, ticks));
    }
    // The port's 1500 s deadline, kept: seed, tele and the first demon
    // fight fit well inside it, and no bank leg is gated (see above).
    jive_scenario(JiveScenarioPlan {
        name: "jive_demons",
        card: "JiveDemons",
        steps,
        proof: Proof::StatXpGain {
            id: RANGED_STAT,
            min: 1,
        },
        deadline: Duration::from_secs(1500),
        inject: JIVE_DEMONS_INJECT,
        fixture_loadouts: combat_fixture_loadouts("GreenDragon"),
    })
}

const JIVE_DEMONS_INJECT: &[ScriptSettingInject] = &[
    inj_str("loadout", JIVE_FOOD_LOADOUT),
    inj_str("site", "taverley-black-demon"),
    inj_str("combatStyle", "range"),
    inj_str("bow", "Magic shortbow"),
    inj_str("ammo", "Rune arrow"),
    inj_str("rangeStyle", "rapid"),
    inj_num("ammoWithdraw", 500.0),
    inj_num("foodWithdraw", 20.0),
    inj_num("panicHp", 30.0),
    inj_num("foodReserve", 20.0),
    inj_num("healTo", 90.0),
    inj_num("teleStock", 2.0),
    inj_bool("bankCommonJunk", false),
    inj_str("leaveVia", "teleport"),
    inj_list(
        "loot",
        &[
            "Coins",
            "Rune chainbody",
            "Rune med helm",
            "Blood rune",
            "Law rune",
            "Chaos rune",
            "Herb",
            "Uncut diamond",
            "Uncut ruby",
            "Uncut emerald",
            "Uncut sapphire",
        ],
    ),
    inj_str("logDetail", "Verbose"),
];
