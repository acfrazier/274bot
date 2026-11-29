# Performance-track budget evidence

`perf_budget.py` is a headless checker for versioned repeat receipts. It checks evidence; it does not run product workloads or collect a live baseline.

## Commands

```sh
python3 tools/perf-budget/perf_budget.py aggregate repeat-1.json repeat-2.json repeat-3.json --output series.json
python3 tools/perf-budget/perf_budget.py check series.json [--mode report-only|gate]
python3 tools/perf-budget/perf_budget.py readiness readiness-evidence.json
```

`aggregate` accepts exactly three receipts with repeat indices `1, 2, 3`, one shared configuration, and ordered non-overlapping monotonic intervals. `check` defaults to `report-only`. It emits JSON to stdout and returns `0` for a valid report, `2` for invalid evidence, and `1` only when `gate` mode reports an exceeded budget. Gate mode is unavailable before release `0.3.1`; release `0.3.0` remains report-only. `readiness` emits an independent prerequisite state for each consumer; absent or invalid artifacts remain `BLOCKED_MEASUREMENT`.

`schema-v1.json` defines the versioned repeat, series, result, and readiness-output records. Its `$defs.readinessEvidence` describes readiness input; `$defs.workingObservation` and `$defs.idleObservation` describe the two work-oracle forms, both versioned as `274bot-w-observation-v1`. Unknown extension fields are retained by the schema, while the checker scores only named fields and rejects missing required evidence.

## Budgets

| Budget | Population | Scalar | 0.3.0 report threshold |
| --- | ---: | --- | ---: |
| `B-MEM-IDLE` | 10 | median process RSS per bot | 32 MiB |
| `B-MEM-WORK` | 10 | median process RSS per bot | 64 MiB |
| `B-START-WARM` | 1 | seconds to stable readiness | 5 s |
| `B-START-COLD` | 1 | seconds to stable readiness | 10 s |
| `B-CPU-WORK` | 10 | CPU milliseconds per bot per wall-second | 100 ms |

Each scalar is calculated from three repeats. RSS and CPU receipts also carry idle CPU as a diagnostic; it is not an additional budget gate. Startup qualification requires the named scene, stable-readiness milestone, and attribution; cold startup additionally requires proved cache eviction and attributed application reads after the storage burst.

## Evidence checks

A repeat identifies product/client/content/pack revisions, generated-facts decision, release profile with empty `rustflags`, and SHA-256 executable hashes in `identity.build`. These fields must match across repeats. It identifies product and engine hosts, physical hosts, processes and cgroups separately. Engine reservation is exactly two CPUs, 4 GiB and zero swap; CPU and peak memory are recorded. A complete start/end account census includes every intervening account change and only the measured accounts. Effective limits have a timestamped before snapshot and nonempty `during` snapshots, each checked against the two-CPU/4-GiB reference and all ancestor limits. Every budget requires device, conditioned file-root and application-read attribution. Only cold startup requires `physical_slow_hdd`, proved eviction and post-burst reads; non-cold rows may identify the SSD overlay. `LX-CG38-v1` remains experiment-only.

Working repeats use `W` observations for every account: complete named ticks, emission/receive correspondence, ordered consumption, and the next-engine-tick `closing_emission`. A settlement attempt discharges only the final in-window deadline and never adds to attempt totals. Guard IDs, `Player.inOperableDistance`, `afk_event`, and the exact content attempt witness remain pinned. Bank/eat exceptions require their actual opening and progress evidence; justified bank walks may start in Guard range. Accepted eats require a new consumption-message sequence and count through both observed eat and action-delay clocks, including the content +3 action-delay extension. Tile progress is checked before transport-wait evidence. `route_replan` records an observed target/collision change, prior target and prior tile; the new route is frozen from that origin, so its first progressing move counts. Optional `pre_window.tick` supplies the preceding boundary; `bank_start` and `accepted_eat` carry active exception evidence without adding timed ticks. Each bot's each half needs at least 49 emissions and `floor((T-U)/12)` attempts; a zero minimum is invalid workload. Per-bot halves remain separate; top-level halves sum all bot counters. Complete violations are `FAIL`, missing evidence is `INVALID`, and insufficient emissions are `INVALID_ENGINE_PACING`.

Idle repeats require `connected` and `ready` throughout, no logout or slot removal, complete per-account tick sequences and closing settlement, and the same ordering, lag and half-emission rules. W1 runs no script: `Idle` or stopped `run_state` is valid. Idle never requires pickpocket attempts. Readiness/order/consumption violations are `FAIL`; missing evidence is `INVALID`.

## Readiness consumers

The readiness command emits rows for `PT1b`, `PT2`, `PT3`, `PT6`, `PT8a`, `PT8b`, and `PT9`. Every row names missing artifacts when blocked. `READY`, `DORMANT`, and `BLOCKED_MEASUREMENT` are distinct: no missing reference or prerequisite is silently upgraded to ready.

PT2/PT3 readiness uses only the schema and accounting hooks (PT3 retains its V21-2 prerequisite); router timing/pre-FLOOR remains the consumer's obligation. PT8b needs owner/attach observations and R2d, not R1. Missing PT6 residual-opportunity evidence blocks the decision; only an explicit measured `false` makes it dormant.

The feature-only native sequence profile is not a complete `274bot-w-observation-v1` receipt. Per-account threshold capture and bounded receive/consume samples are receipt inputs; a separate engine observer and three-repeat runner are still required before a live working baseline can qualify.

## Tests

Run the isolated Python suite with:

```sh
python3 -m unittest discover -s tools/perf-budget/tests -v
```
