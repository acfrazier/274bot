use super::*;
use std::hint::black_box;

use crate::t_track_bench_support as measure;

fn bounds() -> AdmissionBounds {
    AdmissionBounds::new(
        NonZeroUsize::new(MAX_WORK_JOBS).unwrap(),
        NonZeroUsize::new(MAX_WORK_BYTES).unwrap(),
        NonZeroU32::new(MAX_OPERATION_HANDLES).unwrap(),
    )
}

fn grant_release(ledger: &mut CapacityLedger) {
    let charge = black_box(WorkCharge::new(32, 64, 16, 1));
    black_box(&mut *ledger)
        .reserve(bounds(), charge, WorkByteAdmission::Bounded)
        .unwrap();
    assert_eq!(ledger.snapshot().jobs(), 1);
    assert_eq!(ledger.snapshot().handles(), 1);
    black_box(&mut *ledger).release(charge, WorkByteAdmission::Bounded);
    assert_eq!(ledger.snapshot(), WorkCapacity::new(0, 0, 0));
}

#[test]
fn t_track_capacity_grant_release_allocates_nothing() {
    let mut ledger = CapacityLedger::default();
    let measured = allocation_counter::measure(|| {
        for _ in 0..1_000 {
            grant_release(&mut ledger);
        }
    });
    assert_eq!(measured.count_total, 0);
}

#[test]
#[ignore = "A10 release timing gate; tools/perf/t-track/check.sh supplies T_TRACK_OUT"]
fn t_track_admission_microbenchmark() {
    measure::warm_process();
    let mut classes = Vec::new();
    let mut ledger = CapacityLedger::default();
    classes.push(measure::measure("admission/grant-release", true, || {
        grant_release(&mut ledger)
    }));
    let empty = WorkCharge::new(0, 0, 0, 0);
    for _ in 0..MAX_WORK_JOBS {
        ledger
            .reserve(bounds(), empty, WorkByteAdmission::Bounded)
            .unwrap();
    }
    classes.push(measure::measure("admission/jobs-saturated", true, || {
        assert_eq!(
            black_box(&mut ledger).reserve(bounds(), black_box(empty), WorkByteAdmission::Bounded),
            Err(SubmissionRefusal::Full)
        );
        assert_eq!(ledger.snapshot().jobs(), MAX_WORK_JOBS);
    }));
    for _ in 0..MAX_WORK_JOBS {
        ledger.release(empty, WorkByteAdmission::Bounded);
    }
    let all_bytes = WorkCharge::new(MAX_WORK_BYTES - PROGRESS_BYTES_PER_JOB, 0, 0, 0);
    ledger
        .reserve(bounds(), all_bytes, WorkByteAdmission::Bounded)
        .unwrap();
    classes.push(measure::measure("admission/bytes-saturated", true, || {
        assert_eq!(
            black_box(&mut ledger).reserve(bounds(), black_box(empty), WorkByteAdmission::Bounded),
            Err(SubmissionRefusal::Full)
        );
        assert_eq!(ledger.snapshot().bytes(), MAX_WORK_BYTES);
    }));
    ledger.release(all_bytes, WorkByteAdmission::Bounded);
    let all_handles = WorkCharge::new(0, 0, 0, MAX_OPERATION_HANDLES);
    ledger
        .reserve(bounds(), all_handles, WorkByteAdmission::Bounded)
        .unwrap();
    classes.push(measure::measure(
        "admission/handles-saturated",
        true,
        || {
            assert_eq!(
                black_box(&mut ledger).reserve(
                    bounds(),
                    black_box(WorkCharge::new(0, 0, 0, 1)),
                    WorkByteAdmission::Bounded
                ),
                Err(SubmissionRefusal::Full)
            );
            assert_eq!(ledger.snapshot().handles(), MAX_OPERATION_HANDLES);
        },
    ));
    ledger.release(all_handles, WorkByteAdmission::Bounded);
    assert_eq!(ledger.snapshot(), WorkCapacity::new(0, 0, 0));
    measure::write_report(classes);
}
