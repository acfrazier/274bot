use super::*;
use crate::interact::InteractReq;
use crate::native::request::NativeKind;
use api::script_contract::{AbortReason, EmissionClass, Release, MAX_ENCODED_GAMEPLAY};
use api::selected::RunKey;
use std::hint::black_box;

use crate::t_track_bench_support as measure;

fn run() -> RunKey {
    RunKey {
        slot: 1,
        run: 7,
        session: 2,
    }
}

fn id(raw: u64) -> RequestId {
    RequestId::isolate(raw).unwrap()
}

fn start(seat: &mut GameplaySeat<u32>, raw: u64, parent: Option<RequestId>, kind: NativeKind) {
    let stamp = RequestStamp::new(id(raw), parent, None, ExecutionId::first(run())).unwrap();
    assert_eq!(seat.start(stamp, kind, false).unwrap(), Admission::Admitted);
}

fn owned_cycle(seat: &mut GameplaySeat<u32>, output: &mut Vec<u32>) {
    for value in 0..MAX_ENCODED_GAMEPLAY {
        seat.push(
            value as u32,
            EmissionClass::Gameplay,
            EmissionSource::Owner(id(2)),
            None,
        )
        .unwrap();
    }
    seat.take();
    seat.dispatch_into(output);
    assert_eq!(output.len(), MAX_ENCODED_GAMEPLAY);
    assert_eq!(output[0], 0);
    assert_eq!(
        output[MAX_ENCODED_GAMEPLAY - 1],
        (MAX_ENCODED_GAMEPLAY - 1) as u32
    );
    black_box(&output);
    output.clear();
}

fn slot_cycle(slot: &mut SlotScript, seeded: bool) {
    for value in 0..MAX_ENCODED_GAMEPLAY {
        let req = if value % 3 == 0 {
            InteractReq::WaitEnqueued
        } else {
            InteractReq::WalkTo {
                x: value as i32,
                z: 20,
                level: 0,
            }
        };
        slot.compiled_interacts.push(req);
        slot.compiled_interact_outcome_seqs.push(23);
    }
    slot.capture_compiled_seat_interacts();
    // Mutation mode inserts real wall work at the measured dispatch boundary.
    if seeded {
        let until = Instant::now() + Duration::from_millis(5);
        while Instant::now() < until {
            std::hint::spin_loop();
        }
    }
    slot.dispatch_seat_rows();
    assert_eq!(slot.seat_lifecycle.len(), MAX_ENCODED_GAMEPLAY.div_ceil(3));
    assert_eq!(
        slot.seat_interact_delivery.len(),
        MAX_ENCODED_GAMEPLAY * 2 / 3
    );
    assert!(slot
        .seat_interact_delivery
        .iter()
        .all(|row| row.observed_walk_outcome_seq == 23));
    black_box(&slot.seat_interact_delivery);
    slot.seat_lifecycle.clear();
    slot.seat_interact_delivery.clear();
    assert!(slot.pending_logs.is_empty());
}

fn slot() -> SlotScript {
    let mut slot = SlotScript::new();
    slot.bind_incarnation(1);
    slot.arm_seat(run());
    slot
}

#[test]
fn t_track_activated_dispatch_allocates_nothing() {
    let mut seat = GameplaySeat::new(run());
    start(&mut seat, 1, None, NativeKind::Hunt);
    start(&mut seat, 2, Some(id(1)), NativeKind::BankNearest);
    let mut output = Vec::with_capacity(MAX_ENCODED_GAMEPLAY);
    let mut slot = slot();
    slot_cycle(&mut slot, false);
    let allocations = allocation_counter::measure(|| {
        for _ in 0..1_000 {
            owned_cycle(&mut seat, &mut output);
            slot_cycle(&mut slot, false);
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
#[ignore = "A10 release timing gate; tools/perf/t-track/check.sh supplies T_TRACK_OUT"]
fn t_track_core_microbenchmark() {
    measure::warm_process();
    let mut classes = Vec::new();
    let mut seat = GameplaySeat::new(run());
    start(&mut seat, 1, None, NativeKind::Hunt);
    start(&mut seat, 2, Some(id(1)), NativeKind::BankNearest);
    let mut output = Vec::with_capacity(MAX_ENCODED_GAMEPLAY + 1);
    classes.push(measure::measure("seat/owned-batch", true, || {
        owned_cycle(&mut seat, &mut output)
    }));

    let mut filtered = GameplaySeat::new(run());
    start(&mut filtered, 1, None, NativeKind::Gather);
    classes.push(measure::measure(
        "seat/foreground-filter-release",
        true,
        || {
            let before = filtered.dropped();
            for value in 0..MAX_ENCODED_GAMEPLAY {
                filtered
                    .push(
                        value as u32,
                        EmissionClass::Gameplay,
                        EmissionSource::Root,
                        None,
                    )
                    .unwrap();
            }
            filtered
                .push(
                    u32::MAX,
                    EmissionClass::Release,
                    EmissionSource::Owner(id(1)),
                    Some(Release::GatherStop),
                )
                .unwrap();
            filtered.take();
            filtered.dispatch_into(&mut output);
            assert_eq!(output.as_slice(), &[u32::MAX]);
            assert_eq!(filtered.dropped() - before, MAX_ENCODED_GAMEPLAY as u64);
            output.clear();
        },
    ));

    let mut revoked = GameplaySeat::new(run());
    let mut next = 0;
    classes.push(measure::measure(
        "seat/admit-revoke-taken-batch",
        true,
        || {
            next += 1;
            start(&mut revoked, next, None, NativeKind::BankNearest);
            for value in 0..MAX_ENCODED_GAMEPLAY {
                revoked
                    .push(
                        value as u32,
                        EmissionClass::Gameplay,
                        EmissionSource::Owner(id(next)),
                        None,
                    )
                    .unwrap();
            }
            revoked.take();
            revoked.revoke(id(next), AbortReason::Superseded).unwrap();
            revoked.dispatch_into(&mut output);
            assert!(output.is_empty());
            revoked.watermark(revoked.result_seq());
        },
    ));

    let seeded =
        std::env::var("T_TRACK_SEED_SLOW_CLASS").is_ok_and(|class| class == "slot/mixed-dispatch");
    let mut slot = slot();
    let mut cycles = 0_usize;
    let batch = measure::batch_size("slot/mixed-dispatch");
    classes.push(measure::measure("slot/mixed-dispatch", true, || {
        cycles += 1;
        slot_cycle(&mut slot, seeded && cycles.is_multiple_of(batch))
    }));
    measure::write_report(classes);
}
