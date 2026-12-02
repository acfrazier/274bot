# Live path map

This tool lists the live cells that cover changed product paths. A live path changes bot actions in the game or changes what the operator sees. See `AGENTS.md:142` for the full rule.

Run the tool from the repository root:

```sh
python3 -B tools/live-map/live_map.py --diff BASE..HEAD
```

The tool reads paths with `git diff --name-only` and expands changes to the
`vendor/fr-client-rust` gitlink into paths changed between its old and new
commits. If either commit is missing locally, the tool prints a fetch command
and exits with an error. It lists covering cells and their exact commands.
Run each listed cell once on the changed code. The tool also lists
uncovered live paths and unclassified paths. Exit code 0 means no gaps. Exit
code 1 means a live path has no cell or a path is unclassified. Exit code 2
means the input or Git diff is invalid.
Do not use a broad live glob to hide an uncovered path.

The self-test does not need caller-provided `LIVE_EVIDENCE_DIR` or
`LIVE_MAP_TEST_TMPDIR`. It creates a temporary evidence root and test
directory under the repository, then removes them. The real-submodule test
checks that the test directory is inside the evidence root and outside the
system temporary directory.

```sh
python3 -B tools/live-map/live_map.py --self-test
```


## Engine directory binding

For cells whose commands read `WORLD_ENGINE_DIR` through a shell variable
expansion, the runner binds it to the directory configured for the resolved
game and HTTP ports. It leaves this variable untouched for other cells,
including commands that assign `WORLD_ENGINE_DIR=${ENGINE_A_DIR:?}` or
select their own revision-specific directory. The standard endpoint pairs are:

| Environment variable | Game port | HTTP port |
|---|---|---|
| `ENGINE_A_DIR` | `44594` | `1080` |
| `ENGINE_Q_DIR` | `44694` | `1180` |
| `ENGINE_B_DIR` (explicit) | `45594` | `2080` |
| `ENGINE_L_DIR` | `47594` | `3080` |

Use `--engine-game-port` and `--engine-http-port` to select a different
endpoint for ordinary cells. Quest cells retain their existing Engine Q
selection and explicit port rules. For a relocated or additional endpoint,
configure `ENGINE_<name>_GAME_PORT`, `ENGINE_<name>_HTTP_PORT`, and
`ENGINE_<name>_DIR` together in the caller's environment. A configured
relocated engine can use a standard port pair if the standard engine has
no configured directory or is relocated elsewhere. Two configured engines
on the same active pair are ambiguous.

A non-empty caller `WORLD_ENGINE_DIR` takes precedence. A cell that reads
this variable fails with its name and endpoint if the selected directory
is missing, invalid, or ambiguous. The runner never substitutes another
engine's directory or the generic content-reading `ENGINE_DIR`.

Cells that reference `${ENGINE_B_DIR:?}`, such as `host.npc-hop-engine-b`,
can reuse a configured `ENGINE_A_DIR` when `ENGINE_B_DIR` is unset or empty.
This client-cache fallback does not configure the `45594/2080` endpoint:
binding `WORLD_ENGINE_DIR` for that endpoint requires an explicit caller
`ENGINE_B_DIR` (or a caller `WORLD_ENGINE_DIR` override).

Print one JSON record per selected cell without starting cells or creating
evidence directories:

```sh
env -u WORLD_ENGINE_DIR python3 -B tools/live-map/run_cells.py \
  --repo /path/to/clone --cells host.prereq-manual-denial \
  --prefix base --evidence /path/to/evidence --dry-run
```

## Parallel cell runs

Live-cell runs are serial by default. Pass `--jobs N` to the `run` command to
run independent cells concurrently:

```sh
python3 -B tools/live-map/live_map.py run \
  --repo /path/to/clone --cells host.cell-one,host.cell-two \
  --prefix base --jobs 4 --evidence /path/to/evidence
```

The runner starts quest, multi-account, upstream, and other heavy cells first.
Each independent cell gets a distinct four-character base-36 primary prefix.
Paired cells also get a distinct partner prefix.
The receipt records the prefixes used. `host.grinch-cross-region-return`
requires `gr25`. `host.prereq-phoenix-kitchen` requires `npr2`.
The five gatherer cells require `gsh`:

- `host.gatherer-park-relog`
- `host.gatherer-park-resume`
- `host.gatherer-tool-buy-axe-wear`
- `host.gatherer-tool-buy-harpoon`
- `host.gatherer-tool-buy-no-coins`

The runner reserves all three prefixes and runs each pinned-prefix cell alone.
It also serializes upstream-adopted and measured-interference cells.
Any cell with a literal primary or partner prefix also runs alone.
These rules protect fixed accounts and shared resources.

Before the worker pool starts, the runner performs one `cargo test --no-run`
per distinct crate, feature, and test-target selection.
This avoids making every worker wait on Cargo's shared build lock.
Injected test runners skip this precompile step.
Results and `summary.txt` retain the selected cell order.
Each cell keeps its own passes, logs, receipts, cache, and evidence directory.

## Upstream E2E selection

`tools/live-map/upstream-cases.json` records full `pin` and `abi_pin` values,
and each case's ID, test path, family, capabilities, deadline, gate class,
eligibility, reason, family path globs, and a `sha256` source digest. Excluded
cases need a reason. The native adapter requires pinned source digests.

The diff selector adds the adopted upstream cases beside the existing native
and host cells:

- A matching case `path` selects that case.
- A matching `family_paths` glob selects every adopted case in that family.
- Shared ABI, Load, and adapter-harness paths select all adopted cases.
- A change to `upstream-cases.json`, including either pin, selects all adopted
  cases.
- Native-only changes keep their existing native and host cells. UI changes do
  not use upstream cases as a substitute.

List the selected native cells and upstream cases:

```sh
python3 -B tools/live-map/live_map.py --diff BASE..HEAD
```

Run the selected cases from the pinned source archive. The runner invokes the
single `host.upstream-e2e-adopted` cell once for the selected group. The existing
native and host cells keep the `--passes` setting.

```sh
UEP_UPSTREAM=/path/to/frozen/upstream \
python3 -B tools/live-map/live_map.py run \
  --repo /path/to/clone --diff BASE..HEAD \
  --prefix uep --evidence /path/to/evidence
```

To run one case or an explicit group, set `UEP_CASES` to comma-separated IDs:

```sh
UEP_CASES=case-one,case-two UEP_UPSTREAM=/path/to/frozen/upstream \
python3 -B tools/live-map/live_map.py run \
  --repo /path/to/clone --cells host.upstream-e2e-adopted \
  --prefix uep --evidence /path/to/evidence
```

`run_cells` assigns a fresh `UEP_OUTPUT` directory under the evidence path.
The Bun runner writes `verdict.json`. The Rust test consumes it, and
`run_cells` reads it once after the command. The top level has `pin`, `abi_pin`,
`host_commit`, and `results`. Each flat result repeats case metadata, including
`family_paths`; `eligibility_reason` echoes the manifest reason, and `reason`
contains runtime detail. Its `sha256` is checked against the selected archive
file and any optional manifest digest. A `FAIL` requires a supported
`classification`. The reader checks both pins, the host commit, case metadata,
source hashes, and selected results. It does not read stderr for verdicts. A
missing, malformed, or mismatched sink fails.
Gating `FAIL` and `UNSUPPORTED` results fail the cell. Non-gating results stay
in the summary and do not gate.

Only metadata cases marked `adopted` run. Multi-account, DOM, NPC-spawn,
shared-world mutation, and tick-rate cases remain excluded when their metadata
records those limits. These cases do not replace existing native or UI cells.

The current pin has 37 adopted cases and 53 exclusions from the 90 A/B
candidates. Of the adopted cases, 31 gate and six are observational. Mining
yield, random events, and wall-clock rate assertions do not gate.

The adapter provides one native session per page, account-scoped seeds,
login/logout/relog, settings, one library-start helper, native runner controls,
game-state evaluation, bounded waits, screenshots, and native console/error
observations. Explicit upstream process exits produce structured records before
the process exits. Unsupported page methods fail explicitly. Native host slots
replace browser deployment isolation; no DOM or browser client is simulated.

The simulator preflight checks the configured native game and asset sockets
before an account exists. Account-only fixtures can use `advancestat`.
Polling across a clean target stop waits for the actual native terminal state;
native errors still fail, and a one-shot evaluation never repeats an expression.

## Validate test selectors

Before using a map, list the tests selected by every unique cell command:

```sh
: "${ISOHOME:?set ISOHOME in your local lab.env}"
python3 -B tools/live-map/live_map.py --verify-cells
```

The verifier extracts a cargo-test selector and runs `cargo test ... -- --list`.
The cell format is `name|command|selector`. A `cargo test` command may omit the
third field because the map derives it from the command. A `cargo run` command
or custom shell wrapper needs an explicit third-field selector.
It fails if the selector exits with an error or lists no tests. The selector is
a proxy: verification does not validate the live command, wrapper arguments,
`--live` name, inputs or assigned host. It does not run the live cell.

The combat-summary cell uses a `harness = false` executable, which cannot list
libtest tests. Its explicit proxy lists the cached-summary heap unit test.
The actual cell still runs the full summary-shape executable.
Cells that run `tui-play` or `panel-play` with `--live`, and the `harness = false`
headed panel render cells, list the surviving `-p tui --lib` or `-p panel --lib`
unit tests as their proxy: the mock tests that once paired with them are gone.
No proxy listing proves a headed frame or a live game result.

## Native menu dispatch

`host.native-menu-dialogue` checks a stationary banker's received Talk-to,
Continue and dialogue choice through the shared native-row dispatcher. The
authored two-tile chat range needs no navigation or random NPC movement.
Each action must produce a newly received dialogue state. A queued packet
alone cannot pass. The cell writes its computed receipt under `LIVE_EVIDENCE_DIR`.

Supply `ENGINE_DIR`, `BOT_GAME_PORT`, `BOT_HTTP_PORT`, `BOT_CACHE_DIR`,
`BOT_LIVE_NAME_PREFIX`, `LIVE=1` and `BOT_CPU=1`. The map supplies these values
from the selected engine and disposable account inputs.


## Clean logout

A gameplay pass does not excuse a failed shutdown. Live terminal runs and the
Quester path helper stop scripts and wait for Stop acknowledgement before
requesting logout. If an account stays connected, another logout request waits
for 16 more observed game ticks. R289 content sets this combat lockout in
`content/scripts/login_logout/logout.rs2:26-30`. The wait does not count render
frames or wall-clock seconds. A fixed 30-second deadline bounds the whole
shutdown, including Stop. A forced worker close is not a clean logout.

Gatherer cells keep the original cell error when final evidence capture or
clean logout also fails. All errors appear in the test result. A successful
cell still requires successful capture and clean logout.
The capture needs the slot's frame callback. A missing engine can prevent
that callback from running, so a capture timeout alone does not identify a
banking failure. Check the selected host and both engine ports before a run.
An engine source directory does not mean that its service is running.


## Runner receipt cells

Run `host.receipt-377-client-live` and `host.receipt-377-cook-raster-live`
against a local revision-377 engine. Set `ENGINE_377_DIR`,
`CLIENT_377_CACHE_DIR`, `CLIENT_377_UNPACK_DIR`, `NAV_PACK_377`, and
`NAV_FLAGS_377` to its resources. Use disposable copies for writable cache
and unpack inputs. The Cook cell reads `LIVE_377_GAME_PORT` and
`LIVE_377_HTTP_PORT`, which default to `43595` and `81`. For the client cell,
configure those ports in the disposable HOME's `local-377` server roster.
Do not use endpoint CLI overrides: they disable generated 377 game data.

Both cells need `ISOHOME`, an owned `BOT_LIVE_NAME_PREFIX`, and
`LIVE_EVIDENCE_DIR`. The Cook cell enables CPU raster capture. Check its
terminal receipt and recompute each artifact's byte count and SHA-256.
The client cell checks source identities without completing a quest.
`panel.build-info-headless` checks the existing build label and tooltip.
It proves formatting, not a headed frame.

`host.quantity-377-make-x-live` uses the same 377 resources and port
variables as the Cook cell. It seeds only the account's knife, two logs and
Fletching level, and writes the account witness under `LIVE_EVIDENCE_DIR`.
It passes on 30 new arrow shafts, two consumed logs and 10 Fletching XP.

`host.varbit-377-known-missing-live` uses those same 377 resources and ports.
It seeds only the account's mainland position and pulls a real lever twice.
The first Pull supplies the observed before-value for the second Pull.
The cell checks newer snapshots for base varp 33 and records both transitions.
No observer sends client input. Missing definitions and unwitnessed bases
produce `UNAVAILABLE`. Stale-value and wrong-index witnesses cannot pass.
Set `PARITY_VARBIT_HEAD`, `PARITY_VARBIT_ENGINE`, `PARITY_VARBIT_CONTENT`,
`PARITY_VARBIT_CLIENT`, and `PARITY_VARBIT_CRC` from the selected runtime.
The cell records these identities and its computed verdict in
`LIVE_EVIDENCE_DIR/varbit-witness.jsonl`.

`host.menu-377-hans-live` requires Hans (NPC type 0) in the loaded Lumbridge
scene. It fails rather than selecting a different Talk-to NPC.
`host.menu-377-trade-duel-loc-live` uses two fresh accounts and the same 377
resource variables. Supply `PARITY_2C_SERVED_IDENTITY` as a JSON file with
the engine/content heads and served CRC identity. The cell labels its own
tutorial and position seeds, then sends Trade with and Challenge through
normal mouse menus. It checks both chat accepts against raw client rows,
Crate 356 at (3380,3268,0), and the other player's Trade with slot. Its
queries and `ObserveMenu` runner must agree. The account JSON and JSONL
witnesses are written under `LIVE_EVIDENCE_DIR`; the cell computes PASS.

`host.actor-377-public-chat-lifetime-live` uses two fresh owned accounts and
the same 377 resource and port variables. Set `PARITY_2A_EVIDENCE_DIR` for
its JSON receipt and four native raster frames. Supply
`PARITY_2A_SERVED_IDENTITY` as the path to a JSON file containing
`host_head`, `client_pin`, `engine_head`, `content_head`,
`served_crc_sha256`, `served_versionlist_sha256`, `game_port` and
`http_port` from the selected runtime. The sender types styled public chat
through normal GameShell keys. The observer checks a fresh appearance,
style, countdown and natural expiry on the published remote player.
An already-visible message cannot satisfy a newly dispatched observation.

`host.interference-377-measured-live` uses those 377 resource variables and
`LIVE_EVIDENCE_DIR`. It creates a fresh account for each of two cases and
labels only its own tutorial and position seeds. Both cases pick real
Nettles without gloves through the normal location interaction. The sting
removes two of the picker's Hitpoints and changes no shared world state.
Outside a measured window the receipt discloses the hit and the child exits
0 with PASS. Inside it the receipt says INVALID and the child exits non-zero.
The supervising test passes only after checking both actual child exits
and their typed interference records. Its receipt files include the exact
child command, verdict and exit code. A failure before the tested step is
a fixture failure, not proof of INVALID.

## Quarantined map cells

These cells stay out of the active map until their fixtures are repaired.
Do not cite them as live proof.

| Cell | Fixture defect | Repair needed |
|---|---|---|
| `host.gather-bait-stale-hint` | The fixture writes an unscoped bank hint. The supported hint format requires the active revision and content scope, so the loader correctly refuses it. The cell then fails its expectation that the hint loaded. | Write the active profile's revision and content scope into the hint before the run. |
| `host.gatherer-wc-near-edge` | The fresh-XP check uses distance to the oak's origin tile, not its 3×3 footprint. A valid adjacent stand can be more than one tile from that origin, so the cell times out after the bot approaches and chops the tree. | Check XP against the target's full footprint and valid adjacent stand, not only its origin. |

## Quarantined ignored live tests

These ignored tests are not map cells. Each fails or flakes on the 0.2.9 batch base `3226e1e7c` as well as on `dev`, for a test defect, not a product defect. Do not use a failure of one of them as evidence about a product change until its oracle or fixture is repaired. The 2026-11-08 sweep (RELEASE-029-HELD, one run each on aubaine; repeats noted) found:

| Test | Defect | Evidence |
|---|---|---|
| `walk_guard_live_tests::live_walk_guard_w1_protected_crossing` | Needs the isolated local R289 engine and `BOT_COMBAT_CACHE_SNAPSHOT`; with the lab's Engine L ports it stops at "update server /crc: connection problem". | Not runnable on the lab hosts. |
| `quester_queue_live::quester_queue` | Oracle expects four completed quests. The fourth row, Imp Catcher, ends `Blocked` by the product's danger admission, not because it is a draft: `search_result=Refusal; the model's upper bound on the chance of death is 0.0%; at most 1% is admitted; NoWayOut: ends inside Lesser demon (L82)` at the Wizards' Tower stairs, because the Imp guide declares no `cross` zone for that crossing. The oracle's id/display pairing check (`quester_queue_live.rs:248`) then rejects the Blocked row, which carries `quest_id` and no `display`. | Same failure on the base (`completed: 3`, `quest_id: imp`). Repair: drop `imp` from `EXPECTED_QUESTS` (`quester_queue_live.rs:18`) and the queue it seeds, or make the Imp guide declare the crossing, and let a Blocked row without `display` pass the pairing check. |

## Cell hosts

The map format has no host field. This table assigns each live cell to a host.
All cells not listed below normally run on merlot. Engine A uses game port
`44594` and HTTP port `1080` on that host. Do not start or stop Engine A.

| Cell | Host and endpoint |
|---|---|
| `host.npc-hop-engine-b` | Run on chardonnay. The command sets `WORLD_CACHE_DIR` and `LIVE_EVIDENCE_DIR`. Engine B is reached through the loopback tunnel at game port `45594` and HTTP port `2080`. |
| `host.sherlock-search-live` | Run on merlot or chardonnay when that host has Engine A at `127.0.0.1:44594` and `127.0.0.1:1080`. The cell uses loopback ports and has no host-specific code. Use chardonnay when merlot is measured or reserved. It needs `LIVE=1`, `BOT_CPU=1`, `BOT_LIVE_NAME_PREFIX`, `WORLD_NAV_PACK`, `WORLD_ENGINE_DIR`, `BOT_CACHE_DIR`, `RS2B0T`, `WORLD_GAME_PORT`, `WORLD_HTTP_PORT`, and `LIVE_EVIDENCE_DIR`. The command also uses `ISOHOME`. Leave `QUESTER_TICK_MS` unset. |
| `host.bank-mage-teller-native` | Run on chardonnay with Engine L at `127.0.0.1:47594` and HTTP port `3080`. The cell uses local 289 assets, named-bank catalog data, a minted account, and `LIVE_EVIDENCE_DIR`. |
| `host.bank-npc-pick-burst`, `host.grinch-cross-region-return` | Run on aubaine with the Engine L endpoint at `127.0.0.1:44594` and HTTP port `1080`. The bank-pick burst requires ten disposable accounts; Grinch uses real cross-region bank returns. |
| `host.quester-path-engine-q`, `host.quester-sheep-spin-engine-q`, `host.quester-prince-smelt-wig-spin-engine-q`, `host.quester-qualified-priest-engine-q`, `host.quester-jonny-stand-engine-q`, `host.quester-jonny-small-hp-planner-engine-q`, `host.quester-mordred-continuation-engine-q`, `host.quester-digsite-thieve-engine-q`, `host.quester-cook-full-engine-q`, `host.quester-sheep-full-engine-q`, `host.quester-runemysteries-full-engine-q`, `host.quester-romeojuliet-full-engine-q`, `host.quester-imp-full-engine-q`, `host.quester-vampire-full-engine-q`, `host.quester-doric-full-engine-q`, `host.quester-gobdip-full-engine-q`, `host.quester-hetty-full-engine-q`, `host.quester-demon-full-engine-q`, `host.quester-hazeelcult-full-engine-q`, `host.quester-priestperil-full-engine-q`, `host.quester-drunkmonk-full-engine-q`, `scenario.quester-engine-q` | Run on the Engine Q host at game port `44694` and HTTP port `1180`. Engine Q uses fixed 300 ms ticks. Leave `QUESTER_TICK_MS` unset. Do not send `::speed`. |
| `host.quester-bank-teller-engine-q`, `host.quester-bank-player-open-engine-q`, `host.quester-bank-chest-engine-q` | Use the Engine Q endpoint and tick rules in the row above. |
| `script.release-path-refusal` | Run on a build-enabled lab host with an isolated HOME and `LIVE_EVIDENCE_DIR`. It builds production release libraries but opens no game session. |
| `host.walk-no-route-live` | Run on aubaine against the 600 ms Engine L at `127.0.0.1:47594` and `127.0.0.1:3080`, using its assigned lab scope and the per-cell I/O admission gate. The release command maps the read-only Engine L tree from `BOT_ENGINE_DIR` and uses the `NAV_PACK_289`, `NAV_FLAGS_289`, `BOT_CACHE_DIR`, and `CATALOG_ROOT` inputs for the local R289 client profile. It writes the test receipts under `LIVE_EVIDENCE_DIR`. |
| `host.quester-partner-trade` | Run on a build-enabled lab host against a shared 289 engine with two free accounts. It needs the Sherlock inputs and also `BOT_LIVE_PARTNER_NAME_PREFIX` (1 to 4 bytes, different from `BOT_LIVE_NAME_PREFIX`). The command names Engine A's ports. On chardonnay set `WORLD_GAME_PORT=47594` and `WORLD_HTTP_PORT=3080` to run it on Engine L. Leave `QUESTER_TICK_MS` unset. The cell passes only when the Phoenix key moves between the two accounts and both log out. |
| `nav.essence-follow` | The orchestrator must start a 274 engine on the cell host at `127.0.0.1:43594`. The orchestrator supplies `ENGINE_274_DIR` and `NAV_PACK_274`. Do not run this cell until the orchestrator provides both inputs and starts the engine. |
| `nav.essence-289-engine-a` | Run on merlot or chardonnay when that host has Engine A at `127.0.0.1:44594` and `127.0.0.1:1080`. Use chardonnay when merlot is measured or reserved. |
| `host.nav-zanaris-entrana` | Run on aubaine with Engine L at `127.0.0.1:47594` and `127.0.0.1:3080`. Set `ENGINE_A_DIR` to the Engine L directory. Also set `BOT_CACHE_DIR`, `NAV_PACK_289`, `LIVE_EVIDENCE_DIR`, `CATALOG_ROOT`, and `QUESTER_PATH_DIR`. Use the composed head's pack and its merged Zanaris Path source. This cell proves entry to the Entrana dungeon, not completion of Lost City. |
| `host.sherlock-entrana-walk-arrive`, `host.sherlock-entrana-content-categories` | Run on aubaine through Engine L's relay at `127.0.0.1:44594` and `127.0.0.1:1080`. Set the standard Engine A, pack, cache, catalog, and evidence variables. |
| `host.gatherer-fly-tick`, `host.gatherer-net-tick`, `host.gatherer-mine-iron-tick`, `host.gatherer-oak-tick`, `host.gatherer-tick-refused-rune` | Run on aubaine against the 600 ms Engine L relay at game port `47594` and HTTP port `3080`. Set `GATHERER_ENGINE_DIR` to the read-only local Engine L client tree. Each cell uses a fresh account prefix and evidence path. Do not start, stop, or change Engine L. |
| `tui.live-duel-arena-pair-core` | Run on merlot or chardonnay against Engine A at `44594/1080`. The registered `duel_arena` scenario drives two real accounts through TUI's `--pair-core` gate; both names use the unique `BOT_LIVE_NAME_PREFIX`. This cell does not use `BOT_LIVE_PARTNER_NAME_PREFIX`. |
| `vendor.midi-pcm-differential` | Run on a build-enabled lab with the DEPS-BATCH-025 corpus and frozen PCM fixtures. It needs no game service and writes captures to a fresh per-cell/pass evidence directory. |

**Focused Quester content**

These cells use `live_quester_path_smoke` with committed seeds under
`crates/host-play/tests/fixtures/quester-path/`. Success requires an observed
transition beyond the seeded stage, or actual quest completion.

| Cell | Seed and required result |
|---|---|
| `host.quester-qualified-priest-engine-q` | `priest-start.json`: Father Aereck advances the qualified Path from `priest:0` to `priest:1`. |
| `host.quester-jonny-stand-engine-q` | `blackarm-jonny.json`: one explicit pre-Start `phoenixgang=8` seed selects the journal-only `p:8` stage (`quest_blackarmgang.constant:11`; journal:33-46). The Phoenix role walks from the cabbage field, fights real Jonny, and hands in his report to reach `p:9`. The report and joined state are not seeded. |
| `host.quester-jonny-small-hp-planner-engine-q` | `blackarm-jonny-small-hp.json`: the `host.quester-jonny-stand-engine-q` seed with the Phoenix account's Hitpoints seeded to 4 and two lobsters in the pack (only account state). Jonny hits for at most 1 every 4 ticks, so a 12-point lobster overheals; the supply planner (`combat/risk/supplies.rs`) bites it only in the critical tier and sizes 2 lobsters for the `p:8` fight (the old rule: 4). The cell asserts the production food-sizing line names exactly the 2 seeded lobsters, that every lobster eaten at this cap is a critical-tier bite, and that the stage reaches `p:9`. |
| `host.quester-mordred-continuation-engine-q` | `arthur-mordred.json`: Base40 fights real Mordred and continues Morgan's dialogue to reach `arthur:4`. Neither success state is seeded. |
| `host.quester-digsite-thieve-engine-q` | `itexam-thieve.json`: Thieving25 approaches the workman from the recorded route start and advances from the first exam to the second. Only the unrelated orange and purple samples are seeded. |

The three drafted Paths require the command's explicit test-support feature.
These focused receipts do not qualify a complete draft guide for release.

The bank ownership cells use `quester_bank_ownership_live` and the same explicit
test-support features. The Shilo teller case completes only the account's bank
access prerequisite before Start. It requires an automatic Quester close after
the withdrawal. The Gundai case requires a player-open bank to remain open in
the same generation. The Duel Arena case requires the naturally closed lid to
open before the actual bank opens. It refuses an already-open shared chest
without resetting world content.

**Qualified Quester guides**

Each cell is one full quest run of a guide whose `index.json` status is `qualified`. It uses
`live_quester_path_smoke` in clean mode with a committed seed that holds only the account's own state
(position, items, bank stock). The run succeeds when the quest tab shows the quest complete.

| Cell | Seed and required result |
|---|---|
| `host.quester-cook-full-engine-q` | `cook-clean.json`: Cook's Assistant runs from a fresh account to the quest-tab completion (`801 game ticks at a fixed 300 ms`). |
| `host.quester-sheep-full-engine-q` | `sheep-clean.json`: Sheep Shearer runs from a fresh account to the quest-tab completion (`1346 game ticks at a fixed 300 ms`). |
| `host.quester-runemysteries-full-engine-q` | `runemysteries-clean.json`: Rune Mysteries runs from a fresh account to the quest-tab completion (`1300 game ticks at a fixed 300 ms`). |
| `host.quester-romeojuliet-full-engine-q` | `romeojuliet-clean.json`: Romeo & Juliet runs from a fresh account to the quest-tab completion (`707 game ticks at a fixed 300 ms`). |
| `host.quester-imp-full-engine-q` | `imp-clean.json`: Imp Catcher runs from a fresh account to the quest-tab completion (`80 game ticks at a fixed 300 ms`). |
| `host.quester-vampire-full-engine-q` | `vampire-clean.json`: Vampire Slayer runs from a fresh account to the quest-tab completion (`1060 game ticks at a fixed 300 ms`). |
| `host.quester-doric-full-engine-q` | `doric-clean.json`: Doric's Quest runs from a fresh account to the quest-tab completion (`733 game ticks at a fixed 300 ms`). |
| `host.quester-gobdip-full-engine-q` | `gobdip-clean.json`: Goblin Diplomacy runs from a fresh account to the quest-tab completion (`2210 game ticks at a fixed 300 ms`). |
| `host.quester-hetty-full-engine-q` | `hetty-clean.json`: Witch's Potion runs from a fresh account to the quest-tab completion (`573 game ticks at a fixed 300 ms`). |
| `host.quester-demon-full-engine-q` | `demon-clean.json`: Demon Slayer runs from a fresh account to the quest-tab completion (`2384 game ticks at a fixed 300 ms`). |
| `host.quester-hazeelcult-full-engine-q` | `hazeelcult-clean.json`: Hazeel Cult runs from a fresh account to the quest-tab completion (`785 game ticks at a fixed 300 ms`). |
| `host.quester-priestperil-full-engine-q` | `priestperil-clean.json`: Priest in Peril runs from a fresh account to the quest-tab completion (`6130 game ticks at a fixed 300 ms`). |
| `host.quester-drunkmonk-full-engine-q` | `drunkmonk-clean.json`: Monk's Friend runs from a fresh account to the quest-tab completion (`643 game ticks at a fixed 300 ms`). |

**Draft release refusal**

The exact draft files in the `script.release-path-refusal` row do not ship as
runnable guides. This cell proves refusal of those drafts and admission of every
guide whose `index.json` status is `qualified`. It does not execute any quest
body or qualify a guide for release. Each qualified guide's own live cell is
listed above.

The cell first builds `script` with `cargo build --release --locked --lib`.
It selects the exact rlib and one rmeta from that invocation's Cargo artifact
record. The rmeta's parent supplies the dependency search directory: Cargo can
publish the rlib in `target/release` and its rmeta in `target/release/deps`.
Missing or ambiguous metadata is refused, with no directory search or fallback.
The test-artifact, debug-assertion, `test-hooks` and ambiguous-rlib checks remain.
The external Rust consumer calls the public production queue entry point for
each mapped draft, with both an explicit pick and an explicit priority. It
requires the typed `UnqualifiedPath` reason and its complete display text, even
when saved settings request draft inclusion. It then calls the same entry point
for every qualified guide, with an explicit pick and an explicit priority, and
requires success and that the guide is the next candidate. The default queue must
pick exactly the qualified guides. The caller reads the qualified ids from
`index.json` and the consumer requires that the production library's bundled
index names the same set, so a guide that is qualified in one and not the other
fails the cell. A row the index marks unavailable (it has no status and no
guide file) is refused with its own reason by an explicit pick and is never
picked by the default queue. Refused plus admitted is the whole index: the
caller requires every index draft to be in the refusal map and the map to name
nothing else, and the consumer requires every row of the bundled index to be in
exactly one of the draft, unavailable and qualified lists. A new index row that
nobody classified fails the cell. This uses the external-library proof pattern in
`tools/architecture/nav_clippy.py`; no probe crate or product API is added.

The second part runs the real shared picker model against every bundled draft.
It requires a non-selectable saved row with the full refusal reason in both the
quest and priority pickers. These labels are the panel/TUI presentation source.
The production-library part is separate because the script and frontend test
targets deliberately enable test hooks through their self dev-dependencies.
Running a release-mode unit test alone would not prove release admission.

Each draft's own run stays with the quest campaign. Before changing its status
to qualified, that campaign must qualify it. The same diff must remove the exact
file from refusal coverage and add its real quest cell. The production probe
fails if a qualified row remains in the refusal map. A Priest pass does not
substitute for that quest's live qualification, and one guide's admission does not
substitute for another's.

`python3 -B tools/live-map/release_refusal.py --self-test` checks exact-path and
artifact selection. `--verify-cells` lists only this cell's picker-test selector;
it does not run or validate the external production-library proof.


## Gatherer Shop lab routing

The shared runner reads `tools/live-map/map.toml` from the `--repo` path.
It does not read the map from the runner checkout.

On Aubaine, ports `44594/1080` relay to Engine L at `47594/3080`. Use
`--engine-game-port 44594 --engine-http-port 1080`. This keeps the older
hard-coded A cells on the relay to L.

Export `ENGINE_L_DIR` to the local Engine L directory. The runner has no
default for this alias.

On chardonnay, use Engine L only at `47594/3080`. Do not use `44594/1080`.
Those ports belong to the Windows drivers. Set the runner engine ports to
`47594/3080`.

Use Engine Q only for quest cells at `44694/1180`. Leave
`QUESTER_TICK_MS` unset. The runner routes quest cells to Q.


Client submodule paths have separate coverage. The gitlink and the client
workspace and package manifests select the GPU headed cell, including for a
test-only client bump. `client/client.rs`,
`client/actor_289.rs`, `render/draw.rs`, and `render/backend/cpu.rs` select
both headed cells. `client/client.rs` also selects the relog cells and the idle
cell (`host.transport-*` and `host.scriptless-idle-held`) because it
contains `Client::login` (`vendor/fr-client-rust/crates/client/src/client/client.rs:3445`).
Changes under `client/src/io/**` select the same cells. The CPU headed cell
sets `BOT_CPU=1`; the GPU cell removes it.

The map lists test-only paths in `not_live.globs`. A path in
`not_live.exceptions` stays live when it also matches a live glob.
The current exceptions are the ScriptWalkArm admission test and the Engine L
no-route live test.
Sherlock requires the inputs listed at `crates/host-play/tests/common/quester_live.rs:28-32,332-359`.
Its profile reads `WORLD_GAME_PORT` and `WORLD_HTTP_PORT` at
`crates/host-play/tests/common/quester_live.rs:358-359`.
The NPC-hop test requires `WORLD_NAV_PACK` and reads its optional `WORLD_NAV_FLAGS`,
`WORLD_ENGINE_DIR`, and `WORLD_CACHE_DIR` at `crates/host-play/tests/npc_hop_live.rs:87-115`.
It checks `LIVE=1` and writes receipts when `LIVE_EVIDENCE_DIR` is set at
`crates/host-play/tests/npc_hop_live.rs:53-58,308-323`.

## Bank and acquisition call paths

`host.bank-mage-teller-native` and `host.bank-npc-pick-burst` cover
`crates/host-play/src/bank_npc_live.rs`. The first runs the real Mage Arena
teller receipt; the second exercises the shared bank-pick retry burst.
`crates/host-play/src/script_bank_harness.rs` is test-only and is excluded
from live coverage by its exact `not_live.globs` entry.

`host.grinch-cross-region-return` covers
`crates/script/src/acquire/run.rs`: `Grinch::start_bank` constructs
`AcquireRun` at `crates/script/src/grinch.rs:630`, and the live cross-region
return cell is selected at `crates/host-play/tests/grinch_live.rs:119-123`.

## ScriptWalkArm call paths

Six existing live cells select `script_nav.rs` and `script_walk.rs`: the five
cells in the row below plus `panel.state-gap-stop-live` from the shared command
row. The added `host.walk-no-route-live` cell also covers `script_nav.rs` and
`crates/script/src/native/walk.rs`.
A separate row maps `survivable_admission_live.rs` to both admission tests.

| Cell | Call path |
|---|---|
| `host.api-gather-wire-shadow` | The live source starts Gatherer at `crates/host-play/src/api_gather_live_tests.rs:15-41,738-743` (`luau_gather_source`).<br>The cell requests `disposition = "Power"` (`api_gather_live_tests.rs:27`). Its walk is the resource approach at `crates/script/src/gatherer/runner.rs:1321-1327`.<br>`crates/host-play/src/script_observe.rs:1546-1572` creates `ScriptWalkArm` and calls `queue_native_route` at `crates/host-play/src/script_nav.rs:4567-4573`. |
| `host.gatherer-bank-cost-fallback` | The cell runs the live test at `crates/host-play/tests/gatherer_live.rs:7945-7949`.<br>`gatherer::runner::trip_walk` submits `Walk` at `crates/script/src/gatherer/runner.rs:445-472`.<br>`crates/host-play/src/script_observe.rs:1546-1572` creates `ScriptWalkArm` and calls `queue_native_route` at `crates/host-play/src/script_nav.rs:4567-4573`. |
| `host.grinch-cross-region-return` | The live selector is at `crates/host-play/tests/grinch_live.rs:119-123`.<br>Return recovery submits `Walk` at `crates/script/src/grinch.rs:885-903`.<br>`crates/host-play/src/script_observe.rs:1546-1572` creates `ScriptWalkArm` and calls `queue_native_route` at `crates/host-play/src/script_nav.rs:4567-4573`. |
| `host.sherlock-search-live` | The live cell starts compiled Sherlock at `crates/host-play/tests/clue_walk_arrive_live.rs:193-212`.<br>The walk-near step is at `crates/script-js/src/compat/clue/isolate.rs:1640-1653`.<br>`crates/host-play/src/script_interact.rs:529-585` creates `ScriptWalkArm` and calls `queue_route_in_snapshot_avoiding` at `crates/host-play/src/script_nav.rs:4932-4957`. |
| `host.walk-no-route-live` | The ignored Engine L test starts a fresh account without a Dusty key and begins a native `Walk` request to the radius-5 Taverley gate cell (`crates/host-play/tests/walk_no_route_live.rs:289-322,406-421`). It records the origin, request/terminal game ticks, typed result and Quester arrival conversion, then asserts `WalkEnd::NoPath` retains the diagnosed gate or explicit diagnostic-budget reason and becomes `Blocked(detail)` (`:437-497`). |
| `host.survivable-admission` | The live test checks refusal and opt-in at `crates/host-play/tests/survivable_admission_live.rs:283-286`. |
| `host.survivable-compat-v1-crossing` | The live test loads a real compat-v1 class whose `Traversal.walkTo` call is at `crates/host-play/tests/survivable_admission_live.rs:837-870,943-950`. It asserts the live admission snapshot and crossing assessment at `:963-983`; the selector is `real_compat_v1_crossing_and_own_sustain_at_45_and_14_hp` (`:868-870`). `Traversal.walkTo` emits `InspectRoute` from `compat/walk.rs:1463-1495`. The host sends it through `script_interact.rs:759-835` to `route_inspect::queue_inspect_shared` in `route_inspect.rs:2441-2457`. |
| `host.gatherer-bank-cost-fallback` | The live selector is `gatherer_live.rs:7946-7949`. It selects a cost-ranked reachable bank and checks the winner at `:5018-5055`. `native_bank.rs:2524-2553` emits `HostEffect::BankPick`; `script_observe.rs:1713-1742` queues it through `script_bank.rs:1875-1909`. |


The four scenario cells advance routes through the live slot loop at
`crates/host-play/src/play_slots.rs:1909-1929` and
`crates/host-play/src/script_walk.rs:867-885`.

## Quest evidence at route boundaries

The route request owns its selected quest evidence. The same evidence must
reach route inspection, a route resumed after an automatic bank trip, and
transport action checks. A green quest row alone does not prove an exact
quest stage. The provider uses the selected content's completion ranges and,
where proved by that content, unchanged green from the first stable cold
login. A later colour change invalidates that login proof.

These Engine A cells cover the three product paths:

| Cell | Required result |
|---|---|
| `host.nav-post-bank-quest-stage` | A real walk fetches its missing travel fare from a bank, resumes the requested route, and crosses the Heroes' Guild entrance. The account's completed quests and bank stock are pre-Start fixtures; neither the bank trip nor the crossing is injected. |
| `host.nav-compat-quest-stage` | A real compat `Traversal.walkTo` call inspects the route and crosses the Heroes' Guild entrance with qualified completion evidence. |
| `host.nav-web-actions` | Fresh accounts cross both Mage Arena webs using a knife and a worn slash weapon. Each attempt must record the content action, the changed web location, arrival, and clean logout. |

The web receipt counts all packed web actions and those with quest gates.
If the latter count is zero, the live cell proves real web action selection
and retry behavior, not a quest-gated web that the content does not contain.
The executor's controlled gated-web tests separately require the same owned
quest evidence at the initial action, cut retry, and recheck after approach.
The Heroes' Guild cells use the real content stage window in both route
planning and execution. They do not replace that window with a completion
predicate or read the server's quest variable as product evidence.
## Render fairness timing and focus

`host.render-fair-progress-cpu` and `host.render-fair-progress-gpu` run the
real Play workers and consumer pump with ten heads. They exercise full-rate,
focus1, focus churn, 50 FPS sidecars, and sidecar churn. A sidecar count is
not a drawing-head cap. These cells do not replace the complete supported-cap
matrix or its three final extrema repetitions.

Build the timing executable on the assigned build host:

```sh
${ISOHOME:?} cargo test --release --locked -p host-play \
  --features memory-profile,render-diagnostics --test m3_render_contention \
  --no-run --message-format=json-render-diagnostics
${ISOHOME:?} cargo build --release --locked -p panel \
  --features memory-profile,render-diagnostics --bin panel-play \
  --message-format=json-render-diagnostics
```

Set `M3_TIMING_EXE` and `PANEL_TIMING_EXE` to those emitted executables.
Do not build the timing targets with other test targets: development
dependencies can enable render test controls. Record both source heads,
executable hashes, applied inputs, and actual compiled instrumentation flags.
The M3 timing oracle rejects test controls and drawing allocator hooks.
Use the existing lab measurement wrapper when executing a transferred binary.
Do not build on a measurement guest.

Supply `RENDER_GAME_PORT`, `RENDER_HTTP_PORT`, and the matching engine and
revision-289 content paths. Explicit TTL, quantum, retained-copy cap, and all
thirteen byte ceilings are required. Calibration inputs are provisional
until the complete qualification matrix passes.

`panel.render-calibration-live` uses the real panel executable, not a test
executable. For this diff, run its mapped cell once with `HEADED_RECORD=1`
and perform the actual capture action in the headed panel. The full calibration
matrix separately covers `T44_HEADED_REDRAW=normal` and `wait`, with recording
off and on. Set the capture metadata ceiling and readback and recorder-finish
deadlines explicitly. The receipt contains actual per-head render samples
and applied calibration inputs. The cell requires an allowed interactive
display window. Build on Aubaine. Use the quiet P2000 on claimed Pinot for
headless GPU timing. Main schedules protected Mac measurements.
Enable `session_log_file` in the isolated `panel-ui.json` for capture timing.
Retain that session log through recorder finalization. Successful shutdown
emits `record_disconnect_to_completion_ns` after writer completion and child
exit; the memory observation ends earlier. Memory rows separately report real
readback submissions, successful completions and their process maximum.

`panel.render-focus-wake-live` is a separate functional proof. It uses a
real Session, Play workers, and control streams. It checks requested and
applied focus, wake writes and drains, scene progress, and unchanged passes.
Its test controls must not supply timing observations.

### RELEASE-029 changed-path coverage

The added rows map changed paths to real-content commands and focused headless allocation checks:

| Changed paths | Cell and reason |
|---|---|
| `Cargo.lock`, `crates/{frontend-core,host,host-play}/Cargo.toml` | `host.render-fair-progress-cpu` and `host.render-fair-progress-gpu` build and run real Play workers and their consumer pump. |
| `crates/panel/Cargo.toml` | `panel.render-focus-wake-live` builds and runs the live panel focus pipeline. |
| `crates/host-play/src/play_bootstrap.rs` | Both progress cells start real Play workers before measuring their scene-consume progress. |
| `crates/host-play/src/{bank_npc_live,evidence_writer}.rs` | `host.bank-npc-mage-teller` runs the existing ignored Mage Teller proof through real Play and writes its PNG and JSON evidence. The changed error conversion is covered as part of that path. |
| `crates/panel/src/{focus,live_harness}.rs` | `panel.render-focus-wake-live` checks focus requests, wake writes and drains, and scene progress in a real Session with Play workers. |
| `crates/scenario/src/shot.rs` | `panel.render-calibration-live`, with recording and an actual capture, exercises `run_dir_path_with_limit`, `shot_paths_at_with_limit`, and `bounded_child_path` through the `frontend-core::live` shot and recording facades. |
| Listed `vendor/fr-client-rust/crates/client/src/{client,config,core,dash3d,datastruct,graphics}` files | `host.render-fair-drawing-n1`, `host.render-fair-drawing-n10`, `host.render-fair-progress-gpu`, and `panel.render-calibration-live` compile and exercise the client drawing, scene and presentation paths. The n1 and n10 cells use CPU drawing; GPU progress uses the hook-free timing executable. |
| `crates/host/src/draw_memory_case.rs` | The drawing n1, n10, and region-crossing cells build `draw-memory-profile` and apply its render-memory case controls. |
| `crates/panel/src/window_diagnostics.rs` | `panel.render-calibration-live` and `panel.render-focus-wake-live` build `render-diagnostics` and exercise the window observations. |
| `vendor/fr-client-rust/crates/client/src/{lib,test_allocator}.rs` | `client.packet-allocation-headless` and `client.render-allocation-headless` exercise both users of the unit-test-only allocator. These are allocation checks, not live timing observations. |

The drawing rows do not measure GPU timing. The progress GPU row does not
exercise panel capture. The panel calibration row uses the hook-free panel
executable. For capture-on coverage, set `HEADED_RECORD=1` and perform the
actual capture action in the headed panel during that run. Setting the
environment variable alone does not prove that capture started. The
`t44_headed_live` cell uses test hooks and is functional evidence, not timing.

The changed bounded path helpers in `crates/scenario/src/shot.rs` have real
panel callers. `app.rs` uses the shot-directory and shot-path facades in
`frontend-core::live`; `headed_record.rs` uses its recording-path facade.
The capture-on calibration cell must write its PNG, JSON sidecar, and recording
before it counts as coverage. The separate `write_shot_at` sink still has only
a unit-test caller. An idle scenario does not prove that sink was called.

## Death recovery

`host.gatherer-death-return` runs the `gatherer_death_return` test in
`crates/host-play/tests/gatherer_live.rs`. It starts the compiled Gatherer on
an authored oak at `3017,3170,0`, then sends the engine's `~death` debugproc
(`content/scripts/_test/scripts/cheats/cheat_other.rs2:25-26`, a real
`damage_self(999)`). Each death must recover through respawn, supply, worn
tool, return and fresh product and XP; the cell kills twice with a haul
between and pauses over the first death. The fixture seeds only the account's
own bronze axe in the bank and its inventory fillers, and never injects a
product or XP. Inputs: `LIVE=1`, `BOT_LIVE_NAME_PREFIX`, `GATHERER_NAV_PACK`,
`GATHERER_NAV_FLAGS`, `GATHERER_ENGINE_DIR`, `GATHERER_CATALOG_ROOT`,
`BOT_CACHE_DIR`, `CLIENT_UNPACK_DIR`, and `LIVE_EVIDENCE_DIR`;
`GATHERER_WC_BANK_TILE` pins the fixture tile. Run it on Engine L (aubaine or
its 44594/1080 relay).

## Bank trip relog

`host.gatherer-bank-relog-access`, `-open`, `-deposit` and `-deposit-dead-server` run
the `gatherer_bank_trip_relog` test in
`crates/host-play/tests/gatherer_live.rs`. The test starts the compiled
Gatherer on the oak fixture of the reconnect cell, with the bank holding only
the account's own bronze axe. It cuts the connection on the first frame where
the published trip step is the planned step. `GATHERER_RELOG_STEP` selects
`Access` (the walk to the bank is under way), `Open` (the table is not
loaded) or `Deposit` (the table is loaded). `GATHERER_RELOG_FAULT=protocol-error` dispatches an unknown opcode
through the client, as `host.transport-relog` does, and a fresh login
follows. `GATHERER_RELOG_FAULT=dead-server` starts a relay in front of the
engine and stops the server-to-client bytes of the game connection (the one
whose first byte is the login opcode), as `host.transport-dead-server`
does, and a soft reconnect follows.

The Access cut waits until the character has walked 20 tiles from where the
walk to the bank began (the oak fixture is 75 tiles from the bank), so the
new session restarts a walk that was under way. The cell turns off the
product's mainland hop for the run: the product re-sends that hop (a
teleport to 3220,3220 and `setvar tutorial 1000`) at every new session of a
`--mainland` run (`crates/host-play/src/play_slots.rs:1461,1801-1804`), and
the first Access cells logged `mainland hop queued` after the cut and then
failed `OffScene` at 3220,3220. The cell's own preparation sends the hop once,
before the cut, and the cut is never followed by one.

The cell passes only when all of these hold: the client's session counter
rose, the Gatherer logged `gatherer-bank-trip-restart` at the planned step,
the published steps after the new session include Access, Open and Deposit in
that order, the bank closed, the trip count reached 1, and the run produced
fresh products and XP. The test never presses Start again and never injects
bank rows or receipts. Inputs are the death-recovery inputs, plus
`GATHERER_RELOG_STEP` and `GATHERER_RELOG_FAULT`. The fixture tile and level
come from `GATHERER_RECONNECT_RETURN_TILE` and
`GATHERER_RECONNECT_RETURN_LEVEL`. Run it on Engine L (aubaine or its
44594/1080 relay).

## State-gap and refusal paths

`panel.state-gap-stop-live` runs
`manual_click_live_tests::live_stop_retires_script_walks_and_keeps_the_manual_walk`.
It starts three real script walks and one manual WalkTo. Fleet Stop must retire
the script walks without cancelling the manual walk. It then changes focus,
marks and filters and checks that the retired labels do not return.

The call path starts at `crates/panel/src/manual_click_live_tests.rs:1873-1932`.
The test calls `Session::plan_fleet_action` and `Session::confirm_fleet_plan`,
then waits for the shared result at `:1933-1959`. The shared fleet plan submits
Stop to `Play::script_stop` in `crates/host-play/src/play_scripts.rs:1024`.
That owner retires the published script destination through
`retire_script_run_status` at `play_scripts.rs:114`. The slot loop and script
walk code must not publish an old destination afterwards. The test reads the
shared Fleet projection and checks the manual walk separately at
`manual_click_live_tests.rs:1962-2038`. `BotProjection::stop_eligibility`
(`crates/frontend-core/src/bot_projection.rs:117`) uses the same row facts.

The command and refusal rows use controlled-state headless drivers. A game
connection cannot create an empty focus, advance the UI error clock exactly,
or prove that an unavailable control submits no command. These tests are the
UI-rule alternative to game cells, not a claim of interactive desktop proof.

| Changed paths | Driver proof |
|---|---|
| `frontend-core/src/error_expiry.rs`, `frontend-core/src/lib.rs`, `frontend-core/src/session/commands.rs` | `frontend-core.driver-command-headless` submits through `HeadlessDriver`. Its Stop and refusal regressions are at `crates/frontend-core/src/driver_tests.rs:4182-4556`. `frontend-core.error-expiry-headless` checks timeout, replacement and resolution through the exported error tracker. |
| `frontend-core/src/resources.rs` | `frontend-core.resources-headless` checks that the resource count names in-game clients, not running scripts. |
| `panel/src/debug_panel.rs`, `panel/src/session_catalog.rs` | `panel.session-command-headless` checks debug capability and catalogue command handling through the panel session. `panel.debug-targets-headless` checks target identity changes and the Debug window's saved command state. |
| `panel/src/loadouts.rs` | `panel.loadout-command-headless` runs the form's command-seam actions and the empty-selection refusals (`crates/panel/src/loadouts.rs:962-1005`). |
| `tui/src/commands.rs`, `tui/src/input.rs`, `tui/src/overlay.rs`, `tui/src/palette.rs` | `tui.command-refusal-headless` runs the real key, palette and context-menu dispatch. The gate regression is at `crates/tui/src/bin_tests.rs:7300-7414`. It also captures the message line before and after timeout and resolution at 120x40 and 80x24 (`bin_tests.rs:7076-7214`). Set `LIVE_EVIDENCE_DIR` to retain text and JSON captures. |

These drivers do not prove the visual appearance of the disabled Debug and
Loadouts controls. A visible panel change still needs the operator's headed
check before push. The state-gap cell tests its real game behavior separately.

## Login notice

`frontend-core.login-notice-refused` runs
`a_refused_login_notice_outlives_log_out_and_renews_on_real_retries` in
`crates/frontend-core/tests/login_notice_refused.rs`. Real slot workers log in
to the refused endpoint `127.0.0.1:1` through `HeadlessDriver`; only client
asset startup is bypassed. After the first refusal the test logs the bot out.
The notice must stay in every poll while the bot is logged out and clear at
15 seconds. A second Log in lets the host retry after its backoff, and each
refusal must renew the notice so that it never lapses. The cell takes about
40 seconds of wall clock and needs no game engine.

The headless cells drive controlled host rows through the real poll and the
real front-end widgets. They check the parts a refused endpoint cannot
produce on demand: a queue wait, a successful login, the exact 15-second
boundary on an injected clock, and the drawn panel and terminal text.

| Changed paths | Proof |
|---|---|
| `frontend-core/src/login_notice.rs`, `frontend-core/src/session.rs` | `frontend-core.login-notice-refused` (above). `frontend-core.login-notice-headless` runs the notice clock tests (`login_notice_tests.rs`) and the poll-driven `views::tests::login_notice_*`: Error, Connecting, Queued and Logged out before the timeout keep the notice; a same-text failure renews it; a login clears it. |
| `tui/src/status.rs` | `tui.login-notice-headless` runs the status pane test and the 120x40 and 80x24 capture test `bin::tests::a_login_notice_stands_through_retry_states_and_expires_at_both_sizes`. Set `TUI_CAPTURE_DIR` to retain text and JSON captures. |
| (panel top line) | `panel.login-notice-headless` draws the panel banner and status rows through the sequence above. The `panel/src/app.rs` change also selects the panel cells of its own cover entries. |

## Log out of a retrying login

`frontend-core.logout-retry-refused` runs
`log_out_stops_a_login_that_keeps_retrying_for_the_single_command_and_the_fleet_plan`
in `crates/frontend-core/tests/logout_retry_refused.rs`. A real slot worker
logs in through `HeadlessDriver` to a local listener that accepts each
connection and closes it, so the login fails and is retried with the host's
backoff, and every attempt is counted on the wire. After two attempts the
cell checks that Log out is eligible in every state the retry loop passes
through, then logs the bot out, first with the single command that the panel
button and the TUI key submit, then with the Fleet Log out plan. A bot that
never logged in is skipped. Accepts are counted from the moment Log out is
sent, with no settling period. The requirement is that no new login attempt
starts after Log out, so at most one accept is allowed (an attempt that had
already passed the host's pre-connect check may still open one socket inside
the client connect, `vendor/fr-client-rust/crates/client/src/io/client_stream.rs:760-768,810-811`,
which the client closes at once) and none after it for 20 seconds, longer than
the next backoff step. The cell takes about 65 seconds of wall clock and needs
no game engine.

| Changed paths | Proof |
|---|---|
| `frontend-core/src/bot_projection.rs` (`LogoutEligibility`), `frontend-core/src/slot_view.rs`, `panel/src/app.rs`, `tui/src/app.rs` | `frontend-core.logout-retry-refused` (above). `frontend-core.logout-retry-headless` runs the projection table, the Fleet and Log out marked plans, the poll test and the repeat-guard tests (guard trip, operator Log out then Log in, a worker that ends, a reaped worker). `panel.logout-retry-headless` runs the button gate, the drawn side-panel Log out button, the focused-slot projection and the Fleet window's Log out all. `tui.logout-retry-headless` runs the `u` key, the dim and lit `[Log out u]` button and Fleet Log out at 120x40 and 80x24 (set `LIVE_EVIDENCE_DIR` to retain captures). |

## Saved settings

A saved setting (draw switches, walk and danger permissions, the map-bake
choice, the Quest Paths source, the session log file, notice
acknowledgements) takes effect only from the latest durable preference
snapshot, and a pending or failed save shows at its setting. The cells hold
the disk, fail the write, and check the applied models and the setting's
state through the real seams after `submit` has returned.

| Changed paths | Proof |
|---|---|
| `frontend-core/src/{command,log,log_file,map_bake,prefs,quester_paths,setting}.rs`, `frontend-core/src/session/prefs.rs`, `host-play/src/local_state.rs`, `host-play/src/local_state/frontend.rs`, `panel/src/{fleet_toolbar,log_pane,picker,ui_state,wall}.rs`, `tui/src/{lib,settings,shell}.rs` | `frontend-core.driver-command-headless` runs the held-then-failed table over every saved setting, the A-durable/B-failed case with a second process between, the session-file sink and the failure expiry through `HeadlessDriver`. `host-play.local-state-headless` runs the preference snapshot version test with the rest of the service. `panel.settings-feedback-headless` runs the same sequence through the panel session, the render-all dialog's drawn failure and the cold start. `tui.settings-feedback-headless` runs the popup row at 120x40 and 80x24, its expiry and the cold start. |

## Preferences database

The preferences live in the SQLite WAL state database
`<root>/state/state.sqlite3` (T5.3-S4). These cells have no game-world
fixture: the service, its root-use lease and its maintenance commands are
driven on isolated homes.

| Changed paths | Proof |
|---|---|
| `Cargo.lock`, `host-play/Cargo.toml`, `host-play/src/local_state/{files,maintenance,root_use,sql}.rs`, `host-play/src/{instance_lock,resource_view,walk_permissions}.rs`, `frontend-core/src/{nav_prefs,walk_permissions}.rs`, `api/src/local_state.rs`, `vault/src/{lib,private_file}.rs`, `panel/src/main.rs`, `tui/src/main.rs` | `host-play.local-state-headless` runs the SQL backend, legacy import, per-setting writes, retry/busy, checkpoint and maintenance-command tests. `host-play.{instance-lock,resource-view,walk-permissions}-headless`, `frontend-core.{nav-prefs,walk-permissions}-headless`, `api.local-state-headless` and `vault.private-file-headless` run the module tests of each changed file. `panel.state-recover-binary` and `tui.state-recover-binary` run `state preferences recover --defaults` through each real binary entry on a fresh isolated HOME: it must exit 0 and create the state database (an export on an empty home refuses with exit 1, by design); the selector is the maintenance-command parse test. |

## Essence router call paths

The essence files and the shared `navigation.rs` file select the 289
`nav.essence-289-engine-a` cell and the separate 274 `nav.essence-follow`
cell. The 289 cell runs `script_nav_essence` on revision 289 and Engine A. The
registered `nav_essence` scenario enters the mine through Aubury, latches an
essence session, and follows out through the exit portal
(`crates/scenario/src/catalog.rs:81`, `crates/scenario/src/scenarios/navigation.rs:616-714`).
It passed once on chardonnay Engine A. The receipt is
`LIVE-MAP-1023/fix-r4/nav-essence-engine-a.log`.

The e2e `nav.essence-follow` cell still needs a local 274 engine and a rebaked
274 navigation pack (`crates/e2e/tests/nav_essence.rs:233-255,271-298`). It
does not replace or gate the 289 cell.

| Cell | Router call path |
|---|---|
| `nav.essence-289-engine-a` | `tui-play --live script_nav_essence` runs the registered scenario. It follows Aubury's wizard entry into the mine, sets an `EssenceSession`, then routes back through the exit portal (`crates/scenario/src/catalog.rs:81`, `crates/scenario/src/scenarios/navigation.rs:616-714`). |
| `nav.essence-follow` | The e2e test runs the same scenario in `nav_essence_follow` and needs a local 274 engine (`crates/e2e/tests/nav_essence.rs:233-255,271-298`). |

## Navigation generator inputs

The explicit `not_live` entries for `crates/nav-bake/src/` generator code,
its command-line producer and its embedded `.rs2` templates are not live
runtime paths. They do not exempt a change to the generated navigation
from proof. This includes the Entrana restricted-item list in
`transport/static_routes.rs` and the staged-door and Legends generators.

After a generator change, bake the navigation pack from the composed
generator head, compare the route corpus with the accepted reference, and
run the affected mapped cells with that pack and its matching flags and
sidecars. Classify every changed route as an improvement or justify it from
content. For the Entrana list, run `host.nav-zanaris-entrana`,
`host.sherlock-entrana-walk-arrive` and
`host.sherlock-entrana-content-categories`.

For a batch, do this after the final generator-source merge. An interim
source-only check is not the combined-pack corpus or live proof.

## Offline build metadata

The exact `not_live` entries for `.cargo/audit.toml`, `rust-toolchain.toml`,
`vendor/fr-client-rust/Cargo.lock` and
`vendor/fr-client-rust/rust-toolchain.toml` select audit, toolchain or
dependency checks, not gameplay routes. They retain full CI and vendor
verification. This classification does not replace the required
same-toolchain and same-engine performance qualification.

## Input values

Input names vary with the selected cells; this table documents shared and
task-specific values. Five values are fixed in the map.
The caller must not replace the gather tile, Path, seeds file, or Engine L ports.

| Name | Value or owner |
|---|---|
| `ISOHOME` | Set from local `lab.env` to the absolute `isohome` executable. Selector verification and selected live cells fail before running if it is absent. |
| `BOT_LIVE_NAME_PREFIX` | Choose a unique prefix of 1 to 4 characters for each run. The Sherlock receipt in this round uses `l2r`. See `STANDING-RULINGS.md:33` and `crates/host-play/src/play_bootstrap.rs:67-75`. |
| `LIVE_EVIDENCE_DIR` | Use a fresh per-cell directory outside the throwaway HOME under the current task's evidence root. The no-route test creates its own timestamped subdirectory. |
| `ENGINE_A_DIR` | Set from local `lab.env` to the read-only R289 Engine A client tree when selected cells need it. No host-specific default. |
| `BOT_ENGINE_DIR` | Set to the caller-provided read-only Engine L R289 client tree when required; the Engine L runner accepts it as an override (`COMBAT-PREP-ESCAPE/r3/live.sh:5`). |
| `ENGINE_B_DIR` | R289 client tree. For cells referencing `${ENGINE_B_DIR:?}`, such as `host.npc-hop-engine-b`, the runner reuses a configured `ENGINE_A_DIR` when unset or empty. This fallback does not configure an endpoint: cells that read `WORLD_ENGINE_DIR` at `45594/2080` require an explicit caller `ENGINE_B_DIR` or `WORLD_ENGINE_DIR` override. Other cells receive no `WORLD_ENGINE_DIR` binding. |
| `ENGINE_Q_DIR` | Set from local `lab.env` to the caller's Engine Q tree when selected cells need it. No host-specific default. |
| `ENGINE_274_DIR` | The orchestrator supplies the 274 engine directory when it starts the 274 service. This value is not set in this map round. |
| `NAV_PACK_289` | The v19 pack that `tools/local-data/build.py` writes, `target/local-data/nav/289/274bot.navpack` in the repository under test. `run_cells.py` uses it when the variable is unset. The stored v17 and v18 reference packs are refused by the current reader. Final-producer combined-pack cells use the qualified batch pack with its full hash in each receipt. See `STANDING-RULINGS.md:16`. |
| `NAV_FLAGS_289` | The matching `target/local-data/nav/289/274bot.navflags`. `run_cells.py` uses it when the variable is unset. |
| `WORLD_GAME_PORT` | The map fixes the no-route cell to Engine L's game port, `47594`. |
| `WORLD_HTTP_PORT` | The map fixes the no-route cell to Engine L's HTTP port, `3080`. |
| `NAV_SNAPSHOT_ROOT_289` | Set to the read-only decoded snapshot that `isohome` exposes as `BOT_NAV_SNAPSHOT_ROOT`; there is no home-directory fallback. See `AGENTS.md:149`. |
| `NAV_PREREQ_RUNNER` | Caller-provided path to the navigation-prerequisite runner script, required by the `host.prereq-*` cells. |
| `BOT_CACHE_DIR` | Make a fresh copy of the selected engine's `data/pack/client` at `<LIVE_EVIDENCE_DIR>/cache-289`. The Quester helper copies this source into its isolated run cache. |
| `CATALOG_ROOT` | Set to the local `rs2b0t` checkout root through `--catalog-root` or local `lab.env`; there is no host-specific default. |
| `RS2B0T_CATALOGS_ROOT` | Parent directory containing the frozen `rs2b0t-<commit>` checkouts used by the ignored catalog-schema tests. Set from local `lab.env`; there is no repository-relative fallback. |
| `CLIENT_UNPACK_DIR` | Use a fresh writable directory at `<LIVE_EVIDENCE_DIR>/client-unpack`. Do not use the operator's real HOME. |
| `PANEL_LIVE_HOME` | Use a fresh throwaway HOME below the caller-configured `ISOHOME_ROOT`; do not use the operator's real HOME. |
| `GATHERER_WC_TILE` | The map fixes `3197,3209,0`, backed by the R289 normal-tree placement `maps/m49_50.jm2:5342` (`crates/api/data/game-data/289/gathering.json:17173-17190,38398`). It is outside LocationAuto's `AUTO_NEXT_TILES` (`crates/host-play/tests/gatherer_live.rs:107`) and stump fixture (`:197-243,5791-5812`). The caller does not choose it. |
| `QUESTER_PATH` | The map fixes `cook`, `sheep`, and `prince` for the Cook, sheep-spinning, and Prince-production cells. The caller does not choose it. |
| `QUESTER_SEEDS` | The map points to the committed Cook, sheep-spin, and Prince-production seed files in `crates/host-play/tests/fixtures/quester-path/`. Run the command from the repository root. The caller does not supply seed data. |
| `QUESTER_PATH_DIR` | Set to `${PWD}/crates/script/paths/289` from the composed repository root. The Zanaris Path source must be merged into the tested head. Do not substitute an unmerged external Path checkout. |
| `NAV_PACK_274` | The matching `target/local-data/nav/274/274bot.navpack`. `run_cells.py` uses it when the variable is unset. The orchestrator supplies this path to `nav.essence-follow` when it starts the 274 service. |
| `BOT_UNPACK_DIR` | Use a fresh writable unpack directory at `<LIVE_EVIDENCE_DIR>/client-unpack`. This can be the same path as `CLIENT_UNPACK_DIR`. |
| `GATHERER_ENGINE_DIR` | Use the caller-provided read-only client tree for the 600 ms Engine L service at `47594/3080`. |
| `GATHERER_TICK_EVIDENCE` | Each of the five native tick cells writes to a fresh, nonexistent absolute path below its `LIVE_EVIDENCE_DIR`; the map assigns a distinct subdirectory per cell and pass. |
| `DEPS_BATCH_025_PCM_CORPUS` | Required pinned corpus supplied by the approved parent runner. Do not substitute synthetic or alternate inputs. |
| `DEPS_BATCH_025_PCM_FIXTURE_DIR` | Required frozen fixtures supplied by the parent runner, which hashes them before the version matrix. |
| `DEPS_BATCH_025_PCM_CAPTURE_DIR` | Derived output `<LIVE_EVIDENCE_DIR>/midi-pcm-capture`, fresh for each cell/pass; the map sets it inline. |
| `DEPS_BATCH_025_PCM_BASELINE_DIR` | Optional earlier capture directory. Leave unset unless an approved baseline is supplied; comparison is bit-exact and applies no tolerance or normalization. |


The ignored frozen-catalog identity and schema checks require
`RS2B0T_CATALOGS_ROOT` to name the parent directory containing the historical
`rs2b0t-<commit>` checkouts. The path is caller-owned and is not inferred from
the repository.
Run commands from the repository root. Keep writable cache and unpack paths in
fresh run directories. `AGENTS.md:149` requires a throwaway HOME for product
runs and `isohome` exposes the read-only navigation snapshot.

## Script surface boundary

The exact core paths beside `script-js/src/runtime/**`, `script-js/src/materialize/**` and `script-js/src/library/**` share the external-script
start, snapshot, tick and Stop boundary. They do not add a second loader.

The canonical host declaration, declared catalog producer and generated runtime
surface use the same script-load, runtime-load and Jive cells.
The runtime cells exercise the consumer boundary.
They do not replace declaration freshness checks.
The full `script-js` suite owns `declared_surface_matches_generator`.

| Cell | Call path |
|---|---|
| `host.script-runtime-load` | `script_api_live::runtime_cell` starts a compat `LoopingBot` through `Play::script_start_load`, `SlotScript::start_surface` and `JsSurfaceFactory::spawn` in `script-js/src/surface.rs`. It observes a real tick, then Stop and physical retirement. |
| `host.api-gather-wire-shadow` | The Luau Gatherer request enters `SlotScript::start_api_gather`. Its start tick also queues a gameplay row: the seat rejects exactly that row while Gather owns the foreground and delivers the non-gameplay start beside it. A forced reconnect keeps the public token and the published counts. A manual walk then ends the session, and the terminal that reaches the script bears the same token and retains the pre-reconnect counts. A second phase on the same Play runs a compat sender and a compat `BroadcastChannel` receiver on two real accounts. The sender keeps the foreground with an in-flight `Quests.journal` read. One tick after the host admitted the read, one batch carries a gameplay row (`Input.walk`) and a channel post. The seat rejects the row (`SlotMetrics::dropped` moves by exactly one after admission) and the broker still delivers `{ proof: 'live' }` to the receiver. The cell id keeps its old name; the retired JS v2 wire shadow is not part of it. |
| `scenario.auto-fighter-mage-live` | The registered `auto_fighter_mage` scenario starts the catalog AutoFighter with Fire Strike. Its `Autocast.arm` call enters the Rust `Autocast` family and its observation accessor. |
| `host.script-progress-journal` | `journal_cell` runs a Luau script that reads Romeo & Juliet twice via `api.questProgress`. The second read is triggered by `script_post_settings_fenced`; the progress requests enter `SlotScript::start_api_progress`. The cell compares the closed-journal stamps and verifies that the quiet paint lease ends. |
| `host.script-compat-journal-twice` | `compat_journal_twice_cell` loads a compat `LoopingBot` that awaits `Quests.journal('Romeo & Juliet')` twice in a row. The reads go through the compatibility journal machine and `CompatJournalLease`; each read's token and work generation are the key of its auto-run hold (`SlotScript::script_interaction_wait`). The Driver trace must hold two ordered open and close transactions (`IfButton`, `CloseModal`, `IfButton`, `CloseModal`), so a cached second answer fails. |
| `host.script-compat-teleport` | `compat_teleport_cell` loads a compat class that awaits `Game.teleport('Varrock')`. The seed is Magic 25 with one fire and three air runes. With no law rune the call answers false and the Driver trace holds no cast request. After the cell gives one law rune, the call answers true: Magic XP rises, the tile changes, the three runes are spent, and the trace holds exactly one `IfButton` for component 1164. It crosses `Teleport::begin`, `spell_check::proved_unmet`, the shared `api::spell_requirements` core, and the world type the slot posts at `JsSurfaceFactory::spawn`. |
| `host.seat-live-world-switch` | `run_world_switch_restart_cell` starts a Luau `api.gather.run` and switches worlds deliberately while the seat holds the admitted Gather session. The non-kept session reset must leave no live session, completed result or reserved release in the seat, and the old Gather page must be gone. A second Luau generation then runs the same Gather request to a real yield. It crosses `GameplaySeat` in `script/src/native/seat.rs` and the slot's session boundary in `script/src/slot.rs`. |

Classify compiler-only or test-only changed hunks in the task report when
they have no game behavior to exercise. Keep their compile or test proof.
Do not hide a whole production file in `not_live` for such a change.

Exact core rows use named headless commands for workspace registration,
selected-cache facts and controlled host scheduling states. Those commands
are not game witnesses. In particular, revision-274 quest facts do not prove
revision-274 gameplay.

`host.quest-watch-seed-engine-q` proves only the unstarted seed, bank, relog
and final logout. It does not start or qualify the campaign quest. Its speed
helpers have controlled tests; Engine Q speed changes remain forbidden.

Navigation positives intended to prove the composed head must use its
canonical local-data output and matching revision-keyed pack, flags and
sidecars from `tools/local-data/build.py`. Retain the exact build receipt with
each run; a stale or unbound artifact cannot substitute for that proof.
Reference-v18 remains valid only for cells classified as ordinary or
reference-contract in the input table. This is artifact provenance, not a
quest-family identity claim. Keep the semantic quest gates and positive
arrival/door cells below; pack identity does not replace their in-game evidence.

## BATCH-029-INT release integration

These rows supplement the existing runtime witnesses. They do not replace the
real bank, Gatherer, Quest, GPU or navigation cells.

| Cell(s) | Evidence and limit |
|---|---|
| `host.nav-assets-headless`, `host.nav-bundle-274`, `host.nav-bundle-289` | The module test covers resource-layout rules. The two ignored integration tests stage canonical final-head local-data outputs for each revision into a per-pass `BOT_NAV_RESOURCE_DIR`, decode pack, flags, reach, canlight and POI resources, then bind through the ordinary `Profile` path. These are staging/decoder proofs, not gameplay evidence. |
| `host.map-bind-headless`, `host.map-cache-headless`, `host.profile-config-headless`, `host.session-profile-headless`, `host.public-worlds-headless` | Run the changed map binding/cache and profile selection/public-world tests. These controlled tests do not create game state. |
| `nav.planner-canlight-headless`, `nav.map-contract-headless`, `nav.planner-producer-headless`, `nav.planner-pack-sidecars-headless` | Exercise the planner's map contracts, format/identity/POI producers, sidecars, canlight and producer modules. These are controlled Rust tests, not navigation runtime witnesses. |
| `panel.walk-map-headless`, `frontend-core.map-walk-headless` | The panel cell exercises its walk-map module; the existing frontend-core cell remains the controlled real `Play`/map-arm flow. Keep the existing headed GPU and navigation runtime cells separate. |
| `script.native-services-headless`, `script.native-equipment-headless`, `host.quester-qualified-priest-engine-q` | The service test borrows real native actions and checks owner authority; it is not synthetic JavaScript coverage. The equipment state-machine tests are paired with the real Priest Path, which executes its amulet equip step. |
| `host.gatherer-fly-tick`, `host.gatherer-net-tick`, `host.gatherer-mine-iron-tick`, `host.gatherer-oak-tick`, `host.gatherer-tick-refused-rune` | Each ignored cell uses Engine L and the native tick-cycle driver. The four positive cases require observed gathering cycles; Rune is the explicit no-gain refusal. Use a distinct fresh evidence path per cell/pass. |
| `scenario.gatherer-live` | The existing registered Gatherer scenario remains a separate real script/runtime witness and compiles the scenario manifest; the native tick cells do not replace it. |
| `host.paired-core-watch-headless`, `tui.live-duel-arena-pair-core` | The watch suite is controlled evidence only. The TUI cell runs the registered two-account Duel Arena scenario with `--pair-core` and is a real paired runtime witness; it is distinct from the one-account `host.api-pvp-duel` cell. |
| `vendor.midi-pcm-differential` | Runs the ignored production PCM capture against the pinned DEPS-BATCH-025 corpus and frozen fixtures, with an optional approved baseline. It records raw PCM and compares bits without tolerance, normalization or clipping. |

The staged bundle cells require canonical `target/local-data/nav` assets for
both revisions, generated from the final composed head with the local-data
procedure above. `BOT_NAV_BUILD=skip` is not valid for these two cells.

The PCM cell uses its shared frozen fixture directory as an input and a fresh
capture directory per pass. A baseline is optional; do not invent corpus
assets, fixture hashes or acceptance tolerances.

The paired TUI scenario mints both account names from its unique
`BOT_LIVE_NAME_PREFIX`; it is not a paired quest/trade cell and needs no
partner-prefix input.

## Background work health

`script.work-admission-headless` controls a native step and the monotonic clock.
It proves that a slow returned step permits later work, that shutdown reports
an unreturned worker, and that panic and start failure keep their conditions.
It also consumes a completed terminal before an uncontained cleanup panic,
then checks that the worker exits and releases its retained resource custody.
These states cannot be created by game content. `panel.headed-nav-script`
complements this proof with real profile and cache preparation before the live
script starts.

## Add a cell

1. Write and run the live cell against real game content. Do not seed the target resource or entity.
2. Add one `[[cover]]` row for the narrowest product paths the cell exercises.
3. Add each cell as `name|command` in that row's `cells` array. Keep the command exact.
4. Add test-only files to `[not_live]`, not `[live]`.
5. Run the tool on the change. Confirm that it lists the new cell and no changed live path remains uncovered.

Use the Rust module names from `cargo test ... -- --list` for exact selectors.
A `#[path = "compat/dialog.rs"] mod dialog` declaration names `dialog::...`,
not `compat::dialog::...`. The source directory is not a module prefix.
A zero-test selector is not proof, even when Cargo exits successfully.

An explicit exception in `not_live.exceptions` keeps a path live only when it
also matches a live glob. Add the cover row for that path.

The scenario registry and nightly cell lists are separate from changed-path matching. Inspect them with:

```sh
python3 -B tools/nightly/run_nightly.py --list
```

## Controlled legacy adapter limits

`compat.dialog-combat-close-adapter` and `compat.make-x-clock-adapter` are
**adapter proof, not a game witness**. No catalog script reaches these branches
in a fixed-deadline cell. The first test checks the legacy dialogue result for
combat with a visible NPC or player targeting this account, unrelated targets,
and self-damage without an attacker. The second checks the legacy Make-X
count-open, count-close and menu-close deadlines. Native Mordred dialogue and
native Sheep spinning do not exercise these adapters.

Keep both limits in the W6 report. W5 also adds its direct makeOne game cell;
that cell does not prove the Make-X count/menu waits. The retained **3 s / 3 s /
5 s wall-clock waits** in `compat/production.rs` are an open item for the compat
track, in the same class as its queued `WaitChoiceAck` and Main-doc 3000 ms
waits. That track must count these waits in observed ticks. This mapping does
not fix or retire the timing debt.

## Run cells

The runner uses the command from `map.toml`. It does not duplicate per-cell commands.
Use `live_map.py run` so one tool lists and runs cells. `run_cells.py` holds the
run logic and imports `live_map.py`. This split keeps listing stable while the runner
evolves. No `map.toml` schema change was needed. Every current cell is one shell
string with `name|command`. Port choice stays in the runner by rewrite, not in the map.

```sh
python3 -B tools/live-map/live_map.py run --repo <lab clone> \
  --cells frontend-core.driver-command-headless,host-play.local-state-headless \
  --prefix lcr --evidence /path/to/evidence --passes 1

python3 -B tools/live-map/live_map.py run --repo <lab clone> \
  --diff BASE..HEAD --prefix lcr --evidence /path/to/evidence --passes 3 \
  --engine-game-port 44594 --engine-http-port 1080 \
  --quest-game-port 44694 --quest-http-port 1180

python3 -B tools/live-map/live_map.py run --repo <lab clone> \
  --cells host.script-runtime-load,panel.state-gap-stop-live,nav.route-search-live \
  --prefix lcr --evidence /path/to/evidence --passes 1 \
  --engine-game-port 47594 --engine-http-port 3080 \
  --catalog-root "${CATALOG_ROOT:?set CATALOG_ROOT in your local lab.env}" \
  --unpack-source "${NAV_SNAPSHOT_ROOT_289:?set NAV_SNAPSHOT_ROOT_289 in your local lab.env}"
```

The runner refuses to start when the clone has uncommitted tracked changes. It runs
cells one at a time and never stops on a failure. Populate `<cell>/cache-289` with
the copied cache seed. For each pass, the runner copies that seed without symlinks
to `<cell>/passN/evidence/cache-289`. This copy is `BOT_CACHE_DIR`, inside that
pass's `LIVE_EVIDENCE_DIR`; writes in one pass do not change the seed or another
pass's cache. The runner also creates per-cell unpack dirs and a kept panel home.
It sets `BOT_LIVE_NAME_PREFIX`, `BOT_NAV_BUILD=skip`,
`WORLD_GAME_PORT`/`WORLD_HTTP_PORT` from the selected engine ports. Explicit caller
engine and nav paths take precedence over the repository's `target/local-data` defaults.
It sets `ISOHOME_DIR` to `<LIVE_EVIDENCE_DIR>/home`
for each cell and pass, so `isohome` keeps `HOME` under `BOT_EVIDENCE_DIR`
(`crates/host-play/tests/script_api_live.rs:503-507`). Panel cells override this
with the inline `ISOHOME_DIR=${PANEL_LIVE_HOME:?}` in the map command. Quest cells use the quest ports and set
`QUESTER_SPEED_RESTORE=0`. The runner leaves `QUESTER_TICK_MS` unset and refuses
any cell whose command sets it. Engine Q stays at 300 ms; never send `::speed`.
It rewrites inline `_GAME_PORT`, `_HTTP_PORT`, `--port`, and `--http-port` values
to the selected ports.
`ISOHOME` comes from the host wrapper where the map command names it. Each cell runs
by `bash -lc` from the repo root.

Cells that run two real accounts (`host.quester-jonny-stand-engine-q`,
`host.quester-partner-trade`) use `${BOT_LIVE_PARTNER_NAME_PREFIX}`. Pass the
second account's prefix with `--partner-prefix` (1 to 4 characters, different
from `--prefix`; for example `--prefix b29 --partner-prefix b2q`). When the flag
is absent the runner reads the `BOT_LIVE_PARTNER_NAME_PREFIX` variable, and it
refuses to start a two-account cell with neither. It still sets the primary
prefix from `--prefix`.

For batch proofs that require the composed head, use its canonical pack and
matching flags/sidecars with the local-data build receipt (the runner's default
is the repository's own `target/local-data/nav`). This identity requirement is
artifact provenance, not quest-family binding.

Use `--catalog-root <path>` for the local `rs2b0t` checkout root. The flag is
required when any selected cell uses `${CATALOG_ROOT}`. The runner exports it as
`CATALOG_ROOT` and refuses to start without it. Use `--unpack-source <path>` for
the revision decoded unpack directory. The flag is required when any selected
cell uses `${PANEL_LIVE_HOME}`. For each such cell and pass the runner copies the
source tree (never a symlink) to `panel-home/.274bot/unpack-289`, as the panel
live test expects (`crates/panel/src/manual_click_live_tests.rs:77-90`). The copy
runs once per panel home and the receipt records it as `unpack_source`
(`<source>#<hash>`).
The merged `live-port-env` repair (`8b9e84e2691d`) makes its covered live tests
read the selected ports through `live_ports`. The runner does not rewrite
ports embedded in Rust code. The five Engine B sites left outside that repair
retain their 45594/2080 contract; changing them needs a separate brief.
Non-quest lab cells use Engine L. On aubaine the 44594/1080 defaults reach Engine L
through the relay. On chardonnay pass `--engine-game-port 47594 --engine-http-port 3080`
(the forwarded Engine L) and never use 44594/1080 there. Quest cells use Engine Q.

Each cell and pass writes `passN/cell.log` and `passN/receipt.txt` with `cell`, `pass`,
repo `head`, `command`, `start_utc`, `end_utc`, `exit_code`, `log`, `evidence_dir`,
`isohome_dir`, plus `catalog_root` when `--catalog-root` is set and `unpack_source`
when the cell stages a panel unpack. The runner prints a
summary table and writes `summary.txt`. The table lists `cell`, `pass`, `exit`, `seconds`,
`start_utc`, `end_utc`, and `log`, followed by one `command`, `start_utc`, and `end_utc`
line per cell and pass. A non-zero exit means at least one cell failed.

### Support proof boundaries

`api.hostlog-write-headless` passes a failing writer to the logging sink. It
checks that the write does not panic. This is process logging proof, not a
game witness or a full API-suite pass.

`panel.profiles-close-headless` drives the panel facade: Cancel without a
form is refused and leaves the list open; window close with no form or a
clean form succeeds. Main's headed Profiles check is still required.

The existing `host.survivable-admission` cell covers the selected-port helper
because its real profile reads both `live_ports` functions. Run it through
the shared runner with the selected Engine L ports. `bank_npc_live.rs` is
test-harness-only: `host-play/src/lib.rs:634-635` gates it to tests or both
`live-harness` and `test-support`. Its endpoint assertion/receipt change is
not shipped game behavior.

For Fleet order captures, set `TUI_CAPTURE_DIR` while running the TUI test
`bin::tests::alt_keys_reorder_the_saved_load_order_and_the_drawn_table`.
It checks the moved table at 80x24 and 120x40 and writes text plus coloured-cell
JSON under `<TUI_CAPTURE_DIR>/fleet-order`. The proof records the saved and
drawn order after the real Alt+Down key path. This is controlled UI proof,
not a game witness or a per-bot memory measurement.

### BATCH-P proof scope

The memory-profile cells are controlled contract tests, not live capacity
measurements. The scatter test prepares ten slots and checks both active and
idle workloads with `stress50` and `stress50-full`; it does not measure fifty
running clients. The Chicken bank boundary and the twelve
`chicken_bank_oracle_` cases are controlled proof. The separate
`scenario.chicken-killer-bank-live` command must prove real combat, fresh
loot and deposit, return, and further work.

The W6 memory workload modules share the controlled memory contract selector.
It covers scenario names, paired counts, explicit unused controls and field types.
It is not the gameplay or memory proof for those workloads. The separate
candidate-only lab lanes must exercise the real Priest page, object caches,
native trade, native API owner and repeated routing. The existing V8 unit test
provides the fast-properties invariant. The measured binary keeps shipped V8
settings and does not query intrinsics.

The bank-memory owner cell uses its real local-state service tests. In this
batch the changed code is the private saved-hint fixture. The cell is controlled
state-service proof, not a gameplay or trade witness.

`scenario.boat-fare-retry-live` runs the same three real cases in order:
`boat_fare_v1_ts`, `boat_fare_far_start_v1_ts`, and
`boat_fare_reconnect_v1_ts`. Each uses the caller's explicit engine, pack and
navflags, and its own `<LIVE_EVIDENCE_DIR>/<case>/home`. The first failing
case stops the command. Export `ENGINE_A_DIR` for the selected Engine L root
(the name is historical), and the matching `NAV_PACK_289` and
`NAV_FLAGS_289`. Record the engine identity before the live command.

### Queued tooling item: nightly supplied-pack reuse

Status: **queued**; no nightly-runner change is part of this batch.

`run_nightly.py` drops the inherited nav environment
(`tools/nightly/run_nightly.py:1893-1898`, `tui_cmd:1992-1997`), so nightly
cells rebake instead of using a given pack. `NIGHTLY_NAV_FIXTURE` supplies
CI lanes, not those live CLI invocations. Until the nightly tool can use the
selected pack, the fare map row calls the existing CLI directly. This is a
validation-tool limit, not a change to the product's route behavior.

### Map and snapshot coverage boundaries

`frontend-core.map-walk-headless` runs the full frontend library with the
selected pack, navflags and engine paths, with `LIVE` unset. Its real-seam
test is `group_walk::tests::frontend_owned_map_staging_arms_the_real_profile_bound_play`:
`OperatorSession::walk_map_context` creates the frontend context;
`WalkMap::confirm_walk_plan` stages its selection; then
`OperatorSession::confirm_marked_walk` calls `Play::map_walk_group`.
The test uses a real profile-bound `Play` and verifies its actual walk arms.
Only the game client is absent. The same suite checks typed incomplete-search
details and retention of a failed walk's destination. This is controlled
contract proof, not a real budget-exhausted live walk or an arrival witness.

The snapshot, optional FlatBuffer field and native observation paths share
the existing wire-shadow, runtime and dialog-close-adapter cells. Those
declarations do not turn the adapter into a live combat-close witness.
Actual changed dialogue cells and final three-pass coverage remain required.

`crates/nav-planner/examples/route_parity.rs` is an offline real-pack
diagnostic example, not a product runtime. Its exact `not_live` classification
does not waive the release corpus, changed-route comparison or final combined-pack
qualification.

