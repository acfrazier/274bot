# Game-file cache, navigation pack and local-engine setup

> **Audience:** contributors, and anyone who runs 274bot against their own game
> server. If you downloaded a package and only want to play, you do not need
> this page: see [FIRST-START.md](../../FIRST-START.md).
> This text moved here from `FIRST-START.md`; only a link and one stray quote
> mark changed. The Rust version and clone steps are in
> [CONTRIBUTING.md](../../CONTRIBUTING.md).

## Cache and nav pack

The **local** packed-cache source is `$ENGINE_DIR/data/pack/client`
(`--cache` overrides). Ordinary preparation negotiates `/crc`, checks packed
JAGs, and downloads missing assets from the selected engine.

If the cache directory is empty, run
[`scripts/fetch-cache.sh`](../../scripts/fetch-cache.sh) (copies from
`$ENGINE_DIR` if files exist, otherwise tells you to boot once against the
local engine). That script does not download assets from the public
internet for you.

The **rs2b2t** snapshot root is **`~/.274bot/unpack-289`** by default.
The local-274 default is `~/.274bot/unpack`; there is no public 274 profile.
A successful ordinary first preparation retains all eight checked packed
JAGs and the complete decoded model, animation, map and MIDI archives in
that root. Retained selections are namespaced by revision, the negotiated
`/crc` table, and the full raw `versionlist` SHA-256.

Every later preparation still negotiates `/crc`, validates the selected
packed JAGs and snapshot integrity, and recomputes the canonical decoded
identity from the actual bytes. Matching retained assets avoid another
full download or decode. Missing, incomplete or corrupt assets are repaired;
changed negotiation/version inputs select a new snapshot. Each prepared
profile uses its own immutable `.runtime-*` copy, removed when its last
owner is dropped; retained snapshots survive ordinary process exit.
Dead runtime copies and interrupted-publication staging folders left by crashes
or explicit exits are swept on the next preparation without deleting a live
process's copy.

The three most recently used verified snapshot namespaces per revision are
kept, with recency refreshed on every successful preparation, including reuse.
This lets you switch between servers without downloading their assets again,
while bounding abandoned copies. A copy a live process may still read or write
is never removed, even outside that bound; liveness uses a conservative PID
probe, so an unknown result counts as alive. Snapshots in the old layout
directly under `unpack-289/<version>/` are neither read nor removed.
Reusing individual files across negotiation keys is out of scope: a new or
evicted negotiation key refills from validated entries.

If saving retained assets fails (for example, the destination is read-only),
startup warns once and continues using the verified private runtime copy.
Without a saved snapshot, the next launch will need to download the assets again.

The standalone `unpack-cache` layout remains separate: its child folder is
the first 8 bytes of SHA-256(`versionlist`), encoded as 16 hex characters,
not a hash of the `/crc` table.

Before a product build, generate game data and navigation from your own engine
and content checkouts with the canonical builder:

```bash
python tools/local-data/build.py
```

See [the generation guide](selected-data-generation.md) for the required
environment and the direct `nav-pack` rebake command. The host build stages
`274bot.navpack` and `274bot.navflags` from `target/local-data/nav/<revision>/`;
it does not bake them. `BOT_NAV_BUILD=skip` stages nothing. `BOT_NAV_REVISION`
selects the staged revision. `NAV_PACK` is a runtime override, not a build input.
`nav_planner::pack::FORMAT_ID` names the current pack format; older incompatible packs fail with
`BadVersion`. The pack embeds optional `REAC`, `LITE`, and `POIS` sections,
leaving `.navflags` separate as ordinary local data, not a published reference.

Catalog scripts (optional): set **`$RS2B0T`** or pass `--catalog` to an
rs2b0t checkout so panel/TUI can Browse/Start catalog cards.

## Local (TCP)

```bash
# The vault passphrase is typed at the prompt (panel window / terminal); it is
# never an environment variable or a flag. See docs/api/vault.md.
# Set ENGINE_DIR to the engine root for the selected local revision.
export ENGINE_DIR=/absolute/path/to/engine
# optional: export RS2B0T=/path/to/rs2b0t

cargo run --release -p panel --bin panel-play -- --profile local-289
# headless twin:
cargo run --release -p tui --bin tui-play -- --profile local-289
# 274 (set ENGINE_DIR to the 274 engine root):
# BOT_NAV_REVISION=274 cargo run --release -p panel --bin panel-play -- --profile local-274
```

A first `tui-play` run on an empty vault opens its New profile form
instead of seeding an account: type the username and its own password,
then press Enter to save. `tui-play --user NAME` only selects a profile
already in the vault and creates none (`host-play --user` still creates
missing accounts with a fresh random game password). The panel never
auto-creates an account: an empty first-run vault stays empty until you
type a username/password and Save.

Live harness (FAIL + exit 1, waits `ingame && scene_state==2`):

```bash
cargo run --release -p panel --bin panel-play -- --profile local-289 --live script_bone_burier
cargo run --release -p tui --bin tui-play -- --profile local-289 --live script_bone_burier
```

`CLIENT_CHEAT`, TutSkip, mainland hop, and the debug dest strip are
**local-only**.

Without `--profile`, plain local still resolves to **274** (legacy default).
Prefer naming the profile. Profiles come from LocalState's durable server
roster. A fresh root imports a legacy `servers.json` once, and later edits to
that file do not change the roster. Manage saved profiles and add shipped
presets with `state servers show/add/edit/remove` or the panel/TUI **Servers**
editor.
## rs2b2t (WSS + HTTPS)

After local golds work. Use a real password (not username-as-password). Do
not expect `give` / TutSkip / `tele` to work on the public world.

```bash
# host-play and tui-play ask for the vault passphrase on the terminal; the panel
# asks in its unlock window. A new vault needs a non-empty passphrase after
# trimming surrounding whitespace; strength is the user's choice.

cargo run --release -p host-play -- --rs2b2t --user YOUR_NAME
cargo run --release -p panel --bin panel-play -- --rs2b2t
cargo run --release -p tui --bin tui-play -- --rs2b2t
# Equivalent: --profile rs2b2t (public-289 is a compatibility name alias)
```

`rs2b2t` fetches `/crc` and jags over **HTTPS :443** into the shared
`~/.274bot/unpack-289` directory (tries the next listed asset world when
the first is unavailable). The game stream uses **WSS** (`binary`
subprotocol) on the account's selected rs2b2t world (w1/w2/w3 by default).
Panel Profiles selects each account's world (`auto` or a listed world). Auto retries the
next world promptly on "world full"; pinned accounts do not move.
`tui-play --world 3` chooses w3 only for accounts stored as auto.
Local stays TCP on the profile's game/asset ports.
Vault defaults: `~/.274bot/vault-prod` for `rs2b2t`; `~/.274bot/vault-fr-r377-beta`
for `fr-r377-beta`; `~/.274bot/vault` for `local-274`; `~/.274bot/vault-289` for
`local-289`; `~/.274bot/vault-377` for `local-377`. Use `state servers show` to
inspect the saved roster mapping. Normal launchers always use this profile-bound
path. The test-support-only `--vault` override is reserved for disposable e2e
fixtures. Unit tests do not verify public login.
