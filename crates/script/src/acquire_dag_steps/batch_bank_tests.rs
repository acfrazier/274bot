use super::step_fixture::{evidence, planned, request};
use super::*;
use crate::acquire::test_fixture::{fixture_world, IRON_BAR};
use crate::native::with_test_tick;
use crate::slot::compiled::TestOutput;
use crate::CompiledTick;
use api::selected::ClientRevision;
use api::snapshot::GameSnapshot;
use std::time::{Duration, Instant};

const BANK_MAIN_COMPONENT: i32 = 5382;

fn poll_close_phase(
    kind: BatchBankKind,
    ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
) -> (DagBankStep, Option<BatchBankReceipt>) {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(20);
    snapshot.seed_bank_observation(BANK_MAIN_COMPONENT, 1, Some(Vec::new()), Vec::new());
    let mut step = DagBankStep::new(kind, fixture_world().banks);
    step.phase = BankPhase::Close;
    let (request, planned) = (request(), planned());
    let mut output = TestOutput::default();
    let receipt = with_test_tick(
        crate::native::HostFrame::for_test(
            Some((3185, 3436, 0)),
            Some(&snapshot),
            None,
            CompiledTick::default(),
        ),
        (evidence(), ClientRevision::R289),
        (Duration::ZERO, Instant::now()),
        ledger,
        &mut output,
        |tick| step.poll(&request, &planned, tick, OpenGate::Open),
    )
    .expect("close poll");
    (step, receipt)
}

#[test]
fn close_phase_emits_the_close_on_the_tick_it_begins() {
    let mut ledger = None;
    let (step, receipt) = poll_close_phase(
        BatchBankKind::DepositTrip { item_id: IRON_BAR },
        &mut ledger,
    );
    assert!(receipt.is_none(), "the close is still settling");
    assert!(step.close.is_some());
    let queued = ledger
        .as_ref()
        .map_or(0, |ledger| ledger.test_outbox().len());
    assert_eq!(queued, 1, "the new Close wrapper polls once this tick");
}
