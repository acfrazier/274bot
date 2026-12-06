use super::*;

/// Frozen `alcher-swarm-drain-live`: Magic 70, 20 rich + 8 poor, High default,
/// 20 alchs a trip. After the first native High cast, inject `~macro_event 1`
/// until a Swarm NPC targets the local player. Busy-player `please_finish`
/// is explicit rejection, not spawn. CoreWatch owns interruption/recovery.
pub(crate) const SWARM_MACRO_EVENT_CHEAT: &str = "~macro_event 1";
pub(crate) const SWARM_NPC_NAME: &str = "Swarm";
pub(crate) const SWARM_BUSY_REJECT: &str = "Please finish what you are doing first.";

pub(crate) fn swarm_macro_event_accepted(snap: &GameSnapshot) -> bool {
    Proof::NpcNameTargetingLocal {
        name: SWARM_NPC_NAME,
    }
    .check(snap, None)
}

pub(crate) fn swarm_busy_reject_seq(snap: &GameSnapshot) -> Option<i32> {
    snap.chat_lines().iter().find_map(|line| {
        line.text
            .contains(SWARM_BUSY_REJECT)
            .then_some(line.sequence)
    })
}

/// First attempt after the firstcast arms; later attempts only when chat
/// shows a newer busy rejection than the one consumed by the last send.
pub(crate) fn swarm_macro_event_should_send(
    snap: &GameSnapshot,
    ever_sent: bool,
    last_handled_reject_seq: i32,
) -> bool {
    if swarm_macro_event_accepted(snap) {
        return false;
    }
    if !ever_sent {
        return true;
    }
    swarm_busy_reject_seq(snap).is_some_and(|seq| seq > last_handled_reject_seq)
}

fn swarm_macro_event_inject(
    c: &mut Client,
    snap: &GameSnapshot,
    ever_sent: &AtomicBool,
    last_handled_reject_seq: &AtomicI32,
) -> bool {
    if !swarm_macro_event_should_send(
        snap,
        ever_sent.load(Ordering::Relaxed),
        last_handled_reject_seq.load(Ordering::Relaxed),
    ) {
        return true;
    }
    if !cheat(c, SWARM_MACRO_EVENT_CHEAT).is_sent() {
        return false;
    }
    ever_sent.store(true, Ordering::Relaxed);
    if let Some(seq) = swarm_busy_reject_seq(snap) {
        last_handled_reject_seq.store(seq, Ordering::Relaxed);
    }
    true
}

const ALCHER_SWARM_DRAIN_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "items",
        value: ScriptInjectValue::StrList(&["rune_chainbody", "yew_longbow"]),
    },
    ScriptSettingInject {
        id: "alchs",
        value: ScriptInjectValue::Num(20.0),
    },
];

pub(crate) fn alcher_swarm_drain_scenario() -> Scenario {
    let xp = Proof::StatXpGain {
        id: MAGIC_STAT,
        min: HIGH_ALCH_MAGIC_XP,
    };
    let bank = VARROCK_WEST_BANK;
    let mut steps = script_live_seed_steps();
    steps.push(alcher_swarm_seed_step(bank));
    for (step_name, arm) in [
        (
            "confirm Magic 70 before Start",
            Proof::Stat {
                id: MAGIC_STAT,
                min: 70,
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
            "confirm no seeded noted Yew longbow before Start",
            Proof::ItemIdAtMost {
                id: CERT_YEW_LONGBOW_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded unnoted Yew longbow before Start",
            Proof::ItemIdAtMost {
                id: YEW_LONGBOW_ID,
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
            count: 20,
        },
    ));
    for (step_name, arm) in [
        (
            "acknowledge the exact Yew longbow seed bank",
            Proof::BankItemId {
                id: YEW_LONGBOW_ID,
                count: 8,
            },
        ),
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
            "acknowledge no seeded note of the Yew longbow in bank",
            Proof::BankItemIdAtMost {
                id: CERT_YEW_LONGBOW_ID,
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
        ("watch Magic XP from a High Level Alchemy cast", xp),
        (
            "watch the exact High Level Alchemy coin payment",
            Proof::ItemId {
                id: COINS_ID,
                count: RUNE_CHAINBODY_HIGH_ALCH_COINS,
            },
        ),
        (
            "watch the first High cast consume a noted rune chainbody",
            Proof::ItemIdAtMost {
                id: CERT_RUNE_CHAINBODY_ID,
                count: 19,
            },
        ),
        (
            "watch the first High cast consume a Nature rune",
            Proof::ItemIdAtMost {
                id: NATURE_RUNE_ID,
                count: 19,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    let ever_sent = AtomicBool::new(false);
    let last_handled_reject_seq = AtomicI32::new(i32::MIN);
    steps.push(Step {
        name: "inject the upstream swarm macro_event after the first native High cast",
        kind: StepKind::Repeat {
            send: Box::new(move |c, snap| {
                swarm_macro_event_inject(c, snap, &ever_sent, &last_handled_reject_seq)
            }),
        },
        wait: Wait {
            arm: Proof::NpcNameTargetingLocal {
                name: SWARM_NPC_NAME,
            },
            budget_ticks: 50,
        },
    });
    Scenario {
        name: "alcher_swarm_drain",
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
            deadline: Duration::from_secs(420),
            start_script: Some("Alcher"),
            script_settings_inject: Some(ALCHER_SWARM_DRAIN_INJECT),
            terminal_shot: Some("alcher_swarm_drain"),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

/// Seed Magic 70 and the exact swarm-drain stock before Start.
fn alcher_swarm_seed_step(bank: WorldTile) -> Step {
    Step {
        name: "seed Magic 70 and the exact swarm-drain stock before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, "setstat magic 70");
                cheat(c, "givebank rune_chainbody 20");
                cheat(c, "givebank yew_longbow 8");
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
    }
}
