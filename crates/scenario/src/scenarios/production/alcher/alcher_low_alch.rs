use super::*;

/// `spell=Low` on noted rune chainbodies, the `alcher-low-744-live` fixture:
/// Magic 25 at Varrock West with twelve chainbodies, 200 natures and a Staff
/// of fire banked. Nothing is worn and no outcome is seeded.
const ALCHER_LOW_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "items",
        value: ScriptInjectValue::StrList(&["rune_chainbody"]),
    },
    ScriptSettingInject {
        id: "alchs",
        value: ScriptInjectValue::Num(10.0),
    },
    ScriptSettingInject {
        id: "spell",
        value: ScriptInjectValue::Str("Low"),
    },
];

/// The `alcher-fire-battlestaff-live` fixture: High stays the default (no
/// `spell` inject) and the only fire staff banked is a Fire battlestaff.
const ALCHER_FIRE_BATTLESTAFF_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "items",
        value: ScriptInjectValue::StrList(&["rune_chainbody"]),
    },
    ScriptSettingInject {
        id: "alchs",
        value: ScriptInjectValue::Num(8.0),
    },
];

/// The `alcher_low` scenario: Magic 25 at Varrock West, twelve rune
/// chainbodies / 200 natures / one Staff of fire banked, `spell=Low`, ten alchs
/// a trip. The core witness proves the Low cast arithmetic and the worn staff.
pub(crate) fn alcher_low_scenario() -> Scenario {
    let xp = Proof::StatXpGain {
        id: MAGIC_STAT,
        min: LOW_ALCH_MAGIC_XP,
    };
    let bank = VARROCK_WEST_BANK;
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed Magic 25 and the exact Low fixture stock before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "setstat magic 25");
                cheat(c, "givebank rune_chainbody 12");
                cheat(c, "givebank naturerune 200");
                cheat(c, "givebank staff_of_fire 1");
                cheat(c, &tele_args(bank.level, bank.x, bank.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: bank.x,
                z: bank.z,
                level: bank.level,
                radius: 6,
            },
            budget_ticks: 200,
        },
    });
    for (step_name, arm) in [
        (
            "confirm Magic 25 before Start",
            Proof::Stat {
                id: MAGIC_STAT,
                min: 25,
            },
        ),
        (
            "confirm no seeded noted rune chainbody before Start",
            Proof::ItemIdAtMost {
                id: CERT_RUNE_CHAINBODY_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded unnoted rune chainbody before Start",
            Proof::ItemIdAtMost {
                id: RUNE_CHAINBODY_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded Nature rune outcome before Start",
            Proof::ItemIdAtMost {
                id: NATURE_RUNE_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded coins before Start",
            Proof::ItemIdAtMost {
                id: COINS_ID,
                count: 0,
            },
        ),
        (
            "confirm no staff in the pack before Start",
            Proof::ItemIdAtMost {
                id: STAFF_OF_FIRE_ID,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(bank_fletcher_open_seed_bank(
        "open and acknowledge the exact rune chainbody seed bank",
        Proof::BankItemId {
            id: RUNE_CHAINBODY_ID,
            count: 12,
        },
    ));
    for (step_name, arm) in [
        (
            "acknowledge the exact Nature rune seed bank",
            Proof::BankItemId {
                id: NATURE_RUNE_ID,
                count: 200,
            },
        ),
        (
            "acknowledge the exact Staff of fire seed bank",
            Proof::BankItemId {
                id: STAFF_OF_FIRE_ID,
                count: 1,
            },
        ),
        (
            "acknowledge no seeded note of the chainbody in bank",
            Proof::BankItemIdAtMost {
                id: CERT_RUNE_CHAINBODY_ID,
                count: 0,
            },
        ),
        (
            "acknowledge no Fire battlestaff in the Low bank",
            Proof::BankItemIdAtMost {
                id: FIRE_BATTLESTAFF_ID,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(start_catalog_step());
    for (step_name, arm) in [
        (
            "watch the noted rune chainbody land in the pack",
            Proof::ItemId {
                id: CERT_RUNE_CHAINBODY_ID,
                count: 1,
            },
        ),
        (
            "watch the Staff of fire worn natively",
            Proof::EquipmentId {
                id: STAFF_OF_FIRE_ID,
            },
        ),
        ("watch Magic XP from a Low Level Alchemy cast", xp),
        (
            "watch the exact Low Level Alchemy coin payment",
            Proof::ItemId {
                id: COINS_ID,
                count: RUNE_CHAINBODY_LOW_ALCH_COINS,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    Scenario {
        name: "alcher_low",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: xp,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: SCRIPT_GOLD_DEADLINE,
            start_script: Some("Alcher"),
            script_settings_inject: Some(ALCHER_LOW_INJECT),
            terminal_shot: Some("alcher_low"),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

/// The `alcher_fire_battlestaff` scenario: Magic 70 / Attack 40 at Varrock
/// West with eight chainbodies, 200 natures and exactly one Fire battlestaff
/// banked (no Staff of fire), default High, eight alchs a trip.
pub(crate) fn alcher_fire_battlestaff_scenario() -> Scenario {
    let xp = Proof::StatXpGain {
        id: MAGIC_STAT,
        min: HIGH_ALCH_MAGIC_XP,
    };
    let bank = VARROCK_WEST_BANK;
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed Magic 70, Attack 40 and the exact alternative-staff stock before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "setstat magic 70");
                cheat(c, "setstat attack 40");
                cheat(c, "givebank fire_battlestaff 1");
                cheat(c, "givebank naturerune 200");
                cheat(c, "givebank rune_chainbody 8");
                cheat(c, &tele_args(bank.level, bank.x, bank.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: bank.x,
                z: bank.z,
                level: bank.level,
                radius: 6,
            },
            budget_ticks: 200,
        },
    });
    for (step_name, arm) in [
        (
            "confirm Magic 70 before Start",
            Proof::Stat {
                id: MAGIC_STAT,
                min: 70,
            },
        ),
        (
            "confirm Attack 40 before Start",
            Proof::Stat {
                id: ATTACK_STAT,
                min: 40,
            },
        ),
        (
            "confirm no seeded Fire battlestaff in the pack before Start",
            Proof::ItemIdAtMost {
                id: FIRE_BATTLESTAFF_ID,
                count: 0,
            },
        ),
        (
            "confirm the default Staff of fire is absent from the pack before Start",
            Proof::ItemIdAtMost {
                id: STAFF_OF_FIRE_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded noted rune chainbody before Start",
            Proof::ItemIdAtMost {
                id: CERT_RUNE_CHAINBODY_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded unnoted rune chainbody before Start",
            Proof::ItemIdAtMost {
                id: RUNE_CHAINBODY_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded Nature rune outcome before Start",
            Proof::ItemIdAtMost {
                id: NATURE_RUNE_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded coins before Start",
            Proof::ItemIdAtMost {
                id: COINS_ID,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(bank_fletcher_open_seed_bank(
        "open and acknowledge the exact Fire battlestaff seed bank",
        Proof::BankItemId {
            id: FIRE_BATTLESTAFF_ID,
            count: 1,
        },
    ));
    for (step_name, arm) in [
        (
            "acknowledge the exact Nature rune seed bank",
            Proof::BankItemId {
                id: NATURE_RUNE_ID,
                count: 200,
            },
        ),
        (
            "acknowledge the exact rune chainbody seed bank",
            Proof::BankItemId {
                id: RUNE_CHAINBODY_ID,
                count: 8,
            },
        ),
        (
            "acknowledge Staff of fire is absent from the alternative-staff bank",
            Proof::BankItemIdAtMost {
                id: STAFF_OF_FIRE_ID,
                count: 0,
            },
        ),
        (
            "acknowledge no seeded note of the chainbody in bank",
            Proof::BankItemIdAtMost {
                id: CERT_RUNE_CHAINBODY_ID,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(start_catalog_step());
    for (step_name, arm) in [
        (
            "watch the Fire battlestaff worn natively",
            Proof::EquipmentId {
                id: FIRE_BATTLESTAFF_ID,
            },
        ),
        (
            "watch the noted rune chainbody land in the pack",
            Proof::ItemId {
                id: CERT_RUNE_CHAINBODY_ID,
                count: 1,
            },
        ),
        ("watch Magic XP from a High Level Alchemy cast", xp),
        (
            "watch the exact High Level Alchemy coin payment",
            Proof::ItemId {
                id: COINS_ID,
                count: RUNE_CHAINBODY_HIGH_ALCH_COINS,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    Scenario {
        name: "alcher_fire_battlestaff",
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: xp,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: SCRIPT_GOLD_DEADLINE,
            start_script: Some("Alcher"),
            script_settings_inject: Some(ALCHER_FIRE_BATTLESTAFF_INJECT),
            terminal_shot: Some("alcher_fire_battlestaff"),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}
