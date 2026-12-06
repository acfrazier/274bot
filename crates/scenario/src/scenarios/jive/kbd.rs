use super::*;
/// Ported from rs2b0t `e2e/jivekbd-live.ts` @2de6bb23 (defaults: Fire
/// Blast, teleport out, start at Edgeville bank).
/// Changed: upstream's dose-trace/alcove-soak/starve milestones are
/// log-and-trace oracles; the same legs are proven here by the worn
/// banked Dragonfire shield (the script must withdraw it at Edgeville:
/// the pack does not carry it), arrival on the lair alcove tile (the
/// Wilderness ladder/lever entry upstream's `dose`/`dungeon`/`lair`
/// milestones sequence), Magic XP from casting, and the King Black
/// Dragon's guaranteed Dragon bones reaching the pack (always on its
/// table, rs2b0t `src/bot/data/dropdb.ts:52` "King black dragon").
/// The run keeps upstream's full entry leg: no teleport into the lair.
pub(crate) fn jive_kbd_scenario() -> Scenario {
    let bank = EDGEVILLE_BANK;
    let mut cmds = stat_cmds(&[
        ("attack", 75),
        ("strength", 75),
        ("defence", 75),
        ("hitpoints", 99),
        ("magic", 80),
    ]);
    for cmd in [
        "givebank lobster 400",
        "givebank airrune 5000",
        "givebank deathrune 5000",
        "givebank chaosrune 5000",
        "givebank firerune 500",
        "givebank 4dose2antipoison 20",
        "givebank staff_of_fire 1",
        "givebank antidragonbreathshield 1",
        "givebank lawrune 200",
        "give staff_of_fire 1",
        "give airrune 1200",
        "give deathrune 300",
        "give chaosrune 300",
        "give firerune 20",
        "give 4dose2antipoison 1",
        "give lobster 20",
        "give lawrune 6",
    ] {
        cmds.push(cmd.to_string());
    }
    cmds.push(tele_args(bank.level, bank.x, bank.z));
    let mut steps = script_live_seed_steps();
    steps.push(jive_seed(
        "seed the KBD mage stat line, stocked pack and Edgeville bank, stand at the bank",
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
            "acknowledge Magic 80 before Start",
            Proof::Stat {
                id: MAGIC_STAT,
                min: 80,
            },
        ),
        (
            "acknowledge the carried staff of fire before Start",
            Proof::ItemId {
                id: STAFF_OF_FIRE_ID,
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
            "confirm the dragonfire shield is bank-only, not carried, before Start",
            Proof::ItemIdAtMost {
                id: DRAGONFIRE_SHIELD_ID,
                count: 0,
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
    steps.push(start_catalog_step());
    for (name, arm, ticks) in [
        (
            "watch the banked dragonfire shield get withdrawn and worn",
            Proof::EquipmentId {
                id: DRAGONFIRE_SHIELD_ID,
            },
            600,
        ),
        (
            "watch the Wilderness entry end on the lair alcove",
            Proof::ArrivedNear {
                x: KBD_ALCOVE.x,
                z: KBD_ALCOVE.z,
                level: KBD_ALCOVE.level,
                radius: 3,
            },
            1800,
        ),
        (
            "watch Magic XP from Fire Blast casts at the dragon",
            Proof::StatXpGain {
                id: MAGIC_STAT,
                min: 34,
            },
            900,
        ),
        (
            "watch the kill's dragon bones reach the pack",
            Proof::ItemId {
                id: DRAGON_BONES_ID,
                count: 1,
            },
            3600,
        ),
    ] {
        steps.push(jive_watch(name, arm, ticks));
    }
    // Upstream's own default budget is 45 minutes: Edgeville restock, the
    // Wilderness walk/ladder/lever entry, and a 240-HP dragon whose magic
    // defence makes a kill a few hundred Fire Blast casts, possibly across
    // a rune restock trip.
    jive_scenario(JiveScenarioPlan {
        name: "jive_kbd",
        card: "JiveKBD",
        steps,
        proof: Proof::StatXpGain {
            id: MAGIC_STAT,
            min: 34,
        },
        deadline: Duration::from_secs(2700),
        inject: JIVE_KBD_INJECT,
        fixture_loadouts: combat_fixture_loadouts("GreenDragon"),
    })
}

const JIVE_KBD_INJECT: &[ScriptSettingInject] = &[
    inj_str("loadout", JIVE_FOOD_LOADOUT),
    inj_str("staff", "Staff of fire"),
    inj_str("spell", "Fire Blast"),
    inj_num("runesWithdraw", 150.0),
    inj_num("runeBuffer", 300.0),
    inj_num("foodWithdraw", 20.0),
    inj_num("dosesWithdraw", 1.0),
    inj_num("panicHp", 30.0),
    inj_num("foodReserve", 4.0),
    inj_num("healTo", 90.0),
    inj_str("site", "kbd-lair"),
    inj_num("teleStock", 2.0),
    inj_bool("bankCommonJunk", false),
    inj_list(
        "loot",
        &[
            "Dragon bones",
            "Dragonhide",
            "Coins",
            "Rune longsword",
            "Adamant platebody",
            "Dragon med helm",
            "Adamant axe",
            "Rune axe",
            "Mithril battleaxe",
            "Amulet of strength",
            "Bronze arrow",
            "Iron arrow",
            "Air rune",
            "Fire rune",
            "Blood rune",
            "Law rune",
            "Death rune",
            "Adamantite bar",
            "Runite bar",
            "Coal",
            "Iron ore",
            "Yew logs",
            "Shark",
            "Lobster",
            "Oyster pearls",
            "Uncut diamond",
            "Uncut ruby",
            "Uncut emerald",
            "Uncut sapphire",
        ],
    ),
    inj_str("logDetail", "Verbose"),
];
