# Build 274bot from source and run the tests

> **Audience:** contributors who build 274bot with Rust. If you only want to
> use 274bot, download a package and follow [FIRST-START.md](../../FIRST-START.md).
> This text moved here from the README; only relative links changed. See also
> [CONTRIBUTING.md](../../CONTRIBUTING.md).

## What it is

A Rust bot host over the bot-host client fork. One OS thread per `Client` on a 20 ms loop, shared unpacked type tables, a login FIFO, AES-256-GCM vaulted profiles, and an agent API (snapshot → query → interact → settle). **`panel-play`** is the first-class operator window (ImGui over a panel-owned winit + wgpu loop): profile picker, status, WalkTo picker, game blit, click-through capture, MultiBox rail/grid, script chrome, `--live` harness. **`tui-play`** is the same `Play` session with raster Off (ratatui; VPS-cheap). **`host-play`** is the headless CLI over the same kernel. A host-scoped **random-event guardian** Talk-to + continues the five dialog randoms (toggle default on).

The headed client draws with a **wgpu GPU** renderer in the submodule (CPU Pix3D is `BOT_CPU=1`). Nav is a baked collision + transport pack (`crates/nav-planner`, magic `274V`, version byte **18**; v17 and older are `BadVersion` and must be rebaked), Dijkstra router (`crates/nav-planner`), and pollable `Traveller::follow` (`crates/nav-executor`) driven from WalkTo and from scripts. Compiled script cards tick on the `PLAYER_INFO` edge; loaded JS/TS runs in an isolate with the host compatibility prelude. The compiled cards in-tree are **Quester**, **Gatherer** and **Sherlock** (see the [README](../../README.md)) — WalkTo itself is host nav, not a farming script.

## What it is not

- No hosted product, no official anything: **not** Jagex, **not** official Lost City, **not** Fairy Ring, **not** a file-port of rs2b0t (rs2b0t’s chrome is mimicked in the panel; the code is our own).
- Do **not** push `Fairy-Ring/FR-client-rust`. The live client branch is **`multirev-bh-modular`** (renamed from `r274-bh-modular` on 2026-10-10); tags `274bot-<version>` mark the client each release shipped with. `r274-modular` is the same refactor without bot-host hooks. `r274-bothost` is the pre-modular fork.
- Still no bot action API inside `client`. Packet timing and `doAction` stay Java-shaped. Client MIT/NOTICE stay in the submodule.
- This tree ships **no Jagex assets**; you bring your own local engine and pack cache.
- Not a foreign JavaScript runtime or an extra JSON host wire: the only JS ↔ Rust isolate wire is FlatBuffers. Behavior, config and fail-closed helpers live in Rust; the shim is thin coercion/marshaling.

## Quick start

```bash
git clone --recurse-submodules https://github.com/acfrazier/274bot.git
cd 274bot
```

Set `ENGINE_DIR` to your local engine root, or pass `--engine` on the command
line. The command-line value wins over `ENGINE_DIR` and a saved profile path.
On first `maininit` the client GETs `/crc` and jag files from the engine HTTP
and retains the checked JAGs plus decoded snapshots under the revision unpack
root; later boots revalidate and reuse them. See [FIRST-START.md](../../FIRST-START.md)
for the retention layout.

Stock Lost City Server uses the **Java default login RSA key pair** for local — no key bake. If you rotated `private.pem`, login reads the public half from `$ENGINE_DIR/data/config/private.pem` (or `LOGIN_RSAN` / `LOGIN_RSAE`).

```bash
export ENGINE_DIR=/absolute/path/to/engine

# The vault passphrase is never read from the environment or the command line:
# the panel asks in its unlock window, host-play and tui-play ask on the terminal.
# Prefer an explicit profile. Example: local 289 engine.
cargo run --release -p panel --bin panel-play -- --profile local-289
# Local 274: set ENGINE_DIR to the 274 engine root for this build/run.
# BOT_NAV_REVISION=274 cargo run --release -p panel --bin panel-play -- --profile local-274

# CLI: run one or more vaulted profiles (missing users, including the default
# test user, are created with a fresh random game password).
# Asks for the vault passphrase on the terminal; a new vault asks twice.
cargo run --release -p host-play -- --profile local-289 --user test

# TUI: same vault, raster Off (no GPU). Its `--user` only selects a profile
# already in the vault (the host-play run above created `test`); it creates
# none. Same passphrase prompt; from a script use
# `printf '%s\n' "$PASS" | tui-play --vault-pass-stdin ...` (see docs/api/vault.md).
cargo run --release -p tui --bin tui-play -- --profile local-289 --user test

# Headed live (no vault passphrase: it makes a throwaway vault): FAIL+exit 1
cargo run --release -p panel --bin panel-play -- --profile local-289 --live null_raster
# Nav execute corpus (selected profile's engine; unique live account):
# cargo run --release -p panel --bin panel-play -- --profile local-289 --live script_nav_routes
# Headless twin (needs a local-274 engine on 127.0.0.1:43594): LIVE=1 cargo test -p host-play --test null_raster -- --ignored --test-threads=1

# Headless RSS ladder (needs a local-274 engine on 127.0.0.1:43594; all slots Null / set_draw=false). One N per process.
# Prints rss=…; does not fail on size. Not a Started-JS isolate ladder.
LIVE=1 RSS_N=1 cargo test -p host-play --test rss_ladder -- --ignored --test-threads=1 --nocapture

# 50-bot RAM watch (cap-only; Game 50 fps; rail skip-paint; 10 min; local engine)
cargo run --release -p panel --bin panel-play -- --profile local-289 --live stress50
# 50-bot full-rate Game + sidecar (run after stress50 holds)
cargo run --release -p panel --bin panel-play -- --profile local-289 --live stress50_full

# Unit tests (no engine). Local CI: fmt + clippy -D + test on host *and* vendor/fr-client-rust (no LIVE=1).
cargo test -p nav-planner --offline
cargo test -p api --offline
```

`--release` matters: a debug `cargo run` looks frozen and spikes RAM. Headed default is the GPU renderer; `BOT_CPU=1` forces CpuPix3D. 274bot defaults to **lowmem**. Renderer-off / `set_draw(false)` still runs `mainloop` and collision, but does not decode loc meshes. **Music / SFX** sets `Profile.settings.lowmem = false` for that username.

The panel only starts the **focused** vault profile; switching the combo starts a parked name once. Last focus persists in `~/.274bot/panel-ui.json`. Credentials are **2×2**: Save/Clear then Log in/Log out. Unlocking the vault starts the **first** profile as a live slot; MultiBox raises the running set as a sidecar rail or a grid. The fleet toolbar (at the top of the rail, in the side panel's fleet section in Grid or without MultiBox, and in the Fleet window) acts on the marked bots, or on every loaded bot shown after asking first: Start, Stop, Assign, Assign & restart, Log in, Log out, Walk, Switch world and Copy settings to. Auto-login defaults **off** per profile.

**Coming from rs2b0t:** export your profiles from rs2b0t's Settings, then use **Import from rs2b0t…** in the panel's Profiles window (or **Import rs2b0t profiles…** in the TUI palette) to bring over your accounts, their worlds, selected scripts, script parameters, genie lamp skill and clue duel partner, after a preview. Details and the full mapping: [docs/api/vault.md](../api/vault.md#importing-profiles-from-rs2b0t).

**panel-play does not auto-create an account**: an empty first-run vault stays empty until you type a username/password and Save. Only `host-play` creates requested missing users with fresh 20-character game passwords. `tui-play --user` only selects a profile already in the vault and creates none; an empty vault opens its New profile form instead. **The vault passphrase is never taken from the environment or command line**: the panel asks in its unlock window, `host-play` and `tui-play` ask on the terminal (hidden; a new vault asks twice), and all three read one line from a pipe with `--vault-pass-stdin`. A **new** vault needs a non-empty passphrase after trimming surrounding whitespace; strength is the user's choice. An **existing** vault opens with the passphrase it was created with, however short. `BOT_VAULT_PASS` and `--vault-pass` were removed (see [docs/api…

**Scripts:** panel **Browse / Load / Reload / Start / Pause / Stop** are live; the fleet toolbar adds bulk **Start / Stop**. Catalog **Refresh catalog** (with confirm when running/paused bots are affected). Successful Start persists a per-profile script assignment and settings bag in the vault. Transpile is content-addressed under `~/.274bot/js-cache` (raw-source SHA-256). WalkTo on the main chrome is host nav, not a script card. Catalog scripts come from your configured `$RS2B0T` / `--catalog` checkout; this repository does not copy their source. Details: [docs/api/script.md](../api/script.md).

**Window:** `panel-play` is an OS window. It does **not** open the client’s `Present` applet. The Game pane blits the client frame (GPU texture or CpuPix3D), **never below 765×503**. Unfocused slots paint at the **1 fps** watch cadence only in a MultiBox wall with *Only render focused* off; otherwise they stay draw-off. The focused slot runs at **50 fps**. The real 765×503 applet is `vendor/fr-client-rust` `client-play --window` (bothost), for fidelity.

## Builds with and without JavaScript and Luau

`panel`, `tui`, `host-play` and `scenario` enable the `js` and `luau` features by
default. These are the full builds. The `js` feature adds the JavaScript runtime,
with catalog and external JavaScript/TypeScript scripts. The `luau` feature adds
the Luau script surface, the `script-luau` crate. It compiles the Luau VM from
source, so it needs a C++17 compiler (see
[Requirements](../../CONTRIBUTING.md#requirements)). The Luau surface has no run
lifecycle yet, so no card starts through it. The native `script` kernel has no
dependency on either runtime.

The two features build in four compositions. Build each application separately.

| Composition | Feature arguments |
| --- | --- |
| Both (the full build) | none |
| JavaScript only | `--no-default-features --features js` |
| Luau only | `--no-default-features --features luau` |
| Neither (the native build) | `--no-default-features` |

A build without a feature has none of that surface's crates in its dependency
graph: no `script-js`, V8 or `flatbuffers` without `js`, and no `script-luau`,
`mlua` or `luau0-src` without `luau`. `python3 tools/architecture/native_dependencies.py`
checks every composition of `panel`, `tui` and `host-play`. It also fails if
any build depends on `rustyscript`, `deno_core` or `serde_v8` (the JS surface
embeds V8 directly), or if `script-js` depends on `tokio`.

Build each application without both features for the native build:

```bash
cargo build --release -p panel --bin panel-play --no-default-features
cargo build --release -p tui --bin tui-play --no-default-features
cargo build --release -p host-play --no-default-features
```

These builds keep Gatherer, Grinch and Quester, their settings, and native
Start, Pause, Stop and paint controls. They omit Load, Reload, catalog and
rs2b0t profile-import UI. Sherlock still requires a build with the JS runtime;
it does not create an isolate itself.

On Linux, panel keeps its existing Wayland window decorations. Their
`winit` → `sctk-adwaita` path uses `tiny-skia` and `ab_glyph`, independently
of the script runtime. The native build does not enable the script canvas raster
or its embedded Liberation fonts. A `panel` or `tui` build with `luau` does,
because Luau scripts paint through that canvas. `host-play` without `js` never
does.

Saved File and catalog assignments remain stored and readable. Start refuses
them because no JS factory is available; it does not discard the assignment
or start another card. Omit `--no-default-features`, or add `--features js`,
to build with JavaScript again. `host-play`'s `memory-profile` feature also
enables `js`, because that benchmark starts JS bots.

## Game data and navigation

Product builds do not generate game data or navigation. Generate both from
your own engine and content checkouts before you build a product. Set each
variable to its matching local source root:

```bash
export GAME_DATA_274_ENGINE=/absolute/path/to/274-engine
export GAME_DATA_274_CONTENT=/absolute/path/to/274-content
export GAME_DATA_289_ENGINE=/absolute/path/to/289-engine
export GAME_DATA_289_CONTENT=/absolute/path/to/289-content
export RS2B0T=/absolute/path/to/rs2b0t
python tools/local-data/build.py
```

The canonical builder generates game data and navigation for revisions 274
and 289. It exports real revision-289 crossings before it writes the
prerequisite facts. Build the product only after it succeeds:

```bash
cargo build --release -p panel --bin panel-play
```

The host build stages `274bot.navpack` and `274bot.navflags` from
`target/local-data/nav/<revision>/` into the product resources. It does not
bake them. `BOT_NAV_BUILD=skip` stages nothing. `BOT_NAV_REVISION` selects the
revision, and `BOT_NAV_RESOURCE_DIR` selects another staging root.
`NAV_PACK` is a runtime override. It does not select build inputs.

`nav_planner::pack::FORMAT_ID` names the current pack format. The runtime decoder keeps format, geometry,
length, and structural checks. Older incompatible packs fail with `BadVersion`.
Optional `REAC`, `LITE`, and `POIS` sections inside the pack replace the former
reachability, canlight, and POI sidecar files, leaving `.navflags` separate.
They have no generated manifest or source-identity sidecar.

To rebake only navigation after a content change, use the generated game data:

```bash
cargo run --locked -p nav-bake --bin nav-pack -- \
  --revision 289 \
  --engine "$GAME_DATA_289_ENGINE" \
  --content "$GAME_DATA_289_CONTENT" \
  --cache "$GAME_DATA_289_ENGINE/data/pack/client" \
  --game-data-dir crates/api/data/game-data \
  --out target/local-data/nav/289/274bot.navpack
```

The nav-bake CLI writes the V21 pack (with embedded `REAC`, `LITE`, and `POIS`
sections) and the separate `.navflags` sidecar. Regenerate game data and
navigation with the canonical builder when the engine checkout changes.

## Live tests

`-p scenario`, `null_raster` and `rss_ladder` connect to a **local-274** engine on `127.0.0.1:43594`; the panel/TUI `--live` runs and the 289-gated host-play tests use the selected profile. Quiet unless `BOT_DEBUG=1`. Failures print `FAIL:` and `exit(1)`. Wait `ingame && scene_state == 2`.

```bash
LIVE=1 cargo test -p scenario -- --ignored --test-threads=1
```

Without `--ignored`, Cargo leaves the live tests skipped. Use `--test <name>` to
select an integration target; `--test scenario_file` also needs `--features scenario-luau`.
See the [nightly runner](../../tools/nightly/README.md) for batched panel and TUI
scenario runs.

### Navigation qualification and paired live runs

The nav real-map qualification tests are `#[ignore]`d. They need the content tree and its client config jag named explicitly (colon-separated, one jag per root or one for all). A missing input fails; it never skips:

```bash
: "${ENGINE_DIR:?set ENGINE_DIR to the 289 engine root}"
NAV_CONTENT_ROOT="$ENGINE_DIR/../content" \
NAV_CACHE="$ENGINE_DIR/data/pack/client/config" \
cargo test -p nav-planner --lib -- --ignored
```

Nav, panel and scenario twins live in `crates/scenario/tests`. Login, RSS and null-raster twins live in `crates/host-play`. The memory fleet harness is in [docs/dev/harness.md](harness.md). `cargo test` here does not run Fairy-Ring client integration tests.

`tui-play --live script_<name>` runs the same scenario harness as `panel-play --live`. Paired capability gold uses disposable profiles minted by the local engine; never substitute public accounts. Run it headlessly with `tui-play --profile local-289 --live script_clue_duel_3554` or `script_jive_kq_four`. KQ uses disposable max-stat qualification fixtures at the normal 600 ms tick and intentionally continues through two kills, two bank returns and the second descent; do not accelerate it or stop the fleet in the lair. The headed twin is the `panel` `pair_watch` example.
