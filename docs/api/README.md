# Reference pages in `docs/api`

> **Which page do I need?** Using the app: the [panel](panel.md), the
> [terminal app](tui.md), the [vault](vault.md) and [login](login.md) pages.
> Writing scripts: [script.md](script.md), [writing-luau-scripts.md](writing-luau-scripts.md),
> and [luau-api-v2.md](luau-api-v2.md).
> Changing 274bot: everything else on this page, and the
> [docs index](../README.md).

## Developer overview: the Agent API

Beta kernel surface a bot agent codes against in 0.3.2 Beta 4: reading world state,
acting, settling, navigating, and logging in — through the `api` crate
(`crates/api`), `nav-planner` (`crates/nav-planner`), `nav-executor`
(`crates/nav-executor`) and the host tick. The script
crate is the runner kernel (compiled cards + Load isolate + catalog
registration). Catalog helper compatibility is **partial** and fail-closed;
honest skilling bots are not “all green by default.” Revision server profiles,
the random-event guardian, and `tui-play` are in this tree. Revision **289**
is the production revision; 274 packs build but are best-effort, neither
tested nor claimed.

- [snapshot.md](../dev/snapshot.md) — the full gen-stamped world read model
  (`GameSnapshot` + `ReadContext`)
- [query.md](../dev/query.md) — the fluent `Query<T>` read DSL + typed filters
- [interact.md](../dev/interact.md) — `Driver` + the `Interactions` orchestration layer
- [settle.md](../dev/settle.md) — pollable `Settle`/`Outcome`/`Evidence`
- [nav.md](nav.md) — whole-world collision + transport graph (pack v21) +
  Dijkstra router (`nav`) + `Traveller::follow` (`nav-executor`) + WalkTo picker + BankBudget fetch
- [login.md](login.md) — login FIFO throttle numbers + server profiles
- [vault.md](vault.md) — encrypted profile vault, assignments, passphrase policy and channels
- [panel.md](panel.md) — native UI (`panel-play`): chrome, MultiBox, Fleet, scripts
- [script.md](script.md) — compiled `tick` vs Load isolate; assignment, reload, cache
- [writing-luau-scripts.md](writing-luau-scripts.md) — the Luau runtime:
  `manifest { ... }`, entry functions, sandbox, paint canvas, runnable examples
- [luau-api-v2.md](luau-api-v2.md) — every Luau `api` member, with its
  [type declarations](luau-api-v2.d.luau)
- [tui.md](tui.md) — headless operator panel (`tui-play`): same `Play`, raster Off

## Layout

| Crate | Role |
| --- | --- |
| `api` | Read model (`snapshot` + `query`), act primitives (`interact`), settle/evidence (`settle`), legal send table (`prot`), item/loc defs (`obj_names`) |
| `client` | The 274/289 client library (in-tree fork of FR-client-bothost) |
| `client-adapter` | Sole workspace adapter over `client`; decodes client state for the kernel |
| `nav-planner` | Collision, transport graph, Dijkstra router, arrival detection, immutable map views |
| `nav-executor` | Pollable `Traveller::follow` over the planner's navigation data |
| `nav-bake` | Release navigation generation |
| `host` | One OS thread per client slot; drains gens per frame; snapshot/think after drain; shared `Play` (resolve server profile, unlock vault, run slots) and the `host-play` CLI binary |
| `vault` | Encrypted profile store (AES-256-GCM), per-profile script assignment/settings |
| `rs2vm` | Bounded symbolic execution of the Lost City RuneScript bytecode |
| `script` | Compiled `Script` trait, native card machines; content-addressed JS cache |
| `script-js` | JavaScript script surface: source loading, the picker library and QuickJS-ng isolates |
| `script-luau` | Luau script surface |
| `scenario` | Shared headed/headless live scenario runner (`panel-play --live`) and the headless live integration tests under `crates/scenario/tests` (`LIVE=1`) |
| `frontend-core` | Operator session shared by the panel and the TUI: scripts, nav prefs, resource meter |
| `panel` | Native UI (`panel-play`): profiles, Log in/Log out, WalkTo, scripts, MultiBox |
| `tui` | Headless operator panel (`tui-play`): ratatui + crossterm, same `host::Play`, raster Off |

The client is the in-tree `crates/client` crate (path dep as `client`).
The kernel talks to it through `api::interact::Driver` (real impl: `Client`)
and `api::prot::Out` (real impl: the client's ISAAC `Packet`). The kernel
never writes a bare opcode outside those two paths.

## Tick model

There is **no tick-end opcode** in the server protocol. The host synthesizes
the tick edge:

1. One thread per slot runs `client.mainloop()` once every **20 ms** frame.
2. After each pass the drain `Pump` diffs `Client.gens` and returns
   `DrainResult.dirty` (computed **before** committing `last`).
3. Families whose gens moved are rebuilt on the slot’s `GameSnapshot`.

`player_info` true ⇔ `gens.player` moved since the last drain — that is the
**server-tick** edge (compiled scripts `tick` here).

## Live harnesses

`crates/scenario/tests` lives here (nav / panel / scenario twins + suite runner). The
engine-backed host tests live in `crates/host/tests`.

```bash
LIVE=1 cargo test -p scenario -- --ignored --test-threads=1
LIVE=1 cargo test -p host -- --ignored --test-threads=1
```

`panel-play` is the first-class **headed** harness (`--smoke` whole-window
capture, and the `crates/scenario` engine via `--live <scenario>` with
screenshots); `crates/scenario/tests` is the headless twin. Failures print `FAIL:` and
`exit(1)`. Wait until `ingame && scene_state == 2`. See [live tests](../dev/build-from-source.md#live-tests).
`--live script_<file-id>` accepts File scenarios only in builds with
`--features scenario-luau`; `--smoke` and `--qualify` require the same
feature. Table-backed `script_<id>` scenarios remain available in default
builds.


`panel-play --qualify [--qualify-hold SECONDS] [--qualify-receipt PATH]` is the
placement gate for GPU hosts. It runs the `--smoke` login, prints `[qualify]
key=value` lines on stdout (`adapter`, `backend`, `first_frame_presented`,
`scene_ready`, `hold_complete`, `receipt`; string values are JSON-quoted), holds
the window `SECONDS` (0 to 60, default 5) after the scene is ready, and writes a
JSON receipt (schema 1; default `<shot dir>/qualify-receipt.json`). It exits 0
only on a full pass; a failure prints `[qualify] failed reason=…` and writes a
receipt with `ok: false`. It needs no diagnostics build or `BOT_DEBUG`.
