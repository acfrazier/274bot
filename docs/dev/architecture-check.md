# Architecture check in detail

> **Audience:** contributors who change a crate dependency, a Cargo feature or
> an API seam, and anyone who needs to reproduce the CI architecture check.
> The short version is in
> [CONTRIBUTING.md](../../CONTRIBUTING.md#run-the-checks).
>
> The rules live in this repository, in
> [`tools/architecture/crate-edges.toml`](../../tools/architecture/crate-edges.toml),
> and change through ordinary review.

```bash
# Workspace crate graph (Python 3.11+; CI pins 3.14.8). Needs `cargo` for
# `cargo metadata --no-deps`; it builds nothing. This does not replace fmt,
# Clippy or tests. --root selects the candidate product tree.
python3 -B tools/architecture/check_crate_edges.py --self-test
python3 -B tools/architecture/check_crate_edges.py
python3 -B tools/architecture/check_crate_edges.py --root /path/to/tree
```

`cargo run --locked -p xtask -- ci crate-edges` and `... crate-edges-selftest`
run the same commands with the first Python 3.11 or later they find: `PYTHON3`
if set, else `python3`, then `python3.15` down to `python3.11`, then the
Homebrew and `/usr/local` `python3`. They fail with a clear message if none
qualifies.

Crate edges are an explicit allowlist: one `[[allow]]` row per
`from -> to` pair in `crate-edges.toml`, with the permitted kinds (`normal`,
`optional`, `dev`, `build`), a `reason`, and optional feature limits (see
[docs/dev/architecture.md](architecture.md)). A new crate, crate edge, edge
kind, optional-dependency activation by `default`, path package or root patch
needs a matching edit to `crate-edges.toml` in the same change. Edges are
checked across all Cargo target tables uniformly; the checker does not pin
individual `cfg(...)` target strings, so moving an existing edge to another
target table needs no policy edit. The checker also fails on an unlisted or
absent workspace member, a stale `[[allow]]` row, a feature entry that forwards
a feature an edge does not allow, a cycle among `normal`, `optional` and
`build` edges, a `git` source (including in path packages), a `[replace]`
entry, a root `[patch.*]` entry that is not an exact `path`-only
`[patch.crates-io]` entry listed in `[root_patches]`, and a `.cargo/config`
override in the root, a member or a path package. Registry crates are not checked here;
`tools/architecture/native_dependencies.py` checks their per-feature surface.
Lifecycle, FlatBuffer isolate/host wire, last-FBO, and JS-shim policy are
review requirements, not this checker.

GitHub Actions runs the same two manifests after installing ALSA + X11
headers (`libasound2-dev` — panel pulls client `audio` / cpal), plus the
feature-gated test lanes (`script-js` tests and V8-free `script --no-default-features`,
host `performance-profile`, host-play/panel/tui `memory-profile`, host-play
`memory-profile-no-alloc`, panel `render-diagnostics`) and the architecture
job: `cargo run --locked -p xtask -- ci crate-edges-selftest` and
`... ci crate-edges`, which run the two commands above, then the FlatBuffer
bindings check. `path-schema`, `live-harness` and `test-support` are
exercised through the workspace test lane's feature unification. The separate
`grinch-oracles` lane explicitly enables `live-harness,test-support` and runs
`cargo test -p host-play --features live-harness,test-support --test grinch_live`,
so the offline Grinch oracles do not depend on workspace feature unification.
No CI lane runs `LIVE=1` tests. Independent test commands run as parallel matrix lanes;
the required `test` status aggregates every lane. It is still a **subset**:
`SKIP_GPU=1` (no adapter on those VMs) and never `LIVE=1`. A green GH job is
not a headed or engine pass.
