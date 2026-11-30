# Shared T-core microbenchmark

Run this lane alone, on a worker otherwise idle, through the site's isolated-HOME runner.
It uses no engine, navigation pack or local game data. Like the local-state
microbenchmark, the entrypoint runs exact ignored lib tests in locked release
builds, without default features, and retains JSON even when a timing band fails.
Before the first measurement round, `collect()` pre-builds each distinct crate in
the entries (`cargo test --locked --release -p <crate> --no-default-features --lib --no-run`)
so compile heat stays out of the first sampled round. Normal script lib tests separately enforce zero allocations across 1,000 activated
seat/slot dispatches and admission permit cycles.

```sh
# Record the comparator once, before changing shared cores. Retain its source
# revision and build/toolchain identity alongside these reports.
bash tools/perf/t-track/check.sh /absolute/baseline.json --record-baseline
# Run the candidate on the same worker, toolchain and measurement configuration.
bash tools/perf/t-track/check.sh /absolute/candidate.json /absolute/baseline.json
# Negative proof: one real slot dispatch boundary per batch does 5 ms extra work.
# This must exit 1, reporting slot/mixed-dispatch as fail, not panic or skip.
bash tools/perf/t-track/check.sh /absolute/seeded.json /absolute/baseline.json --seed-slow-path
python3 -B -m unittest discover -s tools/perf/t-track -p 'test_*.py'
```

The comparator and candidate each have three fresh test-process runs per class.
Each process first does 250 ms of untimed CPU warmup. Each class then runs 32
untimed warm batches, one allocation-counted batch, and 1,000 uncensored wall-time
samples. A sample measures a fixed batch, not a divided per-operation average:

| Class | Operations per sample |
| --- | ---: |
| Each admission class | 1,024 |
| Foreground seat filtering/release | 16 |
| Owned seat; revoke-after-Take; mixed slot; successful service job | 8 |
| Saturated service refusal | 256 |
| Contended service capacity burst | 1 |

These fixed sizes come from the initial per-operation measurements and target
samples above timer resolution. They never adapt to candidate timing. Schema 3
records batch sizes and rejects a different methodology, including the original
single-operation receipts, and records a measured clock quantum per report. JSON
retains every sample beside the report in `<report-stem>.runs/`. p99 uses nearest
rank; p99/max units are ns per whole batch.
Allocation counting and JSON serialization are outside timing. Allocation counts
are per batch on the caller thread; worker/thread creation is outside the zero-allocation
invariants. Successful service admission necessarily allocates and is diagnostic
for allocations, not exempt from timing.

## Gate

For **each** single-thread gating class, the candidate's median of three p99
measurements must not exceed the band `max(baseline p99) + max(baseline p99
spread, clock_quantum_ns)`. The allowance comes from the baseline's own measured
spread across the three runs, with a floor of one observed clock quantum. The
clock quantum is measured from the raw integer nanosecond samples during
collection: per sample list, dominant values (at least 1% of samples, or all
distinct values when fewer than two dominant values) are used to derive
candidate steps; isolated sub-tick rounding pairs (adjacent dominant values one
nanosecond apart) are collapsed into the higher-count member before stepping, so
1 ns residue noise does not collapse the quantum to 1 ns. Genuine consecutive
integer samples (three or more consecutive integers) indicate real 1 ns
resolution and are stepped uncollapsed. The mode step across all candidate steps
is reported, with the step increased by one when the following step occurs at
least a quarter as often (fractional-nanosecond ticks, e.g. 41/42 ns on a
24 MHz counter), falling back to 1 ns when no positive steps exist (all identical
samples). The quantum is recorded in
the report JSON; a baseline with an invalid quantum is rejected. This keeps one
timer-tick jitter from failing a zero-spread baseline while still catching a real
regressed path. Diagnostic-only metrics and classes never fail the gate:

- **max** is diagnostic for every class. A single-sample maximum is dominated by
  interrupts and preemption, and is not a gate.
- **Cross-thread service classes** (`work-service/admit-complete-release`,
  `work-service/contended-capacity`) are diagnostic: they measure condvar wakes
  and barrier/mutex handoffs, i.e. OS scheduling latency, rather than T-core cost.

`seat/*`, `slot/mixed-dispatch`, `admission/*` and
`work-service/saturated-refusal` are the gating classes. They must use an idle
worker; the lane must not run concurrently with other load. Missing classes,
samples, reports, non-release builds, changed platform/methodology, violated
allocation invariants and invalid clock quanta cannot pass. No baseline is
implicitly recorded or widened by a gate run. Keep a failing report; do not repeat
an unchanged candidate until it passes.

The seeded mode is test-harness-only. Between slot capture and the real
`dispatch_seat_rows` call it spins for at least 5 ms on one operation in **every**
batch; the normal timing samples, summarizer and comparison consume that elapsed
work. It never changes samples or band values. `test_check.py` independently checks
the allowance boundaries, the partition, diagnostic-only max/service classes,
clock-quantum measurement, and incomplete-load/wrong-round/invalid-quantum rejection.

## Coverage

- Seat: a session and child capability with a full 141-row owned gameplay batch;
  foreground rejection plus reserved release; admit/revoke after Take with a full
  pinned batch and terminal-credit return.
- Slot: full compiled interaction capture, authority/class routing, seat Take and
  dispatch, lifecycle separation and observed-walk-outcome stamps, with reused
  buffers.
- Admission core: real `CapacityLedger` grant/release plus independent job, byte
  and handle saturation, with exact unchanged capacity assertions.
- Host: shipped `WorkService` submit, worker completion, terminal consumption and
  permit return; all 64 permits retained by terminal custody and allocation-free
  Full refusal; four synchronized competing readers plus the caller, each doing
  32 real shared-service capacity checks per measured contention burst.

The lab CI-parity hook should invoke the candidate command with a retained
baseline on that same worker. Hosted CI runs the ordinary allocation tests but
must not invent timing calibration on a shared hosted runner. A baseline from a
different worker is not comparable even when its OS and architecture match.
