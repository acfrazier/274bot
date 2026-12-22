use super::*;
use crate::native::{with_test_tick, HostFrame};
use crate::slot::compiled::TestOutput;
use crate::CompiledTick;
use api::quest_progress::EvidenceStamp;
use api::selected::{ClientRevision, RunKey};
use api::snapshot::{GameSnapshot, WorldTile};
use std::time::{Duration, Instant};

const BANK_MAIN_COMPONENT: i32 = 5382;

fn open_bank_snapshot(tick: u32) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(tick);
    snapshot.seed_tile(WorldTile::new(3185, 3436, 0));
    snapshot.seed_bank_observation(BANK_MAIN_COMPONENT, 1, Some(Vec::new()), Vec::new());
    snapshot
}

fn poll_once(
    scan: &mut BankScan,
    snapshot: &GameSnapshot,
    ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
) -> Result<ScanPoll, ActionError> {
    let mut output = TestOutput::default();
    let evidence = EvidenceStamp {
        run: RunKey {
            slot: 1,
            run: 1,
            session: 1,
        },
        tick: 20,
        sequence: 20,
    };
    with_test_tick(
        HostFrame::for_test(
            Some((3185, 3436, 0)),
            Some(snapshot),
            None,
            CompiledTick::default(),
        ),
        (evidence, ClientRevision::R289),
        (Duration::ZERO, Instant::now()),
        ledger,
        &mut output,
        |tick| scan.poll(WalkOptions::default(), tick),
    )
}

#[test]
fn ready_close_emits_the_close_on_the_tick_it_begins() {
    let snapshot = open_bank_snapshot(20);
    let mut ledger = None;
    let mut scan = BankScan::ReadyClose;
    let polled = poll_once(&mut scan, &snapshot, &mut ledger);
    assert!(matches!(polled, Ok(ScanPoll::Working(_))));
    assert!(matches!(scan, BankScan::Close(_)));
    let queued = ledger
        .as_ref()
        .map_or(0, |ledger| ledger.test_outbox().len());
    assert_eq!(queued, 1, "the new Close wrapper polls once this tick");
}

#[test]
fn ready_close_with_the_bank_already_closed_finishes_without_a_handle() {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(20);
    snapshot.seed_bank_observation(-1, 1, None, Vec::new());
    let mut ledger = None;
    let mut scan = BankScan::ReadyClose;
    let polled = poll_once(&mut scan, &snapshot, &mut ledger);
    assert!(matches!(polled, Ok(ScanPoll::Done)));
}
