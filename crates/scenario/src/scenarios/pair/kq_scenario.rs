use super::companion::{pair_companion_hook, PairCompanionKind, PairCompanionSlot};
use super::kq_witness::{KqFleetWitness, KQ_BANK, KQ_LEADER_ROPES, KQ_WATCHDOG};
use super::*;

pub(super) fn seed_kq_profile(c: &mut Client, has_pass: bool, ropes: u32) {
    cheat(c, "~clearinv");
    cheat(c, "setvar heroquest 15");
    for skill in [
        "attack",
        "strength",
        "defence",
        "ranged",
        "hitpoints",
        "prayer",
        "magic",
    ] {
        cheat(c, &format!("setstat {skill} 99"));
    }
    for (item, count) in [
        ("dragon_mace", 2),
        ("rune_full_helm", 2),
        ("black_dragonhide_body", 2),
        ("black_dragonhide_chaps", 2),
        ("black_dragon_vambraces", 2),
        ("amulet_of_power", 2),
        ("leather_boots", 2),
        ("ring_of_recoil", 4),
        ("rune_arrow", 1000),
        ("magic_shortbow", 2),
        ("rope", ropes),
        ("4doseprayerrestore", 8),
        ("4dose2antipoison", 4),
        ("4dose2attack", 4),
        ("4dose2strength", 4),
        ("4dose2defense", 4),
        ("ring_of_dueling_8", 4),
        ("airrune", 100),
        ("lawrune", 20),
        ("shark", 100),
        ("coins", 1000),
    ] {
        cheat(c, &format!("givebank {item} {count}"));
    }
    if has_pass {
        cheat(c, "givebank shantay_pass 4");
    }
    cheat(c, &tele_args(KQ_BANK.level, KQ_BANK.x, KQ_BANK.z));
}

/// The KQ witness steps' read-only terminal summary closure: one
/// shared witness, read at terminal time only, on a pass and on a
/// failure alike.
fn kq_terminal_summary(
    witness: &Arc<Mutex<KqFleetWitness>>,
) -> Option<Box<dyn Fn() -> String + Send + Sync>> {
    let witness = Arc::clone(witness);
    Some(Box::new(move || {
        witness.lock().expect("KQ witness mutex").terminal_summary()
    }))
}

fn kq_witness_companion(
    profile: usize,
    witness: Arc<Mutex<KqFleetWitness>>,
    prep_barrier: PairPrepBarrier,
) -> Companion {
    Companion {
        profile,
        per_frame: {
            let mut slot = PairCompanionSlot::new(PairCompanionKind::KqMember);
            slot.profile = profile;
            slot.kq_has_pass = profile <= 1;
            slot.kq_witness = Some(witness);
            slot.prep_barrier = Some(prep_barrier);
            pair_companion_hook(slot)
        },
    }
}

/// Four-account max-stat JiveKQ gold: all members share one minted roster,
/// provision from Shantay, descend together, kill both Queen phases, and
/// return through the next fresh bank. A listed drop banked on the way is
/// recorded in the receipt, never required (see [`KqFleetWitness`]). JiveKQ
/// is not Start-enabled in 0.1.9 (its catalog card is dim); this witness
/// Starts it past the dim for the Beta 1 qualification (see
/// [`KQ_LEADER_ROPES`]).
pub(crate) fn jive_kq_four_scenario() -> Scenario {
    let witness = Arc::new(Mutex::new(KqFleetWitness::default()));
    let prep_barrier = PairPrepBarrier::new(3);
    let mut steps = script_live_seed_steps();
    steps.push(kq_seed_step());
    steps.push(kq_prep_gate_step(&prep_barrier));
    let kq_handle = crate::named_predicates::KqFleetWitnessHandle::from_arc(Arc::clone(&witness));
    steps.push(kq_arm_step(&kq_handle));
    steps.push(start_catalog_step());
    steps.extend(kq_witness_gate_steps(&kq_handle, &witness));
    steps.push(kq_stop_step());
    steps.push(kq_begin_finish_step(&witness));
    steps.push(kq_finish_ready_step(&kq_handle, &witness));
    steps.push(kq_close_bank_step());
    Scenario {
        name: "jive_kq_four",
        seed: Seed {
            profiles: vec![
                ("test", "test"),
                ("test2", "test2"),
                ("test3", "test3"),
                ("test4", "test4"),
            ],
            mainland: true,
        },
        steps,
        proof: Proof::BankClosed,
        companions: kq_witness_companions(&witness, prep_barrier),
        settings: ScenarioSettings {
            full_rate: true,
            only_render_selected: false,
            require_mainland_base: true,
            start_script: Some("JiveKQ"),
            fleet_start: Some(FleetStart::JiveKq),
            deadline: KQ_WATCHDOG,
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}

/// The six KQ witness gates from identities through safe-complete.
fn kq_witness_gate_steps(
    handle: &crate::named_predicates::KqFleetWitnessHandle,
    witness: &Arc<Mutex<KqFleetWitness>>,
) -> Vec<Step> {
    vec![
        kq_witness_await_step(
            handle,
            KqWitnessGateSpec {
                gate_name: "kq_identities",
                step_name: "begin four-slot KQ witness after Start",
                evidence: crate::named_predicates::EVIDENCE_KQ_IDENTITIES,
                budget_ticks: 400,
                expect_msg: "kq_identities gate binds",
            },
            kq_terminal_summary(witness),
        ),
        kq_witness_await_step(
            handle,
            KqWitnessGateSpec {
                gate_name: "kq_first_descent",
                step_name: "observe pass sources, exact packs, peer holds, consumed ropes, and first descent",
                evidence: crate::named_predicates::EVIDENCE_KQ_FIRST_DESCENT,
                budget_ticks: 2400,
                expect_msg: "kq_first_descent gate binds",
            },
            kq_terminal_summary(witness),
        ),
        kq_witness_await_step(
            handle,
            KqWitnessGateSpec {
                gate_name: "kq_first_combat",
                step_name: "observe both forms and each member's protected cardinal combat contribution",
                evidence: crate::named_predicates::EVIDENCE_KQ_FIRST_COMBAT,
                budget_ticks: 2400,
                expect_msg: "kq_first_combat gate binds",
            },
            kq_terminal_summary(witness),
        ),
        kq_witness_await_step(
            handle,
            KqWitnessGateSpec {
                gate_name: "kq_first_kill_banked",
                step_name: "observe alive-zero-absent kill and first fresh bank return",
                evidence: crate::named_predicates::EVIDENCE_KQ_FIRST_KILL_BANKED,
                budget_ticks: 3600,
                expect_msg: "kq_first_kill_banked gate binds",
            },
            kq_terminal_summary(witness),
        ),
        kq_witness_await_step(
            handle,
            KqWitnessGateSpec {
                gate_name: "kq_second_descent",
                step_name: "observe all four restock, descend again, and attack the respawn",
                evidence: crate::named_predicates::EVIDENCE_KQ_SECOND_DESCENT,
                budget_ticks: 3600,
                expect_msg: "kq_second_descent gate binds",
            },
            kq_terminal_summary(witness),
        ),
        kq_witness_await_step(
            handle,
            KqWitnessGateSpec {
                gate_name: "kq_safe_complete",
                step_name: "observe escapes, overlapping restock, second kill, and safe bank teardown",
                evidence: crate::named_predicates::EVIDENCE_KQ_SAFE_COMPLETE,
                budget_ticks: 3600,
                expect_msg: "kq_safe_complete gate binds",
            },
            kq_terminal_summary(witness),
        ),
    ]
}

/// The finish-ready gate: every companion's bank is closed after the fleet stop.
fn kq_finish_ready_step(
    handle: &crate::named_predicates::KqFleetWitnessHandle,
    witness: &Arc<Mutex<KqFleetWitness>>,
) -> Step {
    kq_witness_await_step(
        handle,
        KqWitnessGateSpec {
            gate_name: "kq_finish_ready",
            step_name: "observe every companion bank closed after the fleet stop",
            evidence: crate::named_predicates::EVIDENCE_KQ_FINISH_READY,
            budget_ticks: 120,
            expect_msg: "kq_finish_ready gate binds",
        },
        kq_terminal_summary(witness),
    )
}

/// The three KQ companion profiles, each with its own witness and prep barrier.
fn kq_witness_companions(
    witness: &Arc<Mutex<KqFleetWitness>>,
    prep_barrier: PairPrepBarrier,
) -> Vec<Companion> {
    (1..4)
        .map(|profile| kq_witness_companion(profile, Arc::clone(witness), prep_barrier.clone()))
        .collect()
}

/// Seed the four-account KQ banks and stage the driven slot at Shantay.
fn kq_seed_step() -> Step {
    Step {
        name: "seed four-account KQ banks and stage at Shantay",
        kind: StepKind::Perform {
            send: Box::new(|c, _| {
                seed_kq_profile(c, true, KQ_LEADER_ROPES);
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: KQ_BANK.x,
                z: KQ_BANK.z,
                level: KQ_BANK.level,
                radius: 8,
            },
            budget_ticks: 240,
        },
    }
}

/// Bind the companions-prepared gate and wait for the three KQ fixtures.
fn kq_prep_gate_step(prep_barrier: &PairPrepBarrier) -> Step {
    let kq_prep_gate = crate::named_predicates::NamedPredicateGate::bind(
        "companions_prepared",
        crate::named_predicates::NamedPredicateParams::CompanionsPrepared(
            crate::named_predicates::CompanionsPreparedParams {
                evidence: std::borrow::Cow::Borrowed(
                    crate::named_predicates::EVIDENCE_KQ_COMPANIONS_PREPARED,
                ),
                barrier: prep_barrier.clone(),
            },
        ),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect("companions_prepared gate binds");
    Step {
        name: "wait for all three KQ companion fixtures before Start",
        kind: StepKind::Await {
            evidence: crate::named_predicates::EVIDENCE_KQ_COMPANIONS_PREPARED,
            ready: Box::new(move |snap| {
                kq_prep_gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary: None,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 600,
        },
    }
}

/// Arm the KQ witness before the delayed leader Start.
fn kq_arm_step(kq_handle: &crate::named_predicates::KqFleetWitnessHandle) -> Step {
    let arm_step = crate::named_predicates::NamedArmingStep::bind(
        "kq_armed",
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle.clone()),
    )
    .expect("kq_armed step binds");
    Step {
        name: "arm KQ witness before the delayed leader Start",
        kind: StepKind::Perform {
            send: Box::new(move |_, _| {
                arm_step.arm();
                true
            }),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 20,
        },
    }
}

/// One KQ-witness gate bind plus its Await step, shared by the seven
/// gated KQ observations.
struct KqWitnessGateSpec {
    gate_name: &'static str,
    step_name: &'static str,
    evidence: &'static str,
    budget_ticks: u32,
    expect_msg: &'static str,
}

fn kq_witness_await_step(
    kq_handle: &crate::named_predicates::KqFleetWitnessHandle,
    spec: KqWitnessGateSpec,
    summary: Option<Box<dyn Fn() -> String + Send + Sync>>,
) -> Step {
    let gate = crate::named_predicates::NamedPredicateGate::bind(
        spec.gate_name,
        crate::named_predicates::NamedPredicateParams::KqWitness(kq_handle.clone()),
        crate::named_predicates::PredicateAuthority::Table,
    )
    .expect(spec.expect_msg);
    Step {
        name: spec.step_name,
        kind: StepKind::Await {
            evidence: spec.evidence,
            ready: Box::new(move |snap| {
                gate.check(crate::named_predicates::PredicateContext::snapshot_only(
                    snap,
                ))
            }),
            summary,
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: spec.budget_ticks,
        },
    }
}

/// Stop the KQ fleet once every witness is met (JIVE-KQ-1024).
fn kq_stop_step() -> Step {
    // Coordinated safe finish (JIVE-KQ-1024). The step above ends only
    // when every KQ witness holds for the whole fleet, so party
    // coordination stays intact until no teammate still needs it.
    // Only then does the scenario stop the fleet: `StopScript` runs
    // the product Stop path for every stashed fleet slot
    // (`host-play/src/live_start.rs`, the `on_stop_script` branch stops
    // each pending card), and its `ScriptIdle` arm holds only on the
    // host's observed idle driven slot. The 10-tick budget is the
    // existing Stop guard (`quester.rs`, "stop Quester mid-quest").
    Step {
        name: "stop the KQ fleet after every witness is met",
        kind: StepKind::StopScript,
        wait: Wait {
            arm: Proof::ScriptIdle,
            budget_ticks: 10,
        },
    }
}

/// Begin the coordinated safe finish after the fleet stop.
fn kq_begin_finish_step(witness: &Arc<Mutex<KqFleetWitness>>) -> Step {
    // With the scripts stopped, the finish closes every bank the
    // bots still have open and then proves the current closed state.
    // Each companion closes its own bank in `pair_companion_frame`
    // throughout the finish, and the Await below requires every
    // companion's latest post-finish observation to show it closed
    // (`KqFleetWitness::finish_ready`): an open observation revokes
    // that slot until a later closed one, so a bank interaction the
    // stopped script had already sent may land and be closed again
    // without counting stale. The driven bot's close sends run last,
    // after that Await, so its in-flight interaction has the whole
    // companion finish to land before the repeated sends start; its
    // `BankClosed` arm and the scenario proof then judge the driven
    // bank's real current state. One close send is acted on by the
    // next game tick and the companion send pacing is 400 ms
    // (`send_ok`), under one 600 ms tick; the 120-tick budgets are
    // the guards this file already uses for a `BankClosed` watch
    // (`clue_duel_3554_scenario`), not expected durations. The
    // sticky `safely_banked` latch never proves the finish.
    let finish_witness = Arc::clone(witness);
    Step {
        name: "begin the KQ safe finish after the fleet stop",
        kind: StepKind::Perform {
            send: Box::new(move |_, _| {
                finish_witness
                    .lock()
                    .expect("KQ witness mutex")
                    .begin_finish();
                true
            }),
        },
        wait: Wait {
            arm: Proof::Stat { id: 16, min: 0 },
            budget_ticks: 20,
        },
    }
}

/// Close the driven bot's bank after the fleet stop.
fn kq_close_bank_step() -> Step {
    Step {
        name: "close the driven bot's bank after the fleet stop",
        kind: StepKind::Repeat {
            send: Box::new(|c, snapshot| {
                matches!(
                    Interactions::new(snapshot, c).close_modal(),
                    SendResult::Sent { .. } | SendResult::Refused { .. }
                )
            }),
        },
        wait: Wait {
            arm: Proof::BankClosed,
            budget_ticks: 120,
        },
    }
}
