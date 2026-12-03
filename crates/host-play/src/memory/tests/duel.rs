use super::*;

/// The Duel Arena card pairs its own slots: an even fleet stages one
/// mint-order pair at a time (hold outside the lobby, admit, Start, completed
/// duel, park at the hold, keep parked until every pair has fought)
/// and keeps the scenario's proof. A fleet that cannot pair, or another
/// scenario, is refused or untouched. N=2, N=10 and N=50 share that path.
#[test]
fn duel_fleets_pair_up_and_owe_a_completed_duel_after_start() {
    let baseline = scenario::get("duel_arena").expect("duel scenario");
    let start = baseline
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
        .expect("Start");
    assert_eq!(start + 1, baseline.steps.len(), "Start is the last step");

    for n in [2, 10, 50] {
        let gate = DuelPairGate::new(n);
        let mut fleet = scenario::get("duel_arena").expect("duel scenario");
        qualify_duel_arena_fleet(&mut fleet, n, 0, Some(&gate)).expect("even fleet");
        assert_eq!(fleet.steps.len(), baseline.steps.len() + 6, "N={n}");
        assert_eq!(
            fleet.steps[start].name,
            "hold this slot outside the challenge area until its pair is admitted"
        );
        assert_eq!(
            fleet.steps[start + 1].name,
            "wait until this pair is admitted to the challenge area"
        );
        assert_eq!(
            fleet.steps[start + 2].name,
            "tele this pair into the challenge area for Start"
        );
        assert!(
            matches!(fleet.steps[start + 3].kind, scenario::StepKind::StartScript),
            "N={n}"
        );
        let watch = &fleet.steps[start + 4];
        assert!(matches!(watch.kind, scenario::StepKind::Await { .. }));
        assert_eq!(watch.wait.budget_ticks, DUEL_COMPLETED_DUEL_BUDGET_TICKS);
        assert_eq!(
            fleet.steps[start + 5].name,
            "park this slot outside the challenge area after its duel"
        );
        assert!(matches!(
            fleet.steps[start + 6].kind,
            scenario::StepKind::Repeat { .. }
        ));
        assert_eq!(fleet.proof, baseline.proof, "N={n}");
    }

    for n in [1, 3, 49] {
        let mut fleet = scenario::get("duel_arena").expect("duel scenario");
        let error = qualify_duel_arena_fleet(&mut fleet, n, 0, None).expect_err("unpairable");
        assert!(error.contains("even fleet"), "N={n}: {error}");
        assert_eq!(fleet.steps.len(), baseline.steps.len(), "N={n}");
    }

    let mut moss = scenario::get("moss_giant_bank_start").expect("moss scenario");
    let steps = moss.steps.len();
    qualify_duel_arena_fleet(&mut moss, 1, 0, None).expect("other scenarios pass through");
    assert_eq!(moss.steps.len(), steps);
}

fn duel_tile(tile: WorldTile) -> (i32, i32, i32) {
    (tile.x, tile.z, tile.level)
}

fn report_at(gate: &DuelPairGate, slots: &[usize], tile: WorldTile) {
    for &slot in slots {
        gate.observe(slot, duel_tile(tile));
    }
}

/// One step inside the zone clearance, still outside the challenge area.
const DUEL_NEAR_ZONE: WorldTile = WorldTile {
    x: DUEL_ZONE.0 - DUEL_ZONE_CLEARANCE_STEPS + 1,
    z: 3230,
    level: 0,
};

/// A four-slot fleet whose pair 0 has fought and parked, so pair 1 is
/// admitted. Every slot's latest report is clear at the hold and was made
/// before any pair-1 Start request.
fn duel_gate_with_pair1_admitted() -> Arc<DuelPairGate> {
    let gate = DuelPairGate::new(4);
    for slot in 0..4 {
        gate.mark_holding(slot);
    }
    for slot in [0, 1] {
        assert_eq!(gate.poll_start(slot), StartPermit::Wait);
    }
    report_at(&gate, &[2, 3], DUEL_HOLD);
    for slot in [0, 1] {
        assert_eq!(gate.poll_start(slot), StartPermit::Granted);
    }
    report_at(&gate, &[0, 1], DUEL_PEN);
    report_at(&gate, &[0, 1], DUEL_HOLD);
    gate.mark_parked(0);
    gate.mark_parked(1);
    report_at(&gate, &[0, 1, 2, 3], DUEL_HOLD);
    assert!(gate.admitted(2) && gate.admitted(3));
    gate
}

/// Poll `slot`'s Start until it is decided, failing on a hang.
fn decided_start(gate: &DuelPairGate, slot: usize) -> StartPermit {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match gate.poll_start(slot) {
            StartPermit::Wait => {
                assert!(
                    Instant::now() < deadline,
                    "slot {slot}'s Start never decided"
                );
                std::thread::yield_now();
            }
            decided => return decided,
        }
    }
}

fn assert_slot0_breach(permit: StartPermit) {
    let StartPermit::Refused(failure) = permit else {
        panic!("expected slot 0's breach to refuse the Start, got {permit:?}");
    };
    assert_eq!(failure.slot, 0);
    assert!(
        failure.message.contains("clearance breach") && failure.message.contains("slot 0"),
        "{}",
        failure.message
    );
}

/// Pair 1 cannot leave the hold until both members of pair 0 have parked
/// at it. A Start needs a permit, granted in request order and only once
/// every slot outside the pair has reported clear since the request. The
/// admitted pair's own trips to the lobby and the pens are not breaches,
/// and the fence comes down only once the last pair has parked and every
/// slot has reported clear since.
#[test]
fn duel_pair_gate_admits_one_pair_after_both_are_parked() {
    let gate = DuelPairGate::new(4);
    assert!(!gate.admitted(0), "hold is empty");
    for slot in 0..4 {
        gate.mark_holding(slot);
    }
    assert!(gate.admitted(0) && gate.admitted(1));
    assert!(!gate.admitted(2), "pair 1 waits on pair 0");

    assert_eq!(
        gate.poll_start(0),
        StartPermit::Wait,
        "nobody has reported since the request"
    );
    assert_eq!(gate.poll_start(1), StartPermit::Wait);
    report_at(&gate, &[2], DUEL_HOLD);
    assert_eq!(
        gate.poll_start(0),
        StartPermit::Wait,
        "slot 3 has not reported"
    );
    report_at(&gate, &[3], DUEL_HOLD);
    assert_eq!(
        gate.poll_start(1),
        StartPermit::Wait,
        "slot 0 heads the queue"
    );
    assert_eq!(gate.poll_start(0), StartPermit::Granted);
    assert_eq!(
        gate.poll_start(1),
        StartPermit::Granted,
        "the same reports postdate its request"
    );

    report_at(&gate, &[0, 1], DUEL_LOBBY);
    report_at(&gate, &[0, 1], DUEL_PEN);
    report_at(&gate, &[0, 1], DUEL_LOBBY);
    assert_eq!(gate.failure(), None, "the admitted pair may leave the hold");
    assert!(
        !gate.admitted(2),
        "a pair back from its duel is still in the lobby"
    );

    report_at(&gate, &[0], DUEL_HOLD);
    gate.mark_parked(0);
    assert!(!gate.admitted(2), "one parked fighter is not a pair");
    gate.mark_parked(0);
    report_at(&gate, &[1], DUEL_HOLD);
    gate.mark_parked(1);
    assert!(gate.admitted(2) && gate.admitted(3), "pair 0 is parked");
    assert!(!gate.admitted(0), "a fought pair is not admitted again");

    assert_eq!(gate.poll_start(2), StartPermit::Wait);
    report_at(&gate, &[0, 1], DUEL_HOLD);
    assert_eq!(gate.poll_start(2), StartPermit::Granted);
    assert_eq!(
        gate.poll_start(3),
        StartPermit::Wait,
        "its request postdates those reports"
    );
    report_at(&gate, &[0, 1], DUEL_HOLD);
    assert_eq!(gate.poll_start(3), StartPermit::Granted);

    report_at(&gate, &[2, 3], DUEL_PEN);
    report_at(&gate, &[2, 3], DUEL_HOLD);
    gate.mark_parked(2);
    gate.mark_parked(3);
    assert!(
        !gate.released(),
        "no slot has reported since the last pair parked"
    );
    report_at(&gate, &[0, 1, 2], DUEL_HOLD);
    assert!(!gate.released(), "slot 3 has not reported since");
    report_at(&gate, &[3], DUEL_HOLD);
    assert!(gate.released(), "staging is over");
    report_at(&gate, &[0, 1, 2, 3], DUEL_LOBBY);
    assert_eq!(gate.failure(), None, "released slots may enter the lobby");
}

/// R5: the frontend Started on each slot's latest clear bit, which could
/// predate the Start by any amount (a stalled slot thread while the
/// server moved the player). A grant now needs a report made after the
/// request, so a stalled thread holds the Start and its report on
/// resuming decides it.
#[test]
fn a_stale_clear_report_cannot_grant_a_start_while_its_slot_thread_is_stalled() {
    for resumed_at in [DUEL_NEAR_ZONE, DUEL_HOLD] {
        let gate = duel_gate_with_pair1_admitted();
        let live = AtomicBool::new(true);
        let (resume, stalled) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let slot0 = scope.spawn({
                let gate = &gate;
                move || {
                    stalled.recv().expect("resume slot 0");
                    gate.observe(0, duel_tile(resumed_at));
                }
            });
            let slot1 = scope.spawn(|| {
                while live.load(Ordering::Acquire) {
                    gate.observe(1, duel_tile(DUEL_HOLD));
                    std::thread::yield_now();
                }
            });
            for _ in 0..200 {
                assert_eq!(
                    gate.poll_start(2),
                    StartPermit::Wait,
                    "slot 0's clear reading predates the request while its thread is stalled"
                );
                std::thread::sleep(Duration::from_micros(200));
            }
            resume.send(()).expect("slot 0 is waiting");
            slot0.join().expect("slot 0 reports");
            let permit = decided_start(&gate, 2);
            live.store(false, Ordering::Release);
            slot1.join().expect("slot 1 reports");
            if resumed_at == DUEL_HOLD {
                assert_eq!(permit, StartPermit::Granted, "a fresh clear report grants");
            } else {
                assert_slot0_breach(permit);
            }
        });
    }
}

/// R5: admission checked the breach, then scanned independent per-slot
/// bits, so a breach recorded between the two still Started the pair. A
/// breach and a grant now share one lock, and the grant needs a report
/// after the request: a breach reported concurrently with a Start request
/// is never granted, whichever takes the lock first.
#[test]
fn a_breach_reported_concurrently_with_a_start_request_is_never_granted() {
    let gate = duel_gate_with_pair1_admitted();
    assert_eq!(gate.poll_start(2), StartPermit::Wait, "request first");
    report_at(&gate, &[0], DUEL_NEAR_ZONE);
    report_at(&gate, &[1], DUEL_HOLD);
    assert_slot0_breach(gate.poll_start(2));
    assert_slot0_breach(gate.poll_start(3));

    for _ in 0..500 {
        let gate = duel_gate_with_pair1_admitted();
        let barrier = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                gate.observe(0, duel_tile(DUEL_NEAR_ZONE));
            });
            scope.spawn(|| {
                barrier.wait();
                for _ in 0..20 {
                    gate.observe(1, duel_tile(DUEL_HOLD));
                }
            });
            barrier.wait();
            assert_slot0_breach(decided_start(&gate, 2));
        });
    }
}

/// R5: the fence lapsed once every slot had entered a pen, so a parked
/// slot's late report from near the arena recorded nothing. It now stays
/// up after every pair has entered a pen, and comes down only after the
/// last pair has parked and every slot has reported clear since: a late
/// in-zone report then is a breach, not a release.
#[test]
fn the_fence_stays_up_after_every_pair_has_entered_a_pen() {
    for last_pair_parked in [false, true] {
        let gate = duel_gate_with_pair1_admitted();
        assert_eq!(gate.poll_start(2), StartPermit::Wait);
        assert_eq!(gate.poll_start(3), StartPermit::Wait);
        report_at(&gate, &[0, 1], DUEL_HOLD);
        assert_eq!(gate.poll_start(2), StartPermit::Granted);
        assert_eq!(gate.poll_start(3), StartPermit::Granted);
        report_at(&gate, &[2, 3], DUEL_PEN);
        if last_pair_parked {
            report_at(&gate, &[2, 3], DUEL_HOLD);
            gate.mark_parked(2);
            gate.mark_parked(3);
            report_at(&gate, &[1, 2, 3], DUEL_HOLD);
            assert!(
                !gate.released(),
                "slot 0 has not reported since the last pair parked"
            );
        }
        report_at(&gate, &[0], DUEL_NEAR_ZONE);
        let failure = gate
            .failure()
            .expect("near the arena after every pair has entered a pen is a breach");
        assert_eq!(failure.slot, 0);
        assert!(
            failure.message.contains("clearance breach"),
            "{}",
            failure.message
        );
        report_at(&gate, &[0], DUEL_HOLD);
        assert!(!gate.released(), "a breach never lowers the fence");
    }
}

/// A slot whose client thread exits can no longer report, so while the
/// fence is up its exit fails the fleet instead of stalling every later
/// Start; once staging is over (teardown), it does not.
#[test]
fn a_slot_thread_exit_fails_the_fleet_only_while_the_fence_is_up() {
    let gate = duel_gate_with_pair1_admitted();
    assert_eq!(gate.poll_start(2), StartPermit::Wait);
    gate.retire(0);
    let StartPermit::Refused(failure) = gate.poll_start(2) else {
        panic!("a retired slot must refuse the pending Start");
    };
    assert_eq!(failure.slot, 0);
    assert!(
        failure.message.contains("client thread exited"),
        "{}",
        failure.message
    );

    let gate = duel_gate_with_pair1_admitted();
    for slot in [2, 3] {
        assert_eq!(gate.poll_start(slot), StartPermit::Wait);
        report_at(&gate, &[0, 1], DUEL_HOLD);
        assert_eq!(gate.poll_start(slot), StartPermit::Granted);
    }
    report_at(&gate, &[2, 3], DUEL_HOLD);
    gate.mark_parked(2);
    gate.mark_parked(3);
    report_at(&gate, &[0, 1, 2, 3], DUEL_HOLD);
    assert!(gate.released());
    for slot in 0..4 {
        gate.retire(slot);
    }
    assert_eq!(
        gate.failure(),
        None,
        "teardown after staging is not a failure"
    );
}

fn duel_client_at(tile: WorldTile) -> Client {
    let mut client = Client::new(client::client::ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: "/tmp".into(),
        members: true,
        lowmem: false,
    });
    client.ingame = true;
    client.set_cheat_admission(client::CheatAdmission::Granted);
    client.scene_state = 2;
    client.map_build_base_x = (tile.x >> 6) << 6;
    client.map_build_base_z = (tile.z >> 6) << 6;
    client.minusedlevel = tile.level;
    client.local_player = Some(ClientPlayer::at(
        tile.x - client.map_build_base_x,
        tile.z - client.map_build_base_z,
    ));
    for prot in [
        ServerProt::PLAYER_INFO,
        ServerProt::REBUILD_NORMAL,
        ServerProt::UPDATE_STAT,
    ] {
        client.bump_gens(prot);
    }
    client
}

fn set_duel_tile(client: &mut Client, tile: WorldTile) {
    client.map_build_base_x = (tile.x >> 6) << 6;
    client.map_build_base_z = (tile.z >> 6) << 6;
    client.minusedlevel = tile.level;
    client.local_player = Some(ClientPlayer::at(
        tile.x - client.map_build_base_x,
        tile.z - client.map_build_base_z,
    ));
    client.scene_state = 2;
    client.bump_gens(ServerProt::REBUILD_NORMAL);
    client.bump_gens(ServerProt::PLAYER_INFO);
}

fn out_contains(client: &Client, needle: &str) -> bool {
    let bytes = &client.out.data()[..client.out.pos];
    bytes
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

fn hold_tele_cheat() -> String {
    tele_args(DUEL_HOLD.level, DUEL_HOLD.x, DUEL_HOLD.z)
}

/// Slot 0 of a four-slot duel fleet from its completed-duel watch on,
/// driven through `seed_frame` like `client_frame`, scene-settle gate off.
fn duel_slot0_after_start(gate: &Arc<DuelPairGate>) -> Seed {
    let mut scenario = scenario::get("duel_arena").expect("duel scenario");
    qualify_duel_arena_fleet(&mut scenario, 4, 0, Some(gate)).expect("even fleet");
    let watch = scenario
        .steps
        .iter()
        .position(|step| step.name == "watch this slot finish a duel with another fleet member")
        .expect("completed-duel watch");
    scenario.steps.drain(..watch);
    scenario.seed.mainland = false;
    scenario.settings.require_mainland_base = false;
    let mut runner = scenario::ScenarioRunner::with_world(scenario, None);
    runner.set_scene_settle(Duration::ZERO);
    Seed {
        runner,
        started: false,
        step_names: Vec::new(),
        last_step: None,
        duel: Some(DuelSlot {
            gate: Arc::clone(gate),
            slot: 0,
        }),
    }
}

const DUEL_PEN: WorldTile = WorldTile {
    x: 3340,
    z: 3250,
    level: 0,
};

/// Drive slot 0 from the lobby through its duel back to the hold, where
/// the keep-parked Repeat parks it. Pair 0's other member is reported and
/// parked directly.
fn park_duel_slot0(gate: &DuelPairGate, seed: &mut Seed, client: &mut Client) {
    seed_frame(seed, client, false);
    set_duel_tile(client, DUEL_PEN);
    seed_frame(seed, client, false);
    set_duel_tile(client, DUEL_LOBBY);
    seed_frame(seed, client, false);
    seed_frame(seed, client, false);
    set_duel_tile(client, DUEL_HOLD);
    seed_frame(seed, client, false);
    seed_frame(seed, client, false);
    gate.observe(1, duel_tile(DUEL_HOLD));
    gate.mark_parked(1);
}

/// `play_slots` runs `memory::client_frame` (this tick) then `slot_frame`
/// (the frozen card). `ScenarioRunner` only `advance_step()`s when the
/// completed-duel Await holds, so the parking send is not applied on that
/// same tick: the already-fought slot is still in the challenge lobby when
/// the card's `challengeTargets()` would run. Pair 1 must not be a lobby
/// candidate then — it stays outside until this pair is parked at the hold.
#[test]
fn already_fought_pair_is_not_a_lobby_candidate_on_the_completed_duel_advance_frame() {
    let gate = DuelPairGate::new(4);
    for slot in 0..4 {
        gate.mark_holding(slot);
        gate.observe(slot, duel_tile(DUEL_HOLD));
    }

    let mut seed = duel_slot0_after_start(&gate);
    let mut client = duel_client_at(DUEL_LOBBY);

    seed_frame(&mut seed, &mut client, false);
    assert_eq!(
        seed.runner.status(),
        scenario::RunnerStatus::Running { step: 0, total: 3 },
        "seed falls into the completed-duel watch"
    );

    set_duel_tile(&mut client, DUEL_PEN);
    seed_frame(&mut seed, &mut client, false);
    assert!(
        !gate.admitted(2),
        "pen entry must not admit the next pair while this one can still return to the lobby"
    );

    let out_before = client.out.pos;
    set_duel_tile(&mut client, DUEL_LOBBY);
    seed_frame(&mut seed, &mut client, false);
    assert_eq!(
        seed.runner.status(),
        scenario::RunnerStatus::Running { step: 1, total: 3 },
        "completed-duel advances onto the parking tele"
    );
    assert_eq!(
        client.out.pos, out_before,
        "parking send is not applied on the advance tick"
    );
    assert!(
        !out_contains(&client, &hold_tele_cheat()),
        "the hold tele must not have gone out before slot_frame"
    );
    assert!(
        !gate.admitted(2),
        "a starting pair must not share the lobby with an already-fought slot on the advance frame"
    );

    seed_frame(&mut seed, &mut client, false);
    assert!(
        out_contains(&client, &hold_tele_cheat()),
        "the next tick sends the parking tele"
    );
    assert!(!gate.admitted(2), "in-flight tele is not parked");

    set_duel_tile(&mut client, DUEL_HOLD);
    seed_frame(&mut seed, &mut client, false);
    assert_eq!(
        seed.runner.status(),
        scenario::RunnerStatus::Running { step: 2, total: 3 },
        "arrival at the hold advances onto the keep-parked Repeat"
    );
    assert!(
        !gate.admitted(2),
        "arrival without the Repeat send has not latched parked"
    );

    seed_frame(&mut seed, &mut client, false);
    gate.observe(1, duel_tile(DUEL_HOLD));
    gate.mark_parked(1);
    assert!(
        gate.admitted(2),
        "both members parked at the hold admits the next pair"
    );
}

/// Parking used to be a sticky latch: the frozen card walks a parked slot
/// back toward the arena, and the keep-parked Repeat's re-tele is neither
/// acknowledged nor sent while the scene settles. If it does not apply, the
/// already-fought slot can reach the lobby while a later admitted pair is
/// still negotiating. Nearing the challenge area must be a named breach,
/// seen on the slot's own frame even when the Repeat sends nothing, that
/// refuses the admitted pair's Start permits and every later admission.
/// Landing far from the arena (the Lumbridge spawn, seen live) is not a
/// breach.
#[test]
fn a_parked_fighter_nearing_the_challenge_area_fails_the_fleet_before_a_later_pair_can_meet_it() {
    let gate = DuelPairGate::new(4);
    for slot in 0..4 {
        gate.mark_holding(slot);
        gate.observe(slot, duel_tile(DUEL_HOLD));
    }
    let mut seed = duel_slot0_after_start(&gate);
    let mut client = duel_client_at(DUEL_LOBBY);
    park_duel_slot0(&gate, &mut seed, &mut client);
    assert!(gate.admitted(2) && gate.admitted(3));
    gate.observe(2, duel_tile(DUEL_LOBBY));
    gate.observe(3, duel_tile(DUEL_LOBBY));

    // Pair 1 is admitted and has not entered a pen. The card walks slot 0
    // off the hold, or it lands at the Lumbridge spawn; the Repeat re-teles
    // it either way and neither is near the challenge area.
    const LUMBRIDGE: WorldTile = WorldTile {
        x: 3222,
        z: 3218,
        level: 0,
    };
    let walked = WorldTile {
        x: DUEL_HOLD.x + 22,
        z: DUEL_HOLD.z + 22,
        level: 0,
    };
    for tile in [walked, LUMBRIDGE] {
        set_duel_tile(&mut client, tile);
        let out_before = client.out.pos;
        seed_frame(&mut seed, &mut client, false);
        let sent = &client.out.data()[out_before..client.out.pos];
        assert!(
            sent.windows(hold_tele_cheat().len())
                .any(|window| window == hold_tele_cheat().as_bytes()),
            "the Repeat corrects ({}, {})",
            tile.x,
            tile.z
        );
        assert_eq!(gate.failure(), None, "({}, {}) is clear", tile.x, tile.z);
        assert!(gate.admitted(2), "pair 1 stays admitted");
    }

    // That tele does not apply. A scene load arms the settle gate, so the
    // Repeat sends nothing while the card walks on toward the arena.
    seed.runner.set_scene_settle(Duration::from_secs(3600));
    client.scene_state = 1;
    seed_frame(&mut seed, &mut client, false);
    assert!(
        duel_zone_steps(DUEL_NEAR_ZONE.x, DUEL_NEAR_ZONE.z) > 0,
        "still outside the challenge area"
    );
    set_duel_tile(&mut client, DUEL_NEAR_ZONE);
    let out_before = client.out.pos;
    seed_frame(&mut seed, &mut client, false);
    assert_eq!(
        client.out.pos, out_before,
        "the settle-gated Repeat sent no correction"
    );
    assert_slot0_breach(gate.poll_start(2));
    assert_slot0_breach(gate.poll_start(3));
    assert!(
        !gate.admitted(2),
        "an admitted pair is withdrawn by the breach"
    );

    set_duel_tile(&mut client, DUEL_HOLD);
    seed_frame(&mut seed, &mut client, false);
    gate.observe(1, duel_tile(DUEL_HOLD));
    assert_slot0_breach(gate.poll_start(2));
}
