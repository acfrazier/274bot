"""The runner self-update: candidate check, fetch and re-exec.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
def self_update_enabled() -> bool:
    """NIGHTLY_SELF_UPDATE=1 opts in. Off by default: the update force-checks
    out origin/dev in the runner checkout, so a hand run from a developer
    checkout must never update unless the runner machines opted in."""
    return run_nightly.os.environ.get(run_nightly.SELF_UPDATE_ENV, "0") in ("1", "true", "yes")


def reexec(executable: str, args: list[str], env: dict) -> None:
    """Replace this process with the updated runner.

    On Windows os.execvpe starts a child and the waiting parent exits 0 at
    once, so Task Scheduler would record success whatever the night did;
    there the child runs to the end and its exit code becomes ours.
    """
    if run_nightly.os.name == "nt":
        run_nightly.sys.exit(run_nightly.subprocess.run(args, env=env).returncode)
    run_nightly.os.execvpe(executable, args, env)


def extract_runner_candidate(repo: Path, dest: Path, ref: str = run_nightly.BRANCHES_REF) -> None:
    """Materialize origin/dev's tools/nightly/ under `dest` for the self-check.
    The runner checkout itself is never touched here."""
    names = run_nightly.run(run_nightly.git_cmd("-C", str(repo), "ls-tree", "-r", "--name-only", ref, "tools/nightly"),
                env=run_nightly.git_env()).stdout.split()
    for name in names:
        parts = run_nightly.Path(name).parts
        if not name.startswith("tools/nightly/") or ".." in parts or run_nightly.Path(name).is_absolute():
            raise RuntimeError(f"refusing to extract unsafe path from {ref}: {name!r}")
        target = dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        data = run_nightly.subprocess.run(run_nightly.git_cmd("-C", str(repo), "show", f"{ref}:{name}"),
                              env=run_nightly.git_env(), check=True, stdout=run_nightly.subprocess.PIPE).stdout
        target.write_bytes(data)


def self_check_candidate(candidate: Path, test_file: str = run_nightly.SELF_TEST_FILE,
                         timeout: float = run_nightly.SELF_UPDATE_TIMEOUT_S) -> tuple[bool, str]:
    """py_compile the candidate runner files, then run its own unit tests.
    Return (True, detail) or (False, reason)."""
    nightly_dir = candidate / "tools" / "nightly"
    sources = sorted(str(path) for name in run_nightly.RUNNER_PY_FILES if (path := nightly_dir / name).is_file())
    if not sources:
        return False, "candidate has no runner files"
    sources += sorted(str(path) for name in run_nightly.RUNNER_LIB_DIRS for path in (nightly_dir / name).glob("*.py"))
    compile_ok, compile_reason = _compile_candidate(sources)
    if not compile_ok:
        return False, compile_reason
    test_path = nightly_dir / test_file
    if not test_path.is_file():
        return False, f"candidate has no {test_file}"
    test_ok, test_detail = _run_candidate_tests(candidate, test_path, test_file, timeout)
    if not test_ok:
        return False, test_detail
    return True, f"py_compile ok; {test_file} passed"


def _compile_candidate(sources: list) -> tuple[bool, str]:
    """py_compile the candidate runner files; return (ok, failure reason)."""
    compiled = run_nightly.subprocess.run([run_nightly.sys.executable, "-m", "py_compile", *sources],
                              capture_output=True, text=True)
    if compiled.returncode:
        reason = (compiled.stderr or compiled.stdout).strip().splitlines()
        return False, f"py_compile failed: {reason[-1][:300] if reason else 'unknown error'}"
    return True, ""


def _run_candidate_tests(candidate: Path, test_path: Path, test_file: str, timeout: float) -> tuple[bool, str]:
    """Run the candidate's tests; return (ok, failure detail)."""
    env = {key: value for key, value in run_nightly.os.environ.items() if not key.startswith("NIGHTLY_")}
    env.update(NIGHTLY_ROOT=str(candidate / "self-check-root"), NIGHTLY_SELF_CHECK_ACTIVE="1")
    proc = run_nightly.popen_group([run_nightly.sys.executable, "-B", str(test_path)], cwd=str(candidate),
                       env=env, stdin=run_nightly.subprocess.DEVNULL,
                       stdout=run_nightly.subprocess.PIPE, stderr=run_nightly.subprocess.PIPE, text=True)
    run_nightly.track(proc.pid, lambda: run_nightly.kill_tree(proc.pid, proc))
    try:
        timed_out, stdout, stderr = _communicate_candidate(proc, timeout)
    finally:
        run_nightly.untrack(proc.pid)
    if timed_out:
        return False, f"{test_file} did not finish within {timeout} s"
    if proc.returncode:
        return False, _test_failure_detail(test_file, stdout, stderr)
    return True, ""


def _communicate_candidate(proc, timeout: float) -> tuple[bool, str, str]:
    """Communicate with the candidate test process, killing it on timeout.

    Return (timed_out, stdout, stderr). A first timeout kills the tree and
    retries briefly; a second timeout force-cleans the pipes and reports the
    timeout. stdout/stderr stay empty when the child never produced them.
    """
    try:
        return False, *proc.communicate(timeout=timeout)
    except run_nightly.subprocess.TimeoutExpired:
        return _retry_after_kill(proc)


def _retry_after_kill(proc) -> tuple[bool, str, str]:
    """After the first timeout, kill the tree and retry briefly; report the timeout either way."""
    run_nightly.kill_tree(proc.pid, proc)
    proc.wait()
    try:
        proc.communicate(timeout=15)
    except run_nightly.subprocess.TimeoutExpired:
        _force_cleanup(proc)
    return True, "", ""


def _force_cleanup(proc) -> None:
    """Kill a candidate test process that outlived both communicate windows.

    A kill_tree failure still propagates, after the pipes are closed and a short wait."""
    try:
        run_nightly.kill_tree(proc.pid, proc)
    finally:
        _close_and_wait(proc)


def _close_and_wait(proc) -> None:
    """Close the process's pipes, then wait briefly for it."""
    try:
        _close_pipes(proc)
    finally:
        _wait_quietly(proc)


def _wait_quietly(proc) -> None:
    """Wait up to 5 seconds for the process; a wait failure is ignored."""
    try:
        proc.wait(timeout=5)
    except Exception:
        pass


def _close_pipes(proc) -> None:
    """Close the candidate test process's stdout/stderr pipes."""
    if proc.stdout is not None:
        proc.stdout.close()
    if proc.stderr is not None:
        proc.stderr.close()


def _test_failure_detail(test_file: str, stdout: str, stderr: str) -> str:
    """Name the failing tests from the candidate's test output."""
    tail = (stderr or stdout).strip().splitlines()
    summary_line = tail[-1][:300] if tail else "unknown error"
    # Name the failing tests ("FAIL: test_x (module.Class)"), not
    # only unittest's count line: this detail is all the summary
    # keeps, and a count alone cannot be diagnosed after the fact.
    failing = [line.split(":", 1)[1].split(" (", 1)[0].strip()[:120]
               for line in tail if line.startswith(("FAIL:", "ERROR:"))]
    if failing:
        return f"{test_file} failed: {', '.join(failing[:3])} ({summary_line})"
    return f"{test_file} failed: {summary_line}"


def maybe_self_update(repo: Path, script: Path, argv: list[str] | None = None,
                      _exec: Callable | None = None) -> dict | None:
    """Update the runner checkout to origin/dev and re-execute, after the
    candidate passes its self-check. Return the summary info, or None when
    this process re-executes (the new process reports status "updated"). Only
    the runner checkout (`git -C repo`) is ever touched."""
    if _exec is None:
        _exec = run_nightly.reexec
    head = run_nightly.runner_head(repo)
    early = _early_self_update_status(head)
    if early is not None:
        return early
    try:
        tip = run_nightly.fetch_branch_tip(repo)
    except (run_nightly.subprocess.SubprocessError, OSError) as error:
        return {"status": "fetch-failed", "from": head, "to": head,
                "detail": f"fetch of {run_nightly.BRANCHES_REF} failed ({run_nightly._short_line(error)}); running {head}"}
    if tip == head:
        return {"status": "current", "from": head, "to": tip,
                "detail": f"already at {run_nightly.BRANCHES_REF} {tip}"}
    failure = _check_candidate_update(repo, head, tip)
    if failure is not None:
        return failure
    run_nightly.run(run_nightly.git_cmd("-C", str(repo), "checkout", "--force", "--detach", run_nightly.BRANCHES_REF),
        env=run_nightly.git_env())
    env = dict(run_nightly.os.environ, **{run_nightly.SELF_UPDATE_DONE_ENV: "1", run_nightly.SELF_UPDATE_FROM_ENV: head})
    _exec(run_nightly.sys.executable, [run_nightly.sys.executable, str(script),
                           *(argv if argv is not None else run_nightly.sys.argv[1:])], env)
    return None


def _early_self_update_status(head: str) -> dict | None:
    """The info dict when self-update is disabled or already re-executed; else None."""
    if not run_nightly.self_update_enabled():
        return {"status": "disabled", "from": head, "to": head,
                "detail": f"{run_nightly.SELF_UPDATE_ENV} is not 1; running {head}"}
    if run_nightly.os.environ.get(run_nightly.SELF_UPDATE_DONE_ENV):
        previous = run_nightly.os.environ.get(run_nightly.SELF_UPDATE_FROM_ENV, "")
        detail = f"re-executed after self-update to {head}"
        if previous:
            detail += f" (was {previous})"
        return {"status": "updated", "from": previous or head, "to": head, "detail": detail}
    return None


def _check_candidate_update(repo: Path, head: str, tip: str) -> dict | None:
    """Extract and self-check the candidate; return the failure info dict, or None when it passes."""
    with run_nightly.tempfile.TemporaryDirectory(prefix="nightly-self-update-") as tmp:
        candidate = run_nightly.Path(tmp) / "candidate"
        try:
            run_nightly.extract_runner_candidate(repo, candidate)
        except (run_nightly.subprocess.SubprocessError, OSError, RuntimeError) as error:
            return {"status": "extract-failed", "from": head, "to": tip,
                    "detail": (f"could not extract {run_nightly.BRANCHES_REF} {tip} "
                               f"({run_nightly._short_line(error)}); running {head}")}
        ok, check_detail = run_nightly.self_check_candidate(candidate)
    if not ok:
        return {"status": "check-failed", "from": head, "to": tip,
                "detail": f"candidate {run_nightly.BRANCHES_REF} {tip} failed the self-check "
                          f"({check_detail}); running {head}"}
    return None


def supplied_self_update_info(default: dict) -> dict:
    raw = run_nightly.os.environ.get(run_nightly.SELF_UPDATE_INFO_ENV)
    if raw is None:
        return default
    try:
        supplied = run_nightly.json.loads(raw)
    except (TypeError, ValueError):
        supplied = None
    fields = ("status", "from", "to", "detail")
    if not isinstance(supplied, dict) or any(
            not isinstance(supplied.get(field), str) for field in fields):
        return {"status": "unknown", "from": "unknown", "to": "unknown",
                "detail": "invalid controller self-update metadata"}
    return {field: supplied[field] for field in fields}


def branch_list_text(info: dict) -> str:
    """The one `summary.md` line for a resolve_branch_list info dict."""
    source = info.get("source") or "unknown"
    if source == "github":
        return f"github {run_nightly.BRANCHES_REF} at {info.get('commit')}"
    if source == "local":
        return f"local branches.conf ({info.get('note')})"
    if source == "cli":
        return "command line (--branch)"
    if source == "env":
        return "NIGHTLY_BRANCHES"
    return str(source)


def self_update_text(info: dict) -> str:
    """The one `summary.md` line for a maybe_self_update info dict."""
    status = info.get("status") or "unknown"
    detail = info.get("detail") or ""
    if detail:
        return f"{status}: {detail}"
    return str(status)
