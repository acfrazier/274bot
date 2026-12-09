"""The rs2b0t API drift check against the frozen contract.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
# The compat contract is generated from upstream's rs2b0t-api package at the
# frozen revision named in the tested tree's abi-contract.json. A change in
# either file on upstream main is the signal that a refreeze is due. The
# check is informational: it never changes a cell's outcome or the run's
# exit status.
RS2B0T_API_FILES = ("packages/rs2b0t-api/index.d.ts", "packages/rs2b0t-api/index.js")
RS2B0T_UPSTREAM_REF = "refs/nightly/upstream-main"


RS2B0T_MAX_COMMITS = 10
ABI_CONTRACT_REL = run_nightly.Path("crates/script-js/compat-js/abi-contract.json")
# One fetch per nightly run, not per branch: branches in one process share
# the fetched tip through this cache (success and failure alike).
_api_upstream: dict[tuple[str, str], tuple[str | None, str]] = {}


def read_api_freeze(tree: Path) -> tuple[str, str]:
    """The frozen rs2b0t repository URL and revision from the tested tree.

    Both come from the tree's `abi-contract.json`, never from a constant,
    so the check follows the freeze the compat contract was built from.
    """
    try:
        frozen = run_nightly.json.loads(run_nightly.rtext(tree / run_nightly.ABI_CONTRACT_REL))["frozen_source"]
        return frozen["repository"], frozen["revision"]
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise RuntimeError(f"freeze revision not read from {run_nightly.ABI_CONTRACT_REL}: {error}") from error


def _short_line(text: object, limit: int = 200) -> str:
    """One line of at most `limit` characters for a summary reason."""
    return " ".join(str(text).split())[:limit] or "unknown reason"


def _run_fetch_group(cmd: list[str], env: dict | None, timeout: float | None) -> subprocess.CompletedProcess:
    """Run one fetch in its own process group and capture its output.

    POSIX (`start_new_session=True` in `popen_group`) puts the fetch in a new
    session, so `kill_tree` (`killpg`) reaches `git-remote-https` and any other
    child. This is safe because the new group holds only this fetch subtree;
    the runner keeps its own group. Windows (`CREATE_NEW_PROCESS_GROUP` in
    `popen_group`) isolates the fetch the same way and `kill_tree`
    (`taskkill /T /F`) ends the fetch tree by PID, so only that subtree stops.
    The caller polls `note_quiet_lock` (the runner's existing lock check)
    while the fetch runs; a lock or the timeout kills the whole group.
    """
    proc = run_nightly.popen_group(cmd, env=env, stdin=run_nightly.subprocess.DEVNULL, stdout=run_nightly.subprocess.PIPE,
                       stderr=run_nightly.subprocess.STDOUT, text=True, encoding="utf-8", errors="replace")
    run_nightly.track(proc.pid, lambda: run_nightly.kill_tree(proc.pid, proc))
    started = run_nightly.time.monotonic()
    try:
        out = _poll_fetch(proc, cmd, timeout, started)
    finally:
        run_nightly.untrack(proc.pid)
    return run_nightly.subprocess.CompletedProcess(cmd, proc.returncode, out, None)


def _poll_fetch(proc, cmd: list, timeout, started: float) -> str:
    """Poll the fetch child until it exits, times out, or a quiet lock appears; return its output."""
    while True:
        remaining = None if timeout is None else timeout - (run_nightly.time.monotonic() - started)
        if remaining is not None and remaining <= 0:
            run_nightly.kill_tree(proc.pid, proc)
            proc.wait()
            out, _ = proc.communicate()
            raise run_nightly.subprocess.TimeoutExpired(cmd, timeout, output=out)
        wait_s = 5.0 if remaining is None else min(5.0, remaining)
        try:
            out, _ = proc.communicate(timeout=wait_s)
            return out
        except run_nightly.subprocess.TimeoutExpired:
            _handle_fetch_timeout(proc, cmd, timeout, started)


def _handle_fetch_timeout(proc, cmd: list, timeout, started: float) -> None:
    """After a fetch wait timeout, raise for a quiet lock or the overall timeout; else let polling retry."""
    if run_nightly.note_quiet_lock():
        run_nightly.kill_tree(proc.pid, proc)
        proc.wait()
        proc.communicate()
        raise run_nightly.QuietLockError(f"quiet lock held: {run_nightly._quiet_lock_reason}") from None
    if timeout is not None and run_nightly.time.monotonic() - started >= timeout:
        run_nightly.kill_tree(proc.pid, proc)
        proc.wait()
        proc.communicate()
        raise run_nightly.subprocess.TimeoutExpired(cmd, timeout)


def fetch_upstream_main(catalog: Path, repository: str,
                        timeout: float = run_nightly.RS2B0T_FETCH_TIMEOUT_S) -> str:
    """Fetch upstream `main` into `refs/nightly/upstream-main`; return the tip.

    The fetch moves no branch and no checkout: it only adds objects and that
    one namespaced ref, so the catalog's checked-out commit never changes.
    One fetch per process: later branches reuse the cached tip or failure.
    A held quiet lock stops the fetch before it starts; the timeout and a lock
    that appears during the fetch stop the whole process group.
    """
    key = (str(catalog), repository)
    if key not in run_nightly._api_upstream:
        try:
            run_nightly._api_upstream[key] = _fetch_and_cache(catalog, repository, timeout)
        except run_nightly.subprocess.TimeoutExpired:
            run_nightly._api_upstream[key] = (None, f"fetch timed out after {timeout:g} s")
        except (OSError, RuntimeError) as error:
            run_nightly._api_upstream[key] = (None, run_nightly._short_line(error))
    tip, reason = run_nightly._api_upstream[key]
    if tip is None:
        raise RuntimeError(reason)
    return tip


def _drift_repo(catalog: Path) -> Path:
    """Writable git repo for fetching upstream main: `catalog` when it is a
    git checkout, else a bare mirror under `ROOT/state/rs2b0t-api-drift.git`
    so read-only / `.git`-stripped staged catalogs (such as Mac nightly) still
    report real API drift instead of `UNAVAILABLE`."""
    if (catalog / ".git").exists() or (catalog / "HEAD").is_file():
        return catalog
    bare = run_nightly.ROOT / "state" / "rs2b0t-api-drift.git"
    if not (bare / "HEAD").is_file():
        bare.parent.mkdir(parents=True, exist_ok=True)
        init = run_nightly.run(
            run_nightly.git_cmd("init", "--bare", str(bare)),
            env=run_nightly.git_env(),
            check=False,
        )
        if init.returncode != 0:
            raise RuntimeError(
                f"bare drift mirror init failed (exit {init.returncode}): "
                f"{run_nightly._short_line(init.stdout)}")
    return bare


def _fetch_and_cache(catalog: Path, repository: str, timeout: float) -> tuple:
    """Fetch upstream main and return (tip, ""); raise on any failure."""
    locked = run_nightly.note_quiet_lock()
    if locked:
        raise run_nightly.QuietLockError(f"quiet lock held: {locked}")
    repo = _drift_repo(catalog)
    fetched = run_nightly._run_fetch_group(run_nightly.git_cmd("-C", str(repo), "fetch", "--no-tags", repository,
                                      f"+refs/heads/main:{run_nightly.RS2B0T_UPSTREAM_REF}"),
                              env=run_nightly.git_env(), timeout=timeout)
    if fetched.returncode != 0:
        detail = run_nightly._short_line(fetched.stdout)
        suffix = f": {detail}" if detail != "unknown reason" else ""
        raise RuntimeError(f"fetch failed (exit {fetched.returncode}){suffix}")
    tip = run_nightly.run(run_nightly.git_cmd("-C", str(repo), "rev-parse", f"{run_nightly.RS2B0T_UPSTREAM_REF}^{{commit}}"),
              env=run_nightly.git_env(), check=False).stdout.strip()
    if not tip:
        raise RuntimeError("fetch ok but the upstream ref is empty")
    return tip, ""


def _api_unavailable(repository: str | None, freeze_rev: str | None, reason: object) -> dict:
    """The `rs2b0t_api` metadata for a check that did not run to a diff."""
    return {
        "status": "unavailable",
        "repository": repository,
        "freeze_revision": freeze_rev,
        "freeze_short": (freeze_rev or "")[:8] or None,
        "upstream_revision": None,
        "upstream_short": None,
        "files": {},
        "commits": [],
        "commit_count": 0,
        "reason": run_nightly._short_line(reason),
    }


def check_rs2b0t_api_drift(tree: Path | None, catalog: Path,
                           timeout: float = run_nightly.RS2B0T_FETCH_TIMEOUT_S) -> dict:
    """Compare the frozen rs2b0t API files against upstream `main`.

    The freeze revision comes from the tested tree's `abi-contract.json`.
    Upstream `main` is fetched once per process into the catalog checkout
    (see `fetch_upstream_main`). The result feeds `summary.json`
    (`rs2b0t_api`) and one `summary.md` line. It never raises: every
    failure reports `unavailable`, never `unchanged`.
    """
    try:
        return run_nightly._check_rs2b0t_api_drift(tree, catalog, timeout)
    except Exception as error:  # informational only; the night runs on
        return run_nightly._api_unavailable(None, None, f"check failed: {error}")


def _check_rs2b0t_api_drift(tree: Path | None, catalog: Path, timeout: float) -> dict:
    if tree is None:
        return run_nightly._api_unavailable(None, None, "no tested tree: the sources step did not produce one")
    try:
        repository, freeze_rev = run_nightly.read_api_freeze(tree)
    except RuntimeError as error:
        return run_nightly._api_unavailable(None, None, str(error))
    if not repository or not freeze_rev:
        return run_nightly._api_unavailable(repository or None, freeze_rev or None,
                                "abi-contract.json names no frozen repository or revision")
    try:
        tip = run_nightly.fetch_upstream_main(catalog, repository, timeout)
    except RuntimeError as error:
        return run_nightly._api_unavailable(repository, freeze_rev, str(error))
    base = {
        "repository": repository,
        "freeze_revision": freeze_rev,
        "freeze_short": freeze_rev[:8],
        "upstream_revision": tip,
        "upstream_short": tip[:8],
    }
    return _analyze_drift(base, catalog, freeze_rev, tip)


def _analyze_drift(base: dict, catalog: Path, freeze_rev: str, tip: str) -> dict:
    """Diff the frozen API files against the fetched tip and build the drift result."""
    repo = _drift_repo(catalog)
    if not run_nightly.has_commit(repo, freeze_rev):
        return {**base, "status": "unavailable", "files": {}, "commits": [], "commit_count": 0,
                "reason": f"freeze revision {freeze_rev[:8]} is not in the fetched history"}
    diff = run_nightly.run(run_nightly.git_cmd("-C", str(repo), "diff", "--numstat", freeze_rev, tip,
                       "--", *run_nightly.RS2B0T_API_FILES), env=run_nightly.git_env(), check=False)
    if diff.returncode != 0:
        return {**base, "status": "unavailable", "files": {}, "commits": [], "commit_count": 0,
                "reason": f"comparison failed (exit {diff.returncode})"}
    files = _parse_diff(diff.stdout)
    if not files:
        return {**base, "status": "unchanged", "files": {}, "commits": [], "commit_count": 0}
    logged = run_nightly.run(run_nightly.git_cmd("-C", str(repo), "log", "--format=%H%x00%s", f"{freeze_rev}..{tip}",
                         "--", *run_nightly.RS2B0T_API_FILES), env=run_nightly.git_env(), check=False)
    if logged.returncode != 0:
        detail = run_nightly._short_line(logged.stdout)
        suffix = f": {detail}" if detail != "unknown reason" else ""
        return {**base, "status": "unavailable", "files": {}, "commits": [], "commit_count": 0,
                "reason": f"commit list failed (exit {logged.returncode}){suffix}"}
    entries = _commit_entries(logged.stdout)
    return {**base, "status": "changed", "files": files,
            "commits": entries[:run_nightly.RS2B0T_MAX_COMMITS], "commit_count": len(entries)}


def _parse_diff(stdout: str) -> dict:
    """Per-file added/deleted line counts from a git diff --numstat."""
    files: dict[str, dict[str, int]] = {}
    for line in stdout.splitlines():
        parts = line.split("\t")
        if len(parts) != 3:
            continue
        try:
            added = int(parts[0])
        except ValueError:
            added = 0
        try:
            deleted = int(parts[1])
        except ValueError:
            deleted = 0
        files[parts[2]] = {"added": added, "deleted": deleted}
    return files


def _commit_entries(stdout: str) -> list:
    """The short-sha/subject entries from a git log --format=%H%x00%s."""
    entries = []
    for line in stdout.splitlines():
        sha, _, subject = line.partition("\x00")
        if sha:
            entries.append({"sha": sha[:8], "subject": subject})
    return entries


def api_drift_md_line(info: dict) -> str:
    """The one `summary.md` line for an `rs2b0t_api` metadata dict."""
    if info.get("status") == "unchanged":
        return (f"rs2b0t API: unchanged since {info['freeze_short']} "
                f"(upstream main {info['upstream_short']})")
    if info.get("status") == "changed":
        stats = ", ".join(f"{run_nightly.Path(path).name} +{counts['added']} -{counts['deleted']}"
                          for path, counts in info.get("files", {}).items())
        line = (f"rs2b0t API: CHANGED since freeze {info['freeze_short']} "
                f"(upstream main {info['upstream_short']}): {stats}")
        commits = info.get("commits") or []
        if commits:
            listed = ", ".join(f"{entry['sha']} {entry['subject']}" for entry in commits)
            extra = (info.get("commit_count") or len(commits)) - len(commits)
            if extra > 0:
                listed += f" (+{extra} more)"
            line += f"; commits: {listed}"
        return line
    return f"rs2b0t API: UNAVAILABLE ({info.get('reason') or 'unknown reason'})"
