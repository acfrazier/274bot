# Performance-track budget evidence

`perf_budget.py` checks versioned headless and headed repeat receipts. It checks evidence; it does not run product workloads or collect a live baseline.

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
| `B-FRAME` | 10 | presenting-callback histogram p95 | 8 ms |
| `B-CPU-HEADED` | 10 | process CPU seconds per wall-second | 2 cores (GPU reference), 1 core (Mac VM) |

Each scalar is calculated from three repeats. RSS and CPU receipts also carry idle CPU as a diagnostic; it is not an additional budget gate. Startup qualification requires the named scene, stable-readiness milestone, and attribution; cold startup additionally requires proved cache eviction and attributed application reads after the storage burst.

## Evidence checks

A repeat identifies product/client/content/pack revisions, generated-facts decision, release profile with empty `rustflags`, and SHA-256 executable hashes in `identity.build`. These fields must match across repeats. It identifies product and engine hosts, physical hosts, processes and cgroups separately. Engine reservation is exactly two CPUs, 4 GiB and zero swap; CPU and peak memory are recorded. A complete start/end account census includes every intervening account change and only the measured accounts. Effective limits have a timestamped before snapshot and nonempty `during` snapshots, each checked against the two-CPU/4-GiB reference and all ancestor limits. Every budget requires device, conditioned file-root and application-read attribution. Only cold startup requires `physical_slow_hdd`, proved eviction and post-burst reads; non-cold rows may identify the SSD overlay. `LX-CG38-v1` remains experiment-only.

Working repeats use `W` observations for every account: complete named ticks, emission/receive correspondence, ordered consumption, and the next-engine-tick `closing_emission`. A settlement attempt discharges only the final in-window deadline and never adds to attempt totals. Guard IDs, `Player.inOperableDistance`, `afk_event`, and the exact content attempt witness remain pinned. Bank/eat exceptions require their actual opening and progress evidence; justified bank walks may start in Guard range. Accepted eats require a new consumption-message sequence and count through both observed eat and action-delay clocks, including the content +3 action-delay extension. Tile progress is checked before transport-wait evidence. `route_replan` records an observed target/collision change, prior target and prior tile; the new route is frozen from that origin, so its first progressing move counts. Optional `pre_window.tick` supplies the preceding boundary; `bank_start` and `accepted_eat` carry active exception evidence without adding timed ticks. Each bot's each half needs at least 49 emissions and `floor((T-U)/12)` attempts; a zero minimum is invalid workload. Per-bot halves remain separate; top-level halves sum all bot counters. Complete violations are `FAIL`, missing evidence is `INVALID`, and insufficient emissions are `INVALID_ENGINE_PACING`.

Idle repeats require `connected` and `ready` throughout, no logout or slot removal, complete per-account tick sequences and closing settlement, and the same ordering, lag and half-emission rules. W1 runs no script: `Idle` or stopped `run_state` is valid. Idle never requires pickpocket attempts. Readiness/order/consumption violations are `FAIL`; missing evidence is `INVALID`.

## Delivered-frame evidence

`$defs.frameObservation` (`274bot-f-observation-v1`) describes the delivered-frame
oracle F. `frame_lanes` contains `F-selected`, then `F-rotating` for `B-FRAME`;
`B-CPU-HEADED` requires only `F-selected`. Each frame lane has a ten-second warmup
and a fixed manifest: window geometry, scale, backend, display, layout, rendering
policy, visibility, source provenance, and a bounded rendered-pixel SHA-256 region.
All ten named bots must be ready. Layout and source identities must match across
repeats; the selected account remains fixed.

For `B-FRAME`, observe each lane for 30 seconds within the repeat's timed phase.
For headed CPU, F-selected and sustained Thiever W must both cover the entire
same 60-second resource interval. W records `window_start_ns`, `window_end_ns` and
`clock_id`; these must equal F's interval and clock. Every source timestamp uses
one host monotonic clock: `production_clock_id`, `camera_clock_id` and
`presentation_clock_id` must equal `clock_id`. Missing provenance/history or
different clocks makes F `INVALID`, never a zero-cost observation.

Each successful swapchain presentation records `presented_ns` and the delivered
source `images`: account, producing client-frame sequence, production timestamp,
accepted camera sequence, yaw, pitch, player position, and rendered-content digest.
Retain exactly the last pre-window delivery per observed account. A new source
sequence and production timestamp count as fresh; presenting an old source does
not. Age uses the latest *delivered* production timestamp, checked at window start,
before and after every presentation, and at window end. The pre-presentation check
ages the old image linearly, even when the replacement is newly produced.

Every fixed half-open one-second bin requires 20 fresh selected images, or two
fresh images for each rotating bot plus 20 panel presentations. Inclusive age and
camera-response limits are 100,000,000 ns selected and 1,000,000,000 ns rotating.
Request a camera change at each positive five-second multiple before window end
(through 25 seconds, or 55 seconds for headed CPU). `requested_ns` is the exact
scheduled timestamp, `window_start_ns + k * 5,000,000,000`, not the time a collector
actually issues or observes the request. `accepted_ns` is the actual monotonic
timestamp of client acceptance. Record both timestamps and the sequence, old/new
yaw, pitch and player position. Alternate `+512`, `-512` yaw modulo 2048, with pitch
and position unchanged by the stimulus.
A matching accepted camera sequence must reach a delivered image within the
lane's response limit, with rendered pixels different from the prior delivered
image. Advancing callbacks, scene requests, old textures, or one-unit nudges cannot
satisfy this witness. Complete observed violations give F `FAIL`.

Both `B-FRAME` and `B-CPU-HEADED` require `refresh` on every required frame lane:
the median interval computed from
compositor/display presentation timestamps spanning the observation, a separate
mode-query interval, their sources, and the matching host clock. Both intervals
must be in `[16,600,000, 16,800,000]` ns inclusive; missing, inconsistent or
out-of-band evidence gives `INVALID_REFRESH` (exit 2), even if F is already
`INVALID`. Callback intervals establish neither number.

For `B-FRAME`, `callbacks` carries 251 ceiling buckets each for `all_callback_ms` and
`presenting_callback_ms`, `nonpresenting_callback_count`, and `callback_gap_max_ns`
(the maximum callback-end-to-next-start gap, from the existing native render-gap
tracker, covering the observation and its boundaries). Difference cumulative
memory-profile snapshots at the observation boundaries: the native
`panel_frame_histogram_ms` supplies `all_callback_ms`, while `presenting_callback_ms`
and `nonpresenting_callback_count` remain separate populations. The presenting
histogram sum must equal actual presentations; its sum plus nonpresenting callbacks
must equal the all-callback population. No presenting samples
or inconsistent counts is `INVALID`. p95 is the smallest ceiling bucket reaching
`ceil(0.95 * presenting_count)`, never diluted by skipped callbacks. The per-repeat
cost is the worse lane's p95; the series reports the three-repeat median.
Any bucket-250 observation across *all* callbacks, or any callback gap >= 5 seconds
(including boundary gaps), exceeds the budget even when the median is small.
The all-callback histogram and FLOOR population are unchanged.

Headed references identify GPU, driver, OS build, backend, display and hypervisor.
The checker requires actual kernel-visible CPU/memory counts: four CPUs/8 GiB for
`REF-GPU-4C8G`, two/8 GiB for `REF-MAC-VM-2C8G`, ten/16 GiB for `REF-MAC`.
Linux retains ancestor/effective cgroup limits and enforcement probes. Mac
snapshots use `platform=macos` and normalized kernel count/memory/pool fields
(`proc_cpuinfo_count` and `nproc` hold equivalent kernel/available CPU observations);
they do not fabricate Linux cgroups or process CPU affinity. Mac `affinity_cpus`
may be omitted or `null`; Linux snapshots require the observed CPU-affinity list
to match the online CPUs. Engine placement, census, build identity and storage
attribution checks still apply. Native Mac headed CPU remains diagnostic.
Headed CPU multiplies the per-bot process CPU rate by fixed N=10, not overlapping
component wall times. Missing/failing W or F makes the budget `INVALID`, preserving
the separate oracle result. Release 0.3.0 remains report-only; FLOOR is independent.

The bounded native timer instrumentation exists only with `memory-profile`.
It tags successful presentation, then records the full callback duration on Drop.
It does not collect client-image, rendered-pixel or display-refresh evidence.
Collectors must supply those independent trace fields before a headed baseline
can qualify. This tool and its synthetic checker tests do not certify a live
headed baseline.

## Readiness consumers

The readiness command emits rows for `PT1b`, `PT2`, `PT3`, `PT6`, `PT8a`, `PT8b`, and `PT9`. Every row names missing artifacts when blocked. `READY`, `DORMANT`, and `BLOCKED_MEASUREMENT` are distinct: no missing reference or prerequisite is silently upgraded to ready.

PT2/PT3 readiness uses only the schema and accounting hooks (PT3 retains its V21-2 prerequisite); router timing/pre-FLOOR remains the consumer's obligation. PT8b needs owner/attach observations and R2d, not R1. Missing PT6 residual-opportunity evidence blocks the decision; only an explicit measured `false` makes it dormant.

The feature-only native sequence profile is not a complete `274bot-w-observation-v1` receipt. Per-account threshold capture and bounded receive/consume samples are receipt inputs; a separate engine observer and three-repeat runner are still required before a live working baseline can qualify.

## Tests

With the Python `jsonschema` package installed, schema tests run full Draft 2020-12
validation, including negative receipt cases. Without it, they assert the exact
required schema structure; the checker tests still run in full.

Run the isolated Python suite with:

```sh
python3 -m unittest discover -s tools/perf-budget/tests -v
```
