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

A repeat identifies the product and engine separately, including host, physical-host, process, cgroup, revision, network path, and active-account census. The checker verifies the two-CPU/4-GiB reference visibility, cgroup ancestor controls and their effective values, CPU saturation, memory-limit enforcement, product-process attribution, and separation of the engine from the product host and cgroup. Storage receipts must identify the physical slow-HDD reference path and attribute conditioned file roots and read activity to the product process. `LX-CG38-v1` remains experiment-only and cannot qualify as the reference.

Working repeats use `W` observations for each measured account. The checker requires a complete named tick record, one-to-one emission/receive mapping, in-order consumption, a post-close settlement emission, and all ten account traces. It scores only the configured Guard IDs and `Player.inOperableDistance` range evidence, the pinned `afk_event` handler, and the content attempt-message witness. Due pick attempts accept one content message at the current or next tick. Bank progress is counted only for a changed interface state or food count moving toward 22; the only inventory exception is recorded food at or below three or a same-tick engine refusal. Movement requires a changed tile with the frozen target unchanged unless a pinned content transport wait decreases. Tick lag of two or more fails; each half needs at least 49 engine emissions; support ticks are `floor((T-U)/12)` per bot per half. A complete gameplay violation is `FAIL`; incomplete named evidence is `INVALID`; fewer than 49 emissions is `INVALID_ENGINE_PACING`.

Idle repeats require readiness (`connected`, `ready`, and `run_state` equal to `Running`) on every tick, one tick sequence and closing-settlement record per account, and the same ordering, consumption-lag, and 49-emission-per-half rules. A complete readiness, ordering, or consumption violation is `FAIL`; missing named evidence is `INVALID`; fewer than 49 emissions is `INVALID_ENGINE_PACING`. Idle repeats do not require pickpocket attempts.

## Readiness consumers

The readiness command emits rows for `PT1b`, `PT2`, `PT3`, `PT6`, `PT8a`, `PT8b`, and `PT9`. Every row names missing artifacts when blocked. `READY`, `DORMANT`, and `BLOCKED_MEASUREMENT` are distinct: no missing reference or prerequisite is silently upgraded to ready.

## Tests

Run the isolated Python suite with:

```sh
python3 -m unittest discover -s tools/perf-budget/tests -v
```
