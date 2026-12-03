use super::*;
use crate::admission::{Admission, RiskInput};
use crate::walk_permissions::DangerLevel;
use api::identity::Deadline;
use api::named_banks::NamedBank;
use api::work::{SharedCancellation, SliceBudget, SystemClock};
use nav_planner::zones::ZoneExempt;
use script::combat::risk::{UnknownWhy, Verdict};
use script::native::{WalkOptions, WalkPermissions, WalkRefusal};
use std::num::NonZeroU32;

fn tile(x: i32, z: i32) -> WorldTile {
    WorldTile { x, z, level: 0 }
}

fn pack() -> Option<Arc<NavWorld>> {
    if !api::test_support::game_data_available() {
        return None;
    }
    let path = api::test_support::local_asset_path("BOT_NAV_PACK", "", "revision 289 nav pack")?;
    let world = Arc::new(NavWorld::load_pack(&path).expect("load revision 289 nav pack"));
    let (tables, _) = crate::admission::condition_tables(&world).expect("selected combat tables");
    world
        .bind_named_bank_facts(tables.selected())
        .expect("bind named banks");
    Some(world)
}

fn risk_input(from: WorldTile, food: u8) -> RiskInput {
    let mut input = RiskInput::default();
    input.pos = from;
    input.combat = Some(36);
    input.hp = 40;
    input.hp_max = 40;
    input.defence = 1;
    input.prayer = 1;
    input.prayer_base = 1;
    input.poison = api::condition::PoisonState::Clear;
    input.free_slots = 27 - food; // One unstackable uncut sapphire stays in the pack.
    if food != 0 {
        input.food_ids[0] = 379;
        input.food_counts[0] = food;
        input.food_len = 1;
    }
    input.set_map_members(true);
    input.set_missing_facts(false);
    input.set_unattributed(false);
    input.set_input_locked(false);
    input.set_overflow(false);
    input
}

fn pick(
    world: &Arc<NavWorld>,
    banks: Vec<NamedBank>,
    risk: RiskInput,
    globals: crate::WalkGlobals,
    card: WalkPermissions,
    net: bool,
) -> (BankPickOutcome, f64) {
    let from = risk.pos;
    let (_slot, action) = harness::native_pick_action(banks, from, None, false);
    let authority = action.authority();
    let script::native::HostEffect::BankPick(native) = action.effect else {
        panic!("native Select did not queue a bank pick");
    };
    let decision = globals
        .danger_level()
        .decide_with_net(card, native.options, false, net);
    // With net held, resolve the callback-scoped card through the production
    // permission path. The strict-enforcement row models the later net state.
    let navs = Arc::new(crate::SharedMutex::new(HashMap::from([(
        "alice".into(),
        super::super::NavBot {
            walk_globals: Some(Arc::new(crate::SharedMutex::new(globals))),
            ..Default::default()
        },
    )])));
    let (mut opts, current) = crate::walk_permissions::native_admission(
        &navs,
        "alice",
        WalkOptions::default(),
        Some(card),
        false,
    );
    if !net {
        assert_eq!(current, decision);
    }
    opts.zones = decision.zones();
    let mut inv = HashMap::from([(1623, 1)]);
    if risk.food_len != 0 {
        inv.insert(379, i32::from(risk.food_counts[0]));
    }
    let state = Arc::new(WorldState {
        combat_level: risk.combat.map(i32::from),
        map_members: true,
        inv,
        worn: [1331].into_iter().collect(),
        inventory_ready: true,
        equipment_ready: true,
        ..WorldState::empty()
    });
    let candidates = bank_candidates(
        world,
        &native.facts,
        from,
        &state,
        native.preferences,
        None,
        Some(&native),
    );
    let evidence = EvidenceStamp {
        run: authority.run(),
        tick: 1,
        sequence: 1,
    };
    let request_id = authority.request_id().get();
    let job = BankPickJob {
        generation: 1,
        request: make_bank_pick_request(
            request_id,
            nav_planner::producer::lease(world).unwrap(),
            native.facts,
            PickFrame { from, opts, state },
            candidates,
            BankPickOrigin {
                walk_generation: None,
                native: Some(NativePickContext {
                    authority,
                    evidence,
                    allow_air_fallback: false,
                    return_to: None,
                    prereq_allow: Default::default(),
                    admission: Admission::from_decision(
                        decision,
                        Default::default(),
                        risk,
                        1,
                        false,
                    ),
                    world: Arc::clone(world),
                }),
                allow_mage_wilderness: false,
            },
        ),
        deadline: None,
    };
    let started = Instant::now();
    let (input, preflights) = job
        .request
        .work_input(1, false, "alice")
        .expect("bounded pick");
    let mut worker = CooperativeBankPickJob::new(job.clone(), input, preflights);
    let cancellation = SharedCancellation::new();
    let result = (0..100_000)
        .find_map(|_| {
            let mut ctx = StepContext::new(
                &SystemClock,
                SliceBudget::new(
                    NonZeroU32::new(64).unwrap(),
                    Deadline::after(Instant::now(), Duration::from_millis(10)),
                ),
                &cancellation,
            );
            match worker.step(&mut ctx) {
                StepOutcome::Completed(result) => Some(result),
                StepOutcome::Yielded => None,
                StepOutcome::Failed(never) => match never {},
            }
        })
        .expect("bank worker did not complete within its slice bound");
    eprintln!("bank_pick from={from:?} food={} decision={decision:?} search_and_assess_us={} assessment_poll_us={}", risk.food_counts[0], started.elapsed().as_micros(), worker.assessment_elapsed.as_micros());
    let scope = _slot.work_scope().unwrap();
    let Some(HostPickReceipt::Bank(_, receipt)) = job.pending_inline(scope, result).pick_receipt
    else {
        panic!("missing correlated bank pick receipt");
    };
    (receipt.outcome, worker.best_cost)
}

#[test]
fn bank_pick_strict_success_is_assessed() {
    let Some(world) = pack() else { return };
    let from = tile(2725, 3498);
    let banks: Vec<_> = world
        .named_bank_facts()
        .unwrap()
        .banks()
        .iter()
        .copied()
        .filter(|bank| bank.name == "Seers")
        .collect();
    assert_eq!(banks.len(), 1);
    let globals = crate::WalkGlobals::fail_closed();
    let input = risk_input(from, 0);
    assert_eq!(globals.danger_level(), DangerLevel::Never);
    let (outcome, _) = pick(
        &world,
        banks.clone(),
        input,
        globals,
        WalkPermissions::default(),
        true,
    );
    let BankPickOutcome::Selected(selected) = outcome else {
        panic!("expected a strict Seers pick: {outcome:?}")
    };
    let assessment = selected.assessment.expect("strict First must be assessed");
    assert!(assessment.plan.complete && assessment.crossings.is_empty());
    assert_eq!(assessment.verdict, Verdict::Survivable);

    // Strict search can also return the same route from a grid-only pack.
    // With no danger geometry, it cannot certify that route as safe.
    let mut world = Arc::into_inner(world).expect("the test owns its pack");
    world.graph.zones = None;
    let world = Arc::new(world);
    let (outcome, _) = pick(
        &world,
        banks,
        input,
        globals,
        WalkPermissions::default(),
        true,
    );
    let BankPickOutcome::Refused {
        denial,
        assessment: Some(assessment),
    } = outcome
    else {
        panic!("an uncertified strict route is not a NoCandidate: {outcome:?}")
    };
    assert_eq!(
        assessment.verdict,
        Verdict::Unknown(UnknownWhy::NavIdentity)
    );
    assert_eq!(denial.reason, WalkRefusal::Unknown(UnknownWhy::NavIdentity));
    assert_eq!(denial.detail.as_deref(), Some(assessment.reason.as_ref()));
}

#[test]
fn bank_pick_card_request_selects_seers_from_rock_crab_field() {
    let Some(world) = pack() else { return };
    let from = tile(2712, 3707);
    let globals = crate::WalkGlobals::fail_closed();
    let card = WalkPermissions {
        allow_danger_zones: true,
        ..Default::default()
    };
    let banks: Vec<_> = world
        .named_bank_facts()
        .unwrap()
        .banks()
        .iter()
        .copied()
        .filter(|bank| {
            bank.routable
                && bank.eligible(
                    |skill| Some(if [0, 2, 3].contains(&skill) { 40 } else { 1 }),
                    |_| false,
                    BankPreferences::default(),
                )
        })
        .collect();
    let (held, _) = pick(
        &world,
        banks.clone(),
        risk_input(from, 0),
        globals,
        WalkPermissions::default(),
        false,
    );
    assert!(
        matches!(held, BankPickOutcome::NoCandidate { .. }),
        "held route: {held:?}"
    );
    assert_eq!(
        globals
            .danger_level()
            .decide_with_net(card, WalkOptions::default(), false, false)
            .zones(),
        ZoneExempt::all()
    );
    let mut minimum = None;
    for food in 0..=1 {
        let (outcome, ticks) = pick(
            &world,
            banks.clone(),
            risk_input(from, food),
            globals,
            card,
            false,
        );
        let BankPickOutcome::Selected(selected) = outcome else {
            panic!("requested Q1 at {food} Lobster: {outcome:?}")
        };
        assert_eq!(banks[usize::from(selected.bank_index)].name, "Seers");
        assert_eq!(selected.access_tile, tile(2724, 3493));
        assert_eq!(ticks, 147.0);
        let assessment = selected.assessment.expect("Q1 risk evidence");
        assert!(assessment.plan.complete);
        assert_eq!(
            assessment.verdict,
            Verdict::Survivable,
            "{}",
            assessment.reason
        );
        assert_eq!(assessment.poison.pulse, 0);
        assert_eq!(assessment.input.free_slots, 27 - food);
        assert!(
            assessment.reason.contains("Black unicorn"),
            "{}",
            assessment.reason
        );
        eprintln!(
            "Q1 Seers food={food} run_ticks={ticks} verdict={:?} pulse={}: {}",
            assessment.verdict, assessment.poison.pulse, assessment.reason
        );
        minimum.get_or_insert(food);
    }
    assert_eq!(
        minimum.map(|count| count.max(1)),
        Some(scenario::ROCK_CRAB_BANK_CONTENT_FOOD as u8)
    );

    // One card request grants the same route, but not the global override.
    let mut unsafe_input = risk_input(from, 0);
    unsafe_input.hp = 1;
    let (outcome, _) = pick(&world, banks.clone(), unsafe_input, globals, card, false);
    let BankPickOutcome::Refused {
        denial,
        assessment: Some(assessment),
    } = outcome
    else {
        panic!("the unsafe Q1 crossing was not refused: {outcome:?}")
    };
    assert_eq!(assessment.verdict, Verdict::Unsurvivable);
    assert_eq!(denial.reason, WalkRefusal::Unsurvivable);
    assert_eq!(denial.detail.as_deref(), Some(assessment.reason.as_ref()));

    let overridden = crate::WalkGlobals {
        allow_danger_zones: true,
        ..globals
    };
    let (outcome, _) = pick(&world, banks, unsafe_input, overridden, card, false);
    let BankPickOutcome::Selected(selected) = outcome else {
        panic!("Always did not admit the same Q1 crossing: {outcome:?}")
    };
    assert_eq!(selected.assessment.unwrap().verdict, Verdict::Unsurvivable);
}
