# Live path map

Maps changed product paths to the live cells that exercise them. A live path
changes bot actions in the game or what the operator sees. `map.toml` is the
single source of truth for which cells exist, what they run and which paths they
cover; this README does not repeat it.

| File | Role |
|---|---|
| `map.toml` | `[live]` and `[not_live]` path globs, plus `[[cover]]` rows that bind path globs to cells. |
| `live_map.py` | Lists cells, plans the cells a diff or path list needs, validates the map, runs the self-test. `live_map.py run ...` hands off to `run_cells.py`. |
| `run_cells.py` | Runs selected cells with per-cell evidence, cache, prefix and engine environment. |
| `upstream-cases.json` | Pinned adopted upstream E2E case manifest. Machine-maintained; do not edit by hand. |
| `live_map_lib/`, `run_cells_lib/` | Implementation and `selftest_*.py` unit tests of the two tools. |

Run everything from the repository root.

## Plan: which cells cover a change

```sh
python3 -B tools/live-map/live_map.py --diff BASE..HEAD
python3 -B tools/live-map/live_map.py --paths crates/script/src/clue/talk.rs --json
python3 -B tools/live-map/live_map.py --list e2e.            # filter by name; --verbose adds commands
```

The plan lists each covering cell with its exact command, then uncovered live
paths and unclassified paths. Run every listed cell once on the changed code.
Exit codes: `0` no gaps, `1` a live path has no cell or a path is unclassified,
`2` invalid input or Git diff. Never widen a `[live]` glob to hide an uncovered
path; add a `[[cover]]` row instead.

Path classification, in order:

1. An exact `.rs` file under `tests/` named in a `[[cover]]` row is live.
2. A path matching `[not_live]` (and not `[not_live].exceptions`) is ignored.
3. A path matching a `[[cover]]` row or `[live]` is live and needs a cell.
4. Anything else is unclassified.

Globs match whole path components; `**` spans directories.

## Validate the map

```sh
python3 -B tools/live-map/live_map.py --self-test   # unit tests of live_map.py
python3 -B tools/live-map/run_cells.py --self-test  # unit tests of the runner
python3 -B tools/live-map/live_map.py --check-map   # map.toml against the repo files
python3 -B tools/live-map/live_map.py --verify-cells [FILTER]   # needs ISOHOME
```

`--check-map` fails when a glob in `[live]`, `[not_live]`, `[not_live].exceptions`
or any `[[cover]]` row matches no tracked or untracked-unignored file, or when a
cell's `-p PKG --test NAME` has no `tests/NAME.rs` (or `tests/NAME/main.rs`, or a
`[[test]]` path) in that package. `validate_map(raw, repo_root)` applies the same
glob check; plain `load_map()` skips it so synthetic fixture maps stay valid.

`--verify-cells` runs `cargo test ... -- --list` per unique cell selector (set
`ISOHOME` in `lab.env` first) and fails on an error or an empty list. It proves
the test exists, not that the live cell passes.

## Cell format

Each entry in a `[[cover]]` row's `cells` is `name|command` or
`name|command|selector`. The selector is derived from a `cargo test` command
(minus `--nocapture` and `--test-threads`); a `cargo run` command or shell
wrapper needs an explicit third field. Names match `[A-Za-z0-9_.:-]+`, and one
name must always carry the same command.

A cell must be a real live run, or `live_map.py` refuses to load the map:

- its command sets `LIVE=1` and drives a real engine, or
- it runs `cargo run --bin panel-harness|tui-harness|panel-play|tui-play`.

Names ending in `-headless` and commands that unset `LIVE` are rejected.
Offline proofs (allocation, ABI, thinness, schemas) belong to
`cargo run --locked -p xtask -- ci`; list their paths under `[not_live]`.

## Add or update a `[[cover]]` entry

1. Write the test as `#[ignore]`d, gated on `LIVE=1`, in the owning crate.
2. Copy a neighbouring cell with the same engine (Engine A `44594/1080`,
   Engine Q `44694/1180`, Engine L `47594/3080`) and change only the name,
   `--test` target and `--exact` function. Keep `${VAR:?}` placeholders; never
   put credentials, home paths or lab hostnames in the map.
3. Add or extend a `[[cover]]` row. List every source file or directory glob
   (`crates/foo/src/bar/**`) whose behaviour the cell proves, plus the test file.
4. Remove globs for files you delete or move in the same commit.
5. Run `--check-map`, `--self-test`, and
   `--paths <a changed file> <the test file>`; expect exit `0`.

`map.toml` has real rows to copy, for example the `host.quester-v2-*` cells for
`crates/script/src/quester_v2/**`.

## Run cells

`live_map.py run` forwards to `run_cells.py`, which executes the command from
`map.toml` through `bash -lc` at the repository root. It refuses a clone with
uncommitted tracked changes and never stops on a failing cell. Cells read lab
variables from `lab.env` (`ISOHOME`, `ENGINE_*_DIR`, `NAV_PACK_289`,
`CATALOG_ROOT`, ...); the runner refuses to start and names any that are missing.

```sh
python3 -B tools/live-map/live_map.py run --cells host.luau-walk,host.luau-bank-ops \
  --prefix lcr --evidence /path/to/evidence
python3 -B tools/live-map/live_map.py run --suite e2e. --jobs 4 --evidence /path/to/evidence
python3 -B tools/live-map/live_map.py run --diff BASE..HEAD --evidence /path/to/evidence --dry-run
```

| Option | Meaning |
|---|---|
| `--cells A,B` / `--suite P1,P2` / `--diff BASE..HEAD` | Select by id, name prefix or planned diff (exactly one). |
| `--evidence DIR` | Required; receives per-cell logs, receipts, cache and `summary.txt`. |
| `--prefix`, `--partner-prefix` | 1 to 4 character account name prefixes (auto-generated if omitted); two-account cells need the partner prefix or `BOT_LIVE_PARTNER_NAME_PREFIX`. |
| `--passes N`, `--jobs N` | Passes per cell (default 1); concurrent independent cells (default 1). |
| `--engine-game-port`, `--engine-http-port`, `--quest-game-port`, `--quest-http-port` | Endpoint overrides for ordinary and Engine Q cells. |
| `--catalog-root`, `--unpack-source` | Required when a selected cell uses `${CATALOG_ROOT}` or `${PANEL_LIVE_HOME}`. |
| `--dry-run` | Print each resolved command and environment as JSON without running. |

Behaviour the runner owns, not the map:

- It sets `BOT_LIVE_NAME_PREFIX`, `BOT_NAV_BUILD=skip`, the selected
  `WORLD_GAME_PORT`/`WORLD_HTTP_PORT`, and a per-pass `LIVE_EVIDENCE_DIR`,
  `BOT_CACHE_DIR` (a copy of the cache seed) and `ISOHOME_DIR`.
- It binds `WORLD_ENGINE_DIR=${WORLD_ENGINE_DIR:?}` cells to `ENGINE_A_DIR`,
  `ENGINE_Q_DIR`, `ENGINE_B_DIR` or `ENGINE_L_DIR` by port pair, and refuses a
  missing, invalid or ambiguous directory. Relocated engines set
  `ENGINE_<name>_GAME_PORT`, `_HTTP_PORT` and `_DIR` together.
- Quest cells use Engine Q (`44694/1180`). The runner leaves `QUESTER_TICK_MS`
  unset, refuses a command that sets it, and never sends `::speed`.
- With `--jobs N` each cell gets its own prefix; cells with fixed prefixes
  (`gr25`, `npr2`, `gsh`), upstream and multi-account cells run alone.
- Each pass writes `passN/cell.log` and `passN/receipt.txt`; the run prints a
  table and writes `summary.txt`. A non-zero exit means a cell failed.

## Upstream E2E cases

`upstream-cases.json` pins the upstream `pin` and `abi_pin` and lists each case's
id, test path, family, deadline, gate class, eligibility, reason, family path
globs and `sha256`. A diff selects cases this way: a matching case `path` picks
that case; a matching `family_paths` glob picks the family's adopted cases;
shared ABI, Load runtime or harness paths (`UPSTREAM_SHARED_PATH_GLOBS` in
`live_map_lib/constants.py`) and any change to the manifest pick every adopted
case. Selected cases run through the single `host.upstream-e2e-adopted` cell:

```sh
UEP_UPSTREAM=/path/to/frozen/upstream python3 -B tools/live-map/live_map.py run \
  --diff BASE..HEAD --prefix uep --evidence /path/to/evidence
UEP_CASES=case-one,case-two ... --cells host.upstream-e2e-adopted   # explicit subset
```

The runner gives the cell a fresh `UEP_OUTPUT` directory and reads its
`verdict.json`, checking pins, host commit, case metadata and hashes. Gating
`FAIL` and `UNSUPPORTED` results fail the cell. Only `adopted` cases run.
