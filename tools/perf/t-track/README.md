# Shared T-core microbenchmark

Run this lane alone on one lab worker, through the site's isolated-HOME runner.
It uses no engine, navigation pack or local game data. Like the local-state
microbenchmark, the entrypoint runs exact ignored lib tests in locked release
builds, without default features, and retains JSON even when a timing band fails.
Normal script lib tests separately enforce zero allocations across 1,000 activated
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
samples above timer resolution. They never adapt to candidate timing. Schema 2
records batch sizes and rejects a different methodology, including the original
single-operation receipts. JSON retains every sample beside the report in
`<report-stem>.runs/`. p99 uses nearest rank; p99/max units are ns per whole batch.
Allocation counting and JSON serialization are outside timing. Allocation counts
are per batch on the caller thread; worker/thread creation is outside the zero-allocation
invariants. Successful service admission necessarily allocates and is diagnostic
for allocations, not exempt from timing.

## Gate

For **each** class and **each** of p99 and maximum, the band is the maximum of
its three baseline measurements; the candidate's median of three measurements
must not exceed it. This applies the measured-upper-edge FLOOR rule without a
percentage allowance. The max band is the class's hard-ceiling metric; it uses
the same three-run aggregation, not an invented multiple of p99. These are not
the SQL microbenchmark's unrelated 250/500 ms bands. Missing classes, samples,
reports, non-release builds, changed platform/methodology, and violated allocation
invariants cannot pass. No baseline is implicitly recorded or widened by a gate
run. Keep a failing report; do not repeat an unchanged candidate until it passes.

The seeded mode is test-harness-only. Between slot capture and the real
`dispatch_seat_rows` call it spins for at least 5 ms on one operation in **every**
batch; the normal timing samples, summarizer and comparison consume that elapsed
work. It never changes samples or band values. `test_check.py` independently checks
p99 and max boundaries, three-run aggregation and incomplete-load rejection.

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
