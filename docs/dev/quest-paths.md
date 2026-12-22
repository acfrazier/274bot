# Quest paths for contributors

> **Who this is for:** you maintain the Quester, its quest guide format or its step handlers. You read Rust. For the author format, see [Write a quest guide for the Quester](../scripting/quest-guides.md). For the card's settings and status, see [Quester queue and provisioning](../api/script.md#quester-queue-and-provisioning).

## Layout

| Path | What it holds |
| --- | --- |
| `crates/script/paths/289/<id>.json` | One authored guide per quest for revision 289. Each file is one `QuestDoc`. |
| `crates/script/paths/path.schema.json` | The generated JSON Schema for `QuestDoc`. |
| `crates/script/src/quester/` | The Quester card, document types, validation and executors. |
| `crates/script/src/quester/registry.rs` | `BUNDLED_289`, the table of guides compiled into the binary. |
| `crates/script/src/quester/schema.rs` | `QuestDoc`, `QuestSequence`, `QuestStep`, `SkipCondition` and the other document types. |
| `crates/host/tests/quester_pilots_live.rs` | Live Engine Q pilots and the one-quest sweep. |

The guide format is a data contract. A guide holds choreography only: which NPC to talk to, which tile to reach, which items to get. The shared machines (`acquire`, `prep`, `bank`, `nav` and `combat`) do the work, and the executors in `quester/` adapt them to the eight step verbs plus `widget`, `wait`, `repeat` and `call`.

## From file to run

1. `registry.rs` parses every `BUNDLED_289` entry into a `QuestDoc` once, behind a `LazyLock`, and expands `macros` into the sequences with `expand_doc_macros` (`exec_repeat.rs`). A bad bundled file panics at first use.
2. `card.rs` registers the `Quester` card. `prepare` reads the `quests` setting, calls `load_quest` (a `<folder>/<id>.json` file wins over the bundled one) and runs `QuestDoc::validate` from `schema_validate.rs`.
3. `runner.rs` drives the queue. It runs the preflight from `QuestDoc::to_preflight_spec`, reads progress through `runner_progress.rs`, resumes from `journal_markers` with the journal machine in `crates/script/src/quest_journal/`, then walks the matching sequence step by step.
4. `exec.rs` turns each `QuestStep` into a `StepExec`. The `exec_*.rs` files hold the verb executors, `combat.rs` and `combat_helpers.rs` hold the fight step, `custom*.rs` hold the puzzle handlers and `passive_eat.rs` eats outside combat.
5. `ui_state.rs` publishes the per-account snapshot that the panel and TUI draw (`crates/frontend-core/src/scripts/quester_ui.rs`, `crates/panel/src/quester_window.rs`).

## Add or change a guide

1. Write `crates/script/paths/289/<id>.json`. The `id` equals the file stem.
2. Add the file to `BUNDLED_289` in `registry.rs`, in alphabetical order, with `include_str!`.
3. Run the schema test. It fails when the directory and the table differ:

   `cargo test -p script --features path-schema --test path_schema`

4. Run the loader and validation tests: `cargo test -p script quester`. The bundled-guide test in `schema_tests.rs` validates every pilot guide against real game data.
5. Check one guide against the schema when you want editor-grade feedback:

   `npx --yes -p ajv-cli@5.0.0 ajv validate --spec=draft2020 --errors=text -s crates/script/paths/path.schema.json -d crates/script/paths/289/<id>.json`

6. Prove the guide live on Engine Q with `live_quest_by_env` (see [Live pilots](#live-pilots)).

`tools/game-data/extractors/prereq-journal-keys.test.ts` also reads `paths/289/`. Keep file names and ids stable.

## Add or change a step verb or field

1. Edit the `QuestStep` variant in `schema.rs`. Every field outside the required ones needs a `#[serde(default)]`, and the types use `deny_unknown_fields`.
2. Validate the new field in `schema_validate.rs`. A bad reference must fail at Start with a message that names the guide, sequence and step.
3. Start the step in `exec.rs` and implement it in the matching `exec_*.rs` file. Return `Blocked` for a failure that `rewind_to` may retry. Return a transient error for a wait.
4. Regenerate the schema and update the guide page.

A custom puzzle handler needs three edits: add its name to `VALID_CUSTOM_HANDLERS` in `schema_validate.rs`, add a `CustomExec` variant in `custom.rs` and write the executor in its own `custom_<name>.rs`.

## The JSON Schema

`schema.rs` derives `schemars::JsonSchema` on `QuestDoc` and the types it contains, behind the `path-schema` feature of the `script` crate. The feature keeps `schemars` out of normal builds. The Cargo manifest marks the `regen_path_schema` example and the `path_schema` test with `required-features`, so a build without the feature skips both.

`render_path_schema` sorts every object key, so the output does not depend on whether `serde_json` keeps insertion order in the current feature set. The `regen_path_schema` example writes it to `paths/path.schema.json`:

`cargo run -p script --features path-schema --example regen_path_schema`

`path_schema_matches_generator` in `crates/script/tests/path_schema.rs` fails when the checked-in file is stale and prints the command above. `every_guide_file_is_bundled` fails when a file in `paths/289/` is missing from `BUNDLED_289`, or the reverse. The nightly gate builds with `script/path-schema`, so it runs both tests.

## Tests

| Test | What it covers |
| --- | --- |
| `crates/script/src/quester/schema_tests.rs` | Bundled pilot guides parse, validate and compile a preflight; stage matching; per-account UI state; card registration. |
| `crates/script/src/quester/exec_tests.rs` | The runner against scripted snapshots. |
| `crates/script/src/quester/exec_repeat_tests.rs` | Macro expansion and `repeat` steps. |
| `crates/script/src/quester/exec_interact_tests.rs` | The interact executor. |
| `crates/script/tests/path_schema.rs` | The checked-in schema and the guide table. |

Run `cargo test -p script quester` for the fast set.

## Live pilots

`crates/host/tests/quester_pilots_live.rs` runs the Quester against a local Engine Q (game port 44694, HTTP port 1180). The tests are `#[ignore]` and need `LIVE=1`, the `live-harness` and `test-support` features and the shared helpers in `crates/host/tests/common/quester_live.rs`.

- The `live_pilot_*` tests start from a bare account and prove one quest each: the hunt shortage block, Cook's Assistant, Pirate's Treasure, Elemental Workshop, Dragon Slayer with neural combat and the Underground Pass grid. `live_wave1_queue_runemysteries_doric` proves a two-quest queue.
- `live_quest_by_env` runs one bundled guide. Set `QUESTER_QUEST=<id>`. Optional variables are `QUESTER_DEADLINE_SECS` (default 900), `QUESTER_ALLOW_WILDY=1` and `QUESTER_COINS=<n>`. The test seeds the account's bank and coins from the guide's `items`, `food_hp` and `extra_coins`, and adds combat gear when the guide has a fight.

The cells in `tools/live-map/map.toml` call these tests with `--exact`. Run them through `tools/live-map` so the evidence directory, name prefix and engine settings come out right.
