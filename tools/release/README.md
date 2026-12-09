# Release packaging

## End-to-end release entry point

`release.py` is the checked-in controller and native worker for all three
platforms:

```sh
TAG=0.3.0-pre   # safe filename token (e.g. 0.3.0, 0.3.0-pre, or 0.3.0.1)
COMMIT="$(git rev-parse HEAD)"
python3 tools/release/release.py build --commit "$COMMIT" --platform all --dry-run
python3 tools/release/release.py finalize --commit "$COMMIT" --platform all \
  --tag "$TAG" --dry-run
python3 tools/release/release.py verify --commit "$COMMIT" --platform all --dry-run
```

Dry runs only inspect the requested commit and print the complete plan. They do
not create a work directory, connect to a builder, build, sign, notarize, tag,
push, or publish.

Before packaging, sweep every tracked doc against the release commit:
`README`, `FIRST-START`, `CONTRIBUTING`, `CONTEXT`, `NOTICE`, `docs/**`
and the tools READMEs. Fix status and version words, removed or renamed
features, and new features, so the docs describe the candidate. Set
`[workspace.package] version` in `Cargo.toml` and `RELEASE` in
`crates/panel/src/build_info.rs` first; the package version and the app's
display name come from them. `package.py` stages only `LICENSE`,
`NOTICE.md` and `FIRST-START.md` into the package; the other docs are read
from the repository at the release commit.

For a real candidate, provide all four local generator roots and the actual
`RS2B0T` query source. Revision 289 also requires the decoded snapshot used
for its map and terrain bundle:

Keep `WORK` and `ARTIFACTS` under the request evidence directory, outside the
local home directory. Set `RELEASE_LINUX_ROOT` and `RELEASE_WINDOWS_ROOT` to
absolute, request-specific evidence directories outside each builder's home
directory (for example, `/evidence/request/linux` and
`D:/evidence/request/windows`). Remote operations use those roots verbatim.

```sh
python3 tools/release/release.py build \
  --commit "$COMMIT" --platform all --work-dir "$WORK" \
  --linux-remote-root "$RELEASE_LINUX_ROOT" \
  --windows-remote-root "$RELEASE_WINDOWS_ROOT" \
  --game-data-274-engine "$GAME_DATA_274_ENGINE" \
  --game-data-274-content "$GAME_DATA_274_CONTENT" \
  --game-data-289-engine "$GAME_DATA_289_ENGINE" \
  --game-data-289-content "$GAME_DATA_289_CONTENT" \
  --game-data-377-engine "$GAME_DATA_377_ENGINE" \
  --game-data-377-content "$GAME_DATA_377_CONTENT" \
  --rs2b0t "$RS2B0T" \
  --nightly-summary "$NIGHTLY_SUMMARY" \
  --upstream-e2e "$UPSTREAM_E2E_VERDICT" \
  --snapshot-root "$SNAPSHOT_ROOT" --snapshot-version "$SNAPSHOT_VERSION" \
  --snapshot-377-root "$SNAPSHOT_377_ROOT" --snapshot-377-version "$SNAPSHOT_377_VERSION" \
  --sign-identity "$RELEASE_SIGN_IDENTITY" \
  --rusty-v8-archive "$RUSTY_V8_ARCHIVE"
```

Each engine root contains its revision's `data/pack/client`; each content root
is that revision's local content tree. `RS2B0T` is the actual local bank/cook
query source, not a pinned checkout. The snapshot root contains the named
decoded snapshot directory. `--client-root` defaults to
`vendor/fr-client-rust`. The controller reads the client commit from the host
commit's gitlink and exports both exact commits into `source.tar.gz`. It
transports all four game-data roots, `RS2B0T`, and the optional snapshot in
`inputs.tar.gz` without game-input digests or pins. `.git` metadata is excluded
and symlinks are refused.

The two evidence options are optional and can be used separately.
`--nightly-summary` takes the nightly runner's `summary.json`. It must bind
to the requested host commit and revision and to the same clean catalog
checkout. A passing catalog cell must name the script selected by that
scenario's live core or pair watch and match the catalog entry's SHA-256.
A failed cell excludes that script even if another variant or frontend
passed it. Skipped, unavailable, and unrun cells do not qualify a script
and do not count as failures.

`--upstream-e2e` takes the `verdict.json` of the upstream rs2b0t e2e
V8 oracle (below). Its `host_commit` must be the requested host commit and its
`catalog_commit` (`abi_pin` for an older verdict) must be the `RS2B0T`
checkout's `HEAD`. Every result must name a case of the host commit's
`tools/live-map/upstream-cases.json` with the same family and eligibility.
Only adopted cases count: a family is verified when every adopted case the
manifest lists for it ran and passed and no case of the family failed, so a
partial `UEP_CASES` run verifies no family it did not cover in full. A
family that is not a registered catalog script (for example
`Jive`, `RandomEvents` or `nav`) verifies nothing. The list is the union of
both sources, and a failure in either source removes that script.

If neither source is supplied, or if supplied evidence is stale or malformed,
the build still runs and no catalog entry is marked verified.

The controller writes this deterministic LF-delimited list to
`verified-catalog.txt` in `inputs.tar.gz`, records its digest and source-tree
identity in `expect.json`, and gives the same bytes to every native worker as
`BOT_VERIFIED_CATALOG`. Each row is `<entry SHA-256>\t<picker name>\t<rs2b0t
commit>`, the commit being the first 8 hex digits of the `RS2B0T` checkout's
`HEAD`; the worker and the product also accept two-column rows without the
commit. The worker verifies the list and transported source tree before
building. The value is shared across macOS, Linux, and Windows; there is no
platform-specific verification state. A changed list or catalog source
requires `--reset-prepared` before retrying a prepared release.

In the panel and the TUI, a listed catalog card that loads cleanly shows a
green `verified on 274bot` status. Hovering it in the panel shows
`rs2b0t <8-digit commit>`; the TUI shows the same value in the selected card's
`Verified` detail row. A load error on a listed card still shows as the error,
in red. An unlisted catalog card, or one whose source no longer has the listed
SHA-256, shows the yellow `unverified on 274bot`.

Real builds require the host and client checkouts at their requested commits
with no tracked or untracked changes. `release.py` and `windows-ssh.py` must
match that commit, so uncommitted controller code cannot become the transported
native worker. Workers verify the source archive receipt, then extract the
source and local inputs into a fresh per-commit workspace.

Before the product build, each worker runs the shared local bootstrap:

```text
GAME_DATA_274_ENGINE=.../game-data/274/engine
GAME_DATA_274_CONTENT=.../game-data/274/content
GAME_DATA_289_ENGINE=.../game-data/289/engine
GAME_DATA_289_CONTENT=.../game-data/289/content
GAME_DATA_377_ENGINE=.../game-data/377/engine   # optional unless bundling 377
GAME_DATA_377_CONTENT=.../game-data/377/content # optional unless bundling 377
RS2B0T=.../rs2b0t
python tools/local-data/build.py
```

When `GAME_DATA_377_ENGINE` and `GAME_DATA_377_CONTENT` are supplied (or when `--revision 377` is selected), `release.py build` also requires `--snapshot-377-root` and `--snapshot-377-version` (transported into `inputs.tar.gz` under `snapshots-377/<version>`). `release.py` transports `game-data/377/{engine,content}` into `inputs.tar.gz`, `tools/local-data/build.py` generates `crates/api/data/game-data/377.json` and bakes `target/local-data/nav/377/` (with `--server-loc-dat`), `crates/host-play/build.rs` stages `nav/377/` via `BOT_NAV_EXTRA_REVISIONS=377` (or `BOT_NAV_REVISION=377`), `release.py` verifies `377.json` is embedded without `no_local_game_data_377`, and `package.py --extra-revision 377 --extra-map-cache 377=... --extra-map-unpack 377=...` bundles `nav/377/274bot.navpack` and `map/377/` alongside `nav/289/` and `map/289/`.

The wrapper runs generator stage 1, builds and runs the isolated `nav-bake`
tool for both revisions, exports the real schema-3 crossings projection, and
runs generator stage 2. It stages each local V21 pack and its raw `.navflags`
sidecar under `target/local-data/nav/<revision>/`; reachability, canlight and
POI bytes are embedded in optional version-1 pack sections. Stage 2 adds the
actual prerequisite facts derived from the exported projection. Product
building follows only after the wrapper succeeds. Release builds set
`BOT_NAV_BUILD=require`, then require Cargo evidence that the API used
`embedded-game-data` and was not compiled with `no_local_game_data`.

The native worker resolves Bun before it restricts the macOS build environment.
The wrapper receives that executable path through `BUN_EXECUTABLE`.
Cargo retains the restricted `PATH` during both navigation and product builds.

The same-build receipt records the exact host/client commits, target,
`rustc -Vv`, default features, and each shipped binary/navigation file's SHA-256.
It does not carry game-input digests. Revision-289 packages also contain the
terrain and map catalogue baked by the staged TUI from the local 289 cache and
decoded snapshot.

Completed `prepared/` state is reusable: a one-platform retry verifies the
source archive receipt and release identity, then reuses the transported
`inputs.tar.gz`. If local generator or map inputs intentionally change, use
`--reset-prepared` to replace the shared source/input payload before staging.
Use `--force-platform` to discard only the selected native staging and rebuild
it. An interrupted initial prepare removes its partial directory automatically.

### Compat drift validation and repin

CI pins rs2b0t at one commit: the ABI contract and the upstream e2e corpus run
against it. Before moving that pin, validate 274bot's compat layer against
rs2b0t `main`, so the CI pins and the green verified badge share one commit:

1. Pull rs2b0t `main` into a clean checkout and run the upstream e2e V8 oracle
   against it in HEAD mode. `UEP_ALLOW_HEAD=1` (or `runner.ts --allow-head`)
   accepts case sources that differ from the pinned SHA-256s, refuses a dirty
   checkout, records an adopted case missing at `HEAD` as a `FAIL`, and writes that
   `HEAD` as the verdict's `catalog_commit`. Without it, the run stays pinned
   and records `catalog_commit` as the ABI pin.

   ```sh
   LIVE=1 UEP_ALLOW_HEAD=1 UEP_UPSTREAM="$RS2B0T" UEP_OUTPUT="$RUN_DIR" \
     ENGINE_A_DIR="$ENGINE_A_DIR" NAV_PACK_289="$NAV_PACK_289" \
     NAV_FLAGS_289="$NAV_FLAGS_289" \
     cargo test --locked -p host-play --features test-support,js \
       --test upstream_e2e upstream_e2e_corpus -- --ignored --nocapture
   ```

2. A failed adopted case is the compat drift signal: fix 274bot's compat layer
   and run step 1 again before repinning. Do not repin over a failure.
3. Once every adopted case passes, repin CI to that validated rs2b0t commit:
   `crates/script-js/compat-js/abi-contract.json` and `generate.cjs`,
   `abi_pin` and the case SHA-256s in `tools/live-map/upstream-cases.json`,
   `ABI_PIN` in `crates/host-play/tests/upstream_e2e/runner.ts`, and every
   other place that names the old commit (for example the rs2b0t checkout
   `ref` in `.github/workflows/ci.yml`).
4. Build the release with `--rs2b0t` at that commit and
   `--upstream-e2e "$RUN_DIR/verdict.json"`. The passing families'
   catalog cards then show the green `verified on 274bot` status, with
   `rs2b0t <8-digit commit>` on hover and in the selected-card details.

### Builders and parameters

The host and client pin Rust **1.98.1** with Clippy and rustfmt. Prepare that exact
toolchain in each builder's Rustup home before a release build. Do not use
unqualified `stable` to qualify a release.

- macOS arm64 builds locally. `--sign-identity` (or
  `RELEASE_SIGN_IDENTITY`) is required for a real release build.
  `--keychain PATH` or `RELEASE_KEYCHAIN` selects the keychain used for
  identity lookup and signing; omit it to use the system default keychain.
  The macOS worker never builds with the operator's login environment: the Mac's
  login `PATH` puts MacPorts and Homebrew ahead of `/usr/bin`, and in the
  0.2.1 build MacPorts' `pkg-config` answered the `bzip2-sys` probe with
  `-L/opt/local/lib`, which would have shipped binaries linked against
  `/opt/local` libraries users do not have. The worker's environment is
  therefore an allowlist built from empty, not a scrubbed copy of the
  login environment. It constructs the fixed `PATH`, `HOME`, and
  `MACOSX_DEPLOYMENT_TARGET=11.0` (pinned to the documented macOS 11.0
  floor, never inherited; `SDKROOT` stays unset so `xcrun` rediscovers
  the SDK). `PATH` is `$CARGO_HOME/bin:/usr/bin:/bin:/usr/sbin:/sbin` when
  the caller sets `CARGO_HOME`, otherwise
  `$HOME/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin`. Then the worker copies
  only `USER`/`LOGNAME`, `TMPDIR`, `LANG`/`LC_*`, the proxy variables,
  `CARGO_HOME` and `RUSTUP_HOME` when they are set, and a `DEVELOPER_DIR`
  that is an existing `/Library/Developer/CommandLineTools` or
  `/Applications/*.app/Contents/Developer` (`xcrun` finds the Apple
  toolchain through it; any other value is dropped), plus the keys the
  worker itself pins. Everything else -- `LIBRARY_PATH`, `PKG_CONFIG*`,
  `DYLD_*`, compiler/flag overrides, `RUSTFLAGS`, and `RUSTUP_TOOLCHAIN`
  (the toolchain comes from `rust-toolchain.toml`) -- is not inherited.
  Each worker constructs `CARGO_HOME` as `<worker_root>/cache/cargo`, so
  Cargo uses request-local config and cache files rather than the builder
  account's `~/.cargo`. None of the dropped
  variables was set in the environment that produced the known-good
  0.2.1 package. Linux and Windows retain their platform-specific inherited
  environment but also use this worker-local `CARGO_HOME`.
- Linux x64 uses the SSH target `274bot-builder` by default. Override it with
  `--linux-host` or `RELEASE_LINUX_HOST`.
- Windows x64 runs over the promoted `windows-ssh.py` transport.
  `--windows-host` or `RELEASE_WINDOWS_HOST` is required. The Rusty V8 archive
  is supplied as `--rusty-v8-archive` or `RUSTY_V8_ARCHIVE`; no builder path is
  stored in the repository.
- Identity and known-hosts files are optional
  `--linux-identity`/`--linux-known-hosts` and
  `--windows-identity`/`--windows-known-hosts` parameters (with matching
  `RELEASE_*` environment variables). Batch mode and strict host-key checking
  are always enabled.
- Remote roots are required for real Linux and Windows operations. Set
  `--linux-remote-root` / `--windows-remote-root` (or
  `RELEASE_LINUX_ROOT` / `RELEASE_WINDOWS_ROOT`) to absolute request-evidence
  directories: a POSIX path such as `/evidence/request/linux` on Linux and a
  drive-qualified path such as `D:/evidence/request/windows` on Windows. The
  controller uses these paths directly and never joins them to remote `$HOME`.
  Cargo output is cached below each platform's per-commit workspace, so
  artifacts from different commits cannot mix.
- `--jobs` defaults to 4, `--revision` to 289, and the macOS app profile to
  `rs2b2t`.

No username, key path, cache path, signing identity, or credential is
hard-coded; the Linux host is only the documented, overridable builder alias.
`windows-ssh.py --help` documents its standalone `run`, `put`, and `get`
operations.

### Finalize and verify

After all native package directories exist:

```sh
python3 tools/release/release.py finalize \
  --commit "$COMMIT" --platform all --work-dir "$WORK" \
  --artifact-dir "$ARTIFACTS" --tag "$TAG" \
  --release-notes "$RELEASE_NOTES"

python3 tools/release/release.py verify \
  --commit "$COMMIT" --platform all --artifact-dir "$ARTIFACTS"
```

Finalize appends the credits footer (`tools/release/notes-footer.md`) to the
release notes once and writes the result to `$WORK/$COMMIT/RELEASE-NOTES.md`.
That file is what ships in every package; use it as the GitHub release body too.

Finalization requires the tag to be a safe single filename token (letters,
digits, `.`, `_`, `-`, with no `..`) and requires the staged manifest's version
and public release name to match the pinned source. The final package and
archive are named from the tag (`274bot-0.3.0-pre-linux-x64.tar.gz`), so
prerelease and patch builds never reuse another release's archive names; the
build stages under the Cargo version and finalize renames the staged directory.
It then copies the release notes, records platform runtime requirements, rehashes every package file,
creates the native archive, downloads remote archives, and regenerates
`SHA256SUMS` from only the candidate's expected archive names.

On macOS it submits the signed zip, requires Apple's `Accepted` result, records
the submission id immediately, staples and validates `274bot.app`, then
rehashes and recreates the archive. A retry after stapling or Gatekeeper
failure reuses that accepted id rather than resubmitting. The keychain profile
defaults to `274bot` and is parameterized by `--notary-profile` or
`RELEASE_NOTARY_PROFILE`. Credentials remain in the local keychain.

Verification safely extracts every archive, rejects traversal, links, duplicate
members, extra files, missing files, byte-count differences, and SHA-256
differences, and verifies `SHA256SUMS` has exactly the candidate archives. It
checks the requested host commit, runs both executables' `--help` on their
native platforms, and validates the extracted macOS signatures, staple, and
Gatekeeper acceptance. On macOS every Mach-O in the package must first
pass the architecture rule: the macOS release builds a single target
(`aarch64-apple-darwin`, packaged as `macos-arm64`), so only a *thin*
64-bit arm64 Mach-O is shipped. Verification reads each file's Mach-O
header directly and refuses anything else -- a fat/universal header
whatever its slices, a thin x86_64 or arm64e binary, a 32-bit or
truncated header -- naming the binary and what it is, without running
`otool` on it, so no tool output can hide a slice. It then runs
`otool -arch arm64 -L`/`-l` on every Mach-O (both standalone
executables and the app bundle's) and refuses any library reference
that is not, after path normalisation, under `/usr/lib/` or
`/System/Library/` or an `@executable_path`/`@rpath` reference
resolving to a file inside the package, naming the offending binary
and library. Because dyld expands `@executable_path` to the main
executable's directory -- and the package ships main executables at
two depths -- such a reference must resolve inside the package from
*every* shipped main executable's directory, not just the referencing
binary's; `@loader_path` as an install name is refused, so in-package
dylibs use `@rpath` plus an `@loader_path` rpath. It also refuses any
Mach-O whose minimum macOS version is missing or above 11.0, naming
the binary and its value: the only floors that count are a
macOS-platform `LC_BUILD_VERSION` (`platform 1`) `minos` or an
`LC_VERSION_MIN_MACOSX`; a build version for another platform (iOS,
Mac Catalyst, ...) is ignored, so a binary with no macOS floor is
refused as missing one. The worker pins
`MACOSX_DEPLOYMENT_TARGET=11.0`, and this is how verification proves
the shipped floor. Those checks are what keep a MacPorts/Homebrew-linked,
wrong-architecture, or floor-raising build from ever verifying.
Linux and Windows have no equivalent check yet, deliberately: ELF
`DT_NEEDED` entries and PE imports record library names, not
build-host paths, both builders are dedicated hosts with no shadowing
package manager on `PATH`, and their runtime floors are already pinned
in the manifest (glibc 2.39 and the named system libraries on Linux,
the Visual C++ runtime DLLs on Windows). A `readelf`/`dumpbin`
dependency allowlist would be a different mechanism
for a defect class neither builder has shown.

Each package's navigation pair (`274bot.navpack` and `274bot.navflags`) is
checked against its same-build receipt and release manifest. Verification does
not compare navigation bytes across platforms. Verification does not publish anything.

### Python version

The `build`, `finalize`, `verify`, and `clean` steps run with the worker's
own `python3` (`python` on Windows). They require Python 3.9 or newer,
including on a macOS worker over SSH where `python3` may be Apple's 3.9.

### Known issues in release notes

Open known issues and deferred user-visible work live as GitHub issues in
[acfrazier/274bot](https://github.com/acfrazier/274bot/issues?q=label%3Aknown-issue)
with the `known-issue` label. At release cut, list each relevant issue in the
release notes, link its entry to the GitHub issue, and state the known
workaround or that none is known.

### Retry and cleanup

The retry controls are deliberately scoped to the release work root:

```sh
# Rebuild one native platform without changing prepared archive identities.
python3 tools/release/release.py build ... --platform linux --force-platform

# Remove selected platform staging explicitly, keeping prepared/.
python3 tools/release/release.py clean --commit "$COMMIT" \
  --work-dir "$WORK" --platform linux --mode reset-platform

# After release verification, retain only package directories/archives,
# build/finalize receipts, and the macOS notarization id on each builder.
python3 tools/release/release.py clean --commit "$COMMIT" \
  --work-dir "$WORK" --platform all --mode retain

# Deliberately discard shared preparation (local only).
python3 tools/release/release.py clean --commit "$COMMIT" \
  --work-dir "$WORK" --mode reset-prepared
```

Mac finalization itself is resumable as described above. Remote cleanup uses
the same parameterized SSH settings as build/finalize and never touches paths
outside the per-commit release root.

The controller intentionally has no tag, push, upload, or GitHub-release
operation. Those remain explicit operator actions after native verification.

The package version comes from `[workspace.package]` in `Cargo.toml`; the public
name comes from `crates/panel/src/build_info.rs` `RELEASE` (`beta 3`). Release targets:

- macOS ARM64: Developer ID signed `274bot.app`, `panel-play`, `tui-play`.
- Windows x64: `panel-play.exe`, `tui-play.exe`.
- Linux x64: `panel-play`, `tui-play` (see [Linux panel runtime](#linux-panel-runtime)).

`host-play` remains a developer tool. Build default features with
`cargo build --locked --release`; do not enable profiling features. Before the
product build, run `python tools/local-data/build.py` with local source roots
for both revisions and `RS2B0T`. This generates embedded game facts and stages
the V21 pack and `.navflags` for revisions 274 and 289; reachability, canlight
and POI data are optional pack sections. `BOT_NAV_BUILD=skip` means no staging
and must not be used for a release build.
`package.py` takes a Cargo profile directory and a build receipt. The receipt
contains `host_commit`, `client_commit`, `target`, `rustc`, `features` (the
string `default`), `built_at`, and `files` mapping each binary and the two
navigation artifacts' relative paths to their SHA-256. It verifies hashes
before staging. It copies only the selected binaries, navigation pair, and
public docs; it excludes machine-local bake stamps, engine/cache data and
credentials.

Revision 289 and 377 packages ship the WalkTo map catalogue and terrain for
their own revision. After staging the binaries, `package.py` runs the staged
`tui-play --map-bundle` against the local cache of that revision (`--map-cache`
is its `data/pack/client` directory) and the decoded snapshot (`--map-unpack`
is the snapshot root). Both are required, either explicitly or from the
environment the release build sets (`GAME_DATA_289_ENGINE` plus
`BOT_NAV_SNAPSHOT_ROOT` for 289); there are no operator-filesystem defaults.
A package can also carry an extra revision's bundle, for example a 289 package
with `--extra-map-cache 377=PATH --extra-map-unpack 377=PATH`.
The bake runs the production map-cache path (the same producer, writer and
publication as a local bake; the image demand derives its catalogue first, so
one bake yields both) in a scratch cache and ships the published directories
as `map/<rev>/catalogues/<key>/` (catalogue `manifest.json` plus
`client-pois.json`) and `map/<rev>/images/<key>/` (image `manifest.json` plus
terrain PNGs), with `map/<rev>/274bot.mapcatalogue.json` and
`map/<rev>/274bot.mapimages.json` recording each bundle's key, manifest receipt,
totals, and map identity. `package.py` checks the catalogue and terrain against
their own output receipts; it no longer compares catalogue identity to a
navigation manifest. The release manifest records the descriptions and every
shipped file, and the macOS app copies `map/` into
`Contents/Resources` beside `nav/`. The app installs each artifact only when
its identity matches the bound client cache exactly; otherwise the catalogue
is derived locally and the local terrain bake stays behind the operator's
consent.

Example, after recording the build receipt:

```sh
python3 tools/release/package.py --platform macos \
  --input target/release --output "$WORK/274bot-$VERSION-macos-arm64" \
  --build-receipt "$WORK/macos-build.json" \
  --app-profile rs2b2t --sign-identity "$RELEASE_SIGN_IDENTITY" \
  --map-cache "$GAME_DATA_289_ENGINE/data/pack/client" \
  --map-unpack "$SNAPSHOT_ROOT"
```

`--check` (no `--output`, no signing) stages the same package into a
temporary directory, verifies every staged file against its release manifest,
prints a JSON summary (file count, bytes, shipped map bundle) and removes it.

The app's Finder launch selects `rs2b2t` through its Info.plist environment.
The standalone executables retain their normal CLI profile selection. The
bundle has its own navigation and map resources under Contents/Resources;
standalone binaries use the adjacent nav and map directories. Keep each layout
intact. The app bundle is the macOS deliverable for another reason too: macOS
accessibility tooling, which drives the panel in headed checks, has not worked
on a bare binary launch and needs `274bot.app`.

macOS signing enables hardened runtime with only the JIT entitlement needed
by V8. Test script execution after signing. Verify signatures and native launch
from an extracted archive. Notarize the signed archive with `xcrun notarytool
submit ... --keychain-profile PROFILE --wait`, staple the accepted ticket to
the app, then regenerate the archive and hashes. Signing alone is not a
notarization result. Credentials belong in the keychain, never this repository.

Packaging does not publish, tag, notarize, or imply native qualification.
Retain host/client identities, per-file hashes, architecture/runtime dependency
checks and smoke results with each candidate. Release notes must disclose the
remaining catalog limitations; historical scoped script passes do not imply
all scripts/options passed with a new binary.

Distributed packages target `rs2b2t`. Build local game facts and navigation
before the product build with `python tools/local-data/build.py`, setting all
four `GAME_DATA_274_*` and `GAME_DATA_289_*` source roots and `RS2B0T` to the
intended local inputs. Use the same revision-289 engine cache and decoded
snapshot for the package's map and terrain bundle. `NAV_PACK` is a runtime
override only; the build does not authenticate navigation against a selected
cache identity.

## Linux panel runtime

The Linux package ships `panel-play` beside `tui-play` with the same adjacent
`nav/289/` and `map/289/` resources as the Windows package; the panel's fonts
are compiled in. Build both binaries in the release build (`cargo build
--locked --release`). They are built on Ubuntu 24.04 and need glibc 2.39 or
newer. The builder stays on 24.04 on purpose: its glibc is the package's
minimum. Newer Ubuntu is covered by test environments (the `ubuntu-26.04` CI
lane), never by the builder.

- **Display:** an X11 or Wayland session. winit loads the display libraries at
  runtime: libX11, libX11-xcb, libXcursor, libXi, libxcb, libxkbcommon and
  libxkbcommon-x11 on X11; libwayland-client, libwayland-cursor and
  libxkbcommon on Wayland.
- **Graphics:** the panel draws with wgpu's Vulkan backend, so it needs the
  Vulkan loader (`libvulkan.so.1`) and a Vulkan driver: the GPU vendor's, or
  Mesa lavapipe (`libvulkan_lvp.so`) for software rendering. There is no
  OpenGL fallback for the window. `BOT_CPU=1` draws the game view with the CPU
  rasterizer instead of the GPU renderer; the window still presents through
  Vulkan.
- **Linked libraries** (`ldd` on the builder build): `panel-play` links
  `libasound.so.2` (ALSA, game audio), `libssl.so.3` and `libcrypto.so.3`
  (OpenSSL 3), `libgcc_s.so.1`, `libm.so.6` and `libc.so.6`; `tui-play` links
  the same except ALSA and needs no display or Vulkan.
- **Ubuntu 24.04 packages:** `libasound2t64 libssl3t64 libx11-6 libx11-xcb1
  libxcursor1 libxi6 libxkbcommon0 libxkbcommon-x11-0 libwayland-client0
  libwayland-cursor0 libvulkan1 mesa-vulkan-drivers`.

The Linux package is checked with `package.py --check --platform linux` on the
builder. A real launch of the staged `panel-play` needs a display and Vulkan
driver as listed above; `tui-play` needs neither.

## Saved-data upgrade gate

Run the offline control on a disposable snapshot written and closed by the
shipped 0.3.0 release. Include the revision-289 SQLite database (and any WAL)
and its sealed vault. Use the test account and passphrase, never operator data.
The snapshot must contain a saved preference, loadout, scoped bank hint,
server roster, shared script setting and scoped runtime setting.

```sh
python3 upgrade_test.py control --binary "$NEW_TUI" --snapshot "$SNAPSHOT_030" \
  --pass-file "$TEST_PASSPHRASE_FILE" --account "$TEST_ACCOUNT" --cache "$CACHE" \
  --crc-file "$ARCHIVED_CRC" --work "$NEW_DIR"
```

Supply the complete revision-289 cache and its original 40-byte `/crc` response.
The tool copies committed SQLite data, serves those archived bytes on loopback,
and runs the candidate with all saved users and then an absent user. The final
lookup proves the candidate unlocked the vault and found the earlier users.
The control compares the v8 and v9 data, including reassembled profile settings,
seen presets, and the original sealed vault bytes. A mismatch or an inconclusive
startup fails the gate. This control does not qualify a live login or bank visit.

For the live gate, use the **full shipped release package** (0.3.0 or 0.3.1), not a source
build. Verify the package against its published checksum. Obtain both
executable checksums from that verified package. Start from an interactive
terminal outside tmux. The tool requires tmux, a display, and the release
test engine. Use two disposable test accounts and leave `RS2B0T` unset. Keep
the work directory private. It contains an encrypted test vault and session logs.

```sh
python3 upgrade_test.py live --shipped "$OLD_TUI" --shipped-panel "$OLD_PANEL" \
  --shipped-sha256 "$OLD_TUI_SHA" --panel-sha256 "$OLD_PANEL_SHA" \
  --candidate "$NEW_TUI" --account "$TEST_ACCOUNT" --shared-account "$SECOND_ACCOUNT" \
  --writer-version "$OLD_VERSION" --reader-version "$NEW_VERSION" \
  --cache "$CACHE" --work "$NEW_DIR"
```

`--writer-version` names the release of `--shipped` and `--reader-version` the
release of `--candidate`; both are required. The gate takes each binary's pane
F-keys and the saved-data schema its writer writes from these (`0.3.0` and
`0.3.1` share the F2–F7 sweep; `0.3.2` moved to F2 Fleet, F3 View, F4 Bot,
F5 Script, F6 Map, F7 Chat, F8 Config, F9 Log). A release the gate does not
list is refused. The writer keeps its own sweep, so `0.3.0 → 0.3.1` and
`0.3.1 → 0.3.2` both run.

1. The tool renames the shipped loopback entry to `upgrade-289` with the
   shipped version's `state servers edit` command before that entry binds a vault.
2. In the shipped panel, open Browse and choose **Not now** at the catalog
   prompt. Load the `UpgradeProbe.ts` file at the path printed by the tool.
   With no profile focused, set its `mode` to `shared`. Enable session-file
   logging and quit. Do not import the catalog yet.
3. In the shipped TUI, create both test accounts. Enable automatic login.
   Do not edit or start a script on the second account. Focus the primary
   account and log in. Disable “Pause script on manual movement.” Create
   just one loadout, named `upgrade`, with carry item `Lobster` and quantity `7`.
4. Open a real bank with at least one item, then close it. Keep logging enabled.
5. On the primary account select `UpgradeProbe` from **File**, set `mode` to
   `seed`, start it, then stop it after its `UPGRADE_READ` log appears. Set
   `mode` to `profile`. This gives the runtime store and the per-profile
   setting distinct values. The probe makes no game actions.
6. Set Gatherer `skill` to `Mining`, Grinch `radius` to `7`, and Quester
   `Maximum deaths` to `3`. Leave unqualified guides off. Turn global teleport
   permission off and turn Sherlock's `Allow teleports` on. A global override
   is not evidence that the card kept its setting.
7. Close all dialogs. Leave the primary account focused and the script idle.
   Detach with the tmux prefix followed by `d`. Do not quit the TUI.
8. The tool tests the deferred catalog on a private copy before import. The
   candidate must show the deferred-import row and start the file card with
   the shared setting on the second account. When the shipped panel opens
   again, import the printed `upgrade-catalog` directory and quit. Import
   clears the defer marker, so the two checks require distinct writer states.

The final candidate must show the custom endpoint, restored loadout, movement
preference and catalog card. Its new session log must report the writer's bank
row count and observation time before another bank visit. The file script must
read both its profile setting and its scoped raw runtime value on Start. The tool
also checks the compiled settings and requires each compiled script to reach
working or waiting. The candidate receives no setting edits. Missing data or a
missing observation fails the gate.

### Automated live gate

`upgrade_test.py auto` runs the live shipped → candidate upgrade with no manual
steps. It drives the shipped TUI (verified by `--shipped-sha256`) and then the
candidate through tmux against a local revision-289 engine. It creates two
disposable accounts from `--account-prefix` (default random), skips the tutorial
and teleports with the TUI's built-in commands, and runs a temporary native
`BankTouch.luau` for a real bank visit. It seeds `UpgradeProbe.ts`, configures
the four native cards, imports `upgrade-catalog` in the shipped TUI, and then
checks the candidate's saved data byte for byte (v8 → v9 from a 0.3.0 writer, v9 → v9 from 0.3.1).

```sh
ENGINE_DIR=/path/to/lostcity-289/engine python3 upgrade_test.py auto \
  --shipped "$OLD_TUI" --shipped-sha256 "$OLD_TUI_SHA" --candidate "$NEW_TUI" \
  --writer-version "$OLD_VERSION" --reader-version "$NEW_VERSION" \
  --cache "$ENGINE_DIR/data/pack/client" --work "$NEW_DIR" [--account-prefix u1a2b3c]
```

Requirements: tmux, an engine listening on the revision-289 roster endpoint
(`127.0.0.1:44594` by default), `ENGINE_DIR` set to the engine directory, and
`RS2B0T` unset. The work directory must be new and private; it keeps the
encrypted test vault and session logs. Auto mode does not set the shared-card
override used by `live`, and its accounts remain on the engine afterwards.

The expected raw sentinel is the `SENTINEL` constant in `UpgradeProbe.ts`; the
gate reads it, so change it there when the expected value changes.
