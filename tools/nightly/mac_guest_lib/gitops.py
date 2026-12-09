"""Runner checkout identity, the self-update gate, branch lists, and source pinning.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple

import nightly_mac_guest

def self_update_enabled() -> bool:
    """NIGHTLY_SELF_UPDATE=1 opts in. Off by default: the update force-checks
    out origin/dev in the runner checkout, so a hand run from a developer
    checkout must never update unless the runner machines opted in."""
    return os.environ.get(nightly_mac_guest.SELF_UPDATE_ENV, "0") in ("1", "true", "yes")



def reexec(executable: str, args: Sequence[str], env: Dict[str, str]) -> None:
    """Replace this process with the updated runner.

    On Windows os.execvpe starts a child and the waiting parent exits 0 at
    once; there the child runs to the end and its exit code becomes ours.
    (The Mac controller never runs on Windows; shared behavior stays here.)
    """
    if os.name == "nt":
        sys.exit(subprocess.run(args, env=env).returncode)
    os.execvpe(executable, args, env)



def runner_head(repo: Path) -> str:
    """The runner checkout's HEAD, or "unknown" when it cannot be read."""
    try:
        result = nightly_mac_guest.git(["-C", str(repo), "rev-parse", "HEAD"], check=False)
    except OSError:
        return "unknown"
    return result.stdout.strip() or "unknown"



def engine_commit(repo: Path) -> Optional[str]:
    """The HEAD commit of a source root that is its own Git repository, or None."""
    try:
        toplevel = nightly_mac_guest.git(["-C", str(repo), "rev-parse", "--show-toplevel"], check=False)
        head = nightly_mac_guest.git(["-C", str(repo), "rev-parse", "--verify", "HEAD^{commit}"], check=False)
    except OSError:
        return None
    if toplevel.returncode or head.returncode:
        return None
    if Path(toplevel.stdout.strip()).resolve() != repo.resolve():
        return None
    commit = head.stdout.strip()
    return commit if re.fullmatch(r"[0-9a-f]{40}", commit) else None



def engine_commits(engine_root: Path) -> Optional[Dict[str, object]]:
    """The engine and content commits that NIGHTLY_ENGINE_COMMITS carries. Separate repositories
    give each tree its own HEAD. One repository holding both trees gives both its HEAD and sets
    same_repository. Anything else records neither."""
    engine = engine_commit(engine_root / "engine")
    content = engine_commit(engine_root / "content")
    if engine is not None and content is not None:
        return {"engine": engine, "content": content}
    if engine is None and content is None and (engine_root / "engine").is_dir() and (engine_root / "content").is_dir():
        head = engine_commit(engine_root)
        if head is not None:
            return {"engine": head, "content": head, "same_repository": True}
    return None



def fetch_branch_tip(repo: Path, timeout: Optional[float] = nightly_mac_guest.FETCH_TIMEOUT_S) -> str:
    """Fetch origin's dev into the runner checkout; return the tip SHA."""
    nightly_mac_guest.git(["-C", str(repo), "fetch", "--prune", "--no-recurse-submodules", "origin",
         f"+refs/heads/dev:refs/remotes/{nightly_mac_guest.BRANCHES_REF}"], timeout=timeout)
    return nightly_mac_guest.git(["-C", str(repo), "rev-parse", nightly_mac_guest.BRANCHES_REF]).stdout.strip()



def read_remote_branches(repo: Path) -> Tuple[List[str], str]:
    """The branch list from origin/dev: fetch, then show the file. Return the
    list and the tip SHA. Raise on a fetch failure or an empty list."""
    tip = nightly_mac_guest.fetch_branch_tip(repo)
    text = nightly_mac_guest.git(["-C", str(repo), "show", f"{nightly_mac_guest.BRANCHES_REF}:{nightly_mac_guest.BRANCHES_REL}"]).stdout
    branches = nightly_mac_guest._validate_branches([line.split("#", 1)[0].strip() for line in text.splitlines()
                                   if line.split("#", 1)[0].strip()])
    if not branches:
        raise nightly_mac_guest.NightlyError(f"{nightly_mac_guest.BRANCHES_REL} on {nightly_mac_guest.BRANCHES_REF} names no branches")
    return branches, tip



def resolve_branches(requested: Optional[Sequence[str]], repo: Path) -> Tuple[List[str], Dict[str, str]]:
    """The night's branches and where they came from.

    Precedence: --branch, then NIGHTLY_BRANCHES, then the GitHub list on
    origin/dev. When the fetch fails, the local file is used and the note
    says so, so a night is never lost to a fetch failure.
    """
    if requested:
        return nightly_mac_guest._validate_branches(list(requested)), {"source": "cli", "commit": "",
                                                     "note": "from --branch"}
    env_branches = os.environ.get("NIGHTLY_BRANCHES", "").split()
    if env_branches:
        return nightly_mac_guest._validate_branches(env_branches), {"source": "env", "commit": "",
                                                  "note": "from NIGHTLY_BRANCHES"}
    try:
        branches, tip = nightly_mac_guest.read_remote_branches(repo)
    except (nightly_mac_guest.NightlyError, subprocess.TimeoutExpired, OSError) as error:
        branches = nightly_mac_guest.read_branches(repo / nightly_mac_guest.BRANCHES_REL, None)
        head = nightly_mac_guest.runner_head(repo)
        return branches, {"source": "local", "commit": head,
                          "note": (f"fetch of {nightly_mac_guest.BRANCHES_REF} failed ({error}); "
                                   f"using local {nightly_mac_guest.BRANCHES_REL}")}
    return branches, {"source": "github", "commit": tip,
                      "note": f"from {nightly_mac_guest.BRANCHES_REF} at {tip}"}



def extract_runner_candidate(repo: Path, dest: Path, ref: str = nightly_mac_guest.BRANCHES_REF) -> None:
    """Materialize origin/dev's tools/nightly/ under `dest` for the self-check.
    The runner checkout itself is never touched here."""
    names = nightly_mac_guest.git(["-C", str(repo), "ls-tree", "-r", "--name-only", ref, "tools/nightly"]).stdout.split()
    for name in names:
        parts = Path(name).parts
        if not name.startswith("tools/nightly/") or ".." in parts or Path(name).is_absolute():
            raise nightly_mac_guest.NightlyError(f"refusing to extract unsafe path from {ref}: {name!r}")
        target = dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        data = subprocess.run(["git", "-c", "credential.helper=", "-C", str(repo),
                               "show", f"{ref}:{name}"],
                              env=nightly_mac_guest.git_env(), check=True, stdout=subprocess.PIPE).stdout
        target.write_bytes(data)



def self_check_candidate(candidate: Path, test_file: str = nightly_mac_guest.SELF_TEST_FILE,
                         timeout: float = nightly_mac_guest.SELF_UPDATE_TIMEOUT_S) -> Tuple[bool, str]:
    """py_compile the candidate runner files, then run its own unit tests.
    Return (True, detail) or (False, reason)."""
    nightly_dir = candidate / "tools" / "nightly"
    sources = sorted(str(path) for name in nightly_mac_guest.RUNNER_PY_FILES if (path := nightly_dir / name).is_file())
    if not sources:
        return False, "candidate has no runner files"
    sources += sorted(str(path) for name in nightly_mac_guest.RUNNER_LIB_DIRS for path in (nightly_dir / name).glob("*.py"))
    compiled = subprocess.run([sys.executable, "-m", "py_compile", *sources],
                              capture_output=True, text=True)
    if compiled.returncode:
        reason = (compiled.stderr or compiled.stdout).strip().splitlines()
        detail = reason[-1][:300] if reason else "unknown error"
        return False, f"py_compile failed: {detail}"
    test_path = nightly_dir / test_file
    if not test_path.is_file():
        return False, f"candidate has no {test_file}"
    return _run_candidate_tests(candidate, test_path, test_file, timeout)


def _run_candidate_tests(candidate: Path, test_path: Path, test_file: str,
                         timeout: float) -> Tuple[bool, str]:
    env = dict(os.environ, NIGHTLY_SELF_CHECK_ACTIVE="1")
    try:
        tested = subprocess.run([sys.executable, "-B", str(test_path)], cwd=str(candidate),
                                env=env, capture_output=True, text=True, timeout=timeout)
    except subprocess.TimeoutExpired:
        return False, f"{test_file} did not finish within {timeout} s"
    if tested.returncode:
        tail = (tested.stderr or tested.stdout).strip().splitlines()
        detail = tail[-1][:300] if tail else "unknown error"
        return False, f"{test_file} failed: {detail}"
    return True, f"py_compile ok; {test_file} passed"



def maybe_self_update(repo: Path, script: Path, argv: Optional[Sequence[str]] = None,
                      _exec: Any = None) -> Optional[Dict[str, str]]:
    """Update the runner checkout to origin/dev and re-execute, after the
    candidate passes its self-check. Return the status info, or None when this
    process re-executes (the new process reports status "updated"). Only the
    runner checkout (`git -C repo`) is ever touched."""
    head = nightly_mac_guest.runner_head(repo)
    gate = _update_gate_info(head)
    if gate is not None:
        return gate
    try:
        tip = nightly_mac_guest.fetch_branch_tip(repo)
    except (nightly_mac_guest.NightlyError, subprocess.TimeoutExpired, OSError) as error:
        return {"status": "fetch-failed", "from": head, "to": head,
                "detail": f"fetch of {nightly_mac_guest.BRANCHES_REF} failed ({error}); running {head}"}
    if tip == head:
        return {"status": "current", "from": head, "to": tip,
                "detail": f"already at {nightly_mac_guest.BRANCHES_REF} {tip}"}
    with tempfile.TemporaryDirectory(prefix="nightly-self-update-") as tmp:
        candidate = Path(tmp) / "candidate"
        failure = _extract_and_check_candidate(repo, candidate, tip)
    if failure is not None:
        return failure
    nightly_mac_guest.git(["-C", str(repo), "checkout", "--force", "--detach", nightly_mac_guest.BRANCHES_REF])
    env = dict(os.environ, **{nightly_mac_guest.SELF_UPDATE_DONE_ENV: "1", nightly_mac_guest.SELF_UPDATE_FROM_ENV: head})
    if _exec is None:
        _exec = nightly_mac_guest.reexec
    _exec(sys.executable, [sys.executable, str(script),
                           *(list(argv) if argv is not None else sys.argv[1:])], env)
    return None


def _update_gate_info(head: str) -> Optional[Dict[str, str]]:
    """Status info when self-update is disabled or this process already re-executed."""
    if not nightly_mac_guest.self_update_enabled():
        return {"status": "disabled", "from": head, "to": head,
                "detail": f"{nightly_mac_guest.SELF_UPDATE_ENV} is not 1; running {head}"}
    if os.environ.get(nightly_mac_guest.SELF_UPDATE_DONE_ENV):
        previous = os.environ.get(nightly_mac_guest.SELF_UPDATE_FROM_ENV, "")
        detail = f"re-executed after self-update to {head}"
        if previous:
            detail += f" (was {previous})"
        return {"status": "updated", "from": previous or head, "to": head, "detail": detail}
    return None


def _extract_and_check_candidate(repo: Path, candidate: Path,
                                 tip: str) -> Optional[Dict[str, str]]:
    """Failure info when the candidate cannot be extracted or fails its check."""
    head = nightly_mac_guest.runner_head(repo)
    try:
        nightly_mac_guest.extract_runner_candidate(repo, candidate)
    except (nightly_mac_guest.NightlyError, subprocess.SubprocessError, OSError) as error:
        return {"status": "extract-failed", "from": head, "to": tip,
                "detail": (f"could not extract {nightly_mac_guest.BRANCHES_REF} {tip} "
                           f"({error}); running {head}")}
    ok, check_detail = nightly_mac_guest.self_check_candidate(candidate)
    if not ok:
        return {"status": "check-failed", "from": head, "to": tip,
                "detail": (f"candidate {nightly_mac_guest.BRANCHES_REF} {tip} failed the self-check "
                           f"({check_detail}); running {head}")}
    return None



def branch_slug(branch: str) -> str:
    return re.sub(r"[^A-Za-z0-9._-]", "-", branch)



def _validate_branches(branches: Sequence[str]) -> List[str]:
    ordered: List[str] = []
    for branch in branches:
        if not branch or branch.startswith("-"):
            raise nightly_mac_guest.NightlyError(f"invalid branch name: {branch!r}")
        if nightly_mac_guest.git(["check-ref-format", "--branch", branch], check=False).returncode:
            raise nightly_mac_guest.NightlyError(f"invalid branch name: {branch!r}")
        if branch not in ordered:
            ordered.append(branch)
    if not ordered:
        raise nightly_mac_guest.NightlyError("the nightly branch list is empty")
    return ordered



def read_branches(path: Path, requested: Optional[Sequence[str]]) -> List[str]:
    if requested:
        branches = list(requested)
    else:
        branches = _read_branch_file(path)
    return nightly_mac_guest._validate_branches(branches)


def _read_branch_file(path: Path) -> List[str]:
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError as error:
        raise nightly_mac_guest.NightlyError(f"cannot read branch list {path}: {error}") from error
    return [line.strip() for line in lines
            if line.strip() and not line.lstrip().startswith("#")]



def git_has_commit(repository: Path, commit: str) -> bool:
    return nightly_mac_guest.git(["-C", str(repository), "cat-file", "-e", f"{commit}^{{commit}}"], check=False).returncode == 0



def config_value(config_file: Path, key: str) -> Optional[str]:
    result = nightly_mac_guest.git(["config", "--file", str(config_file), "--get", key], check=False)
    return result.stdout.strip() if result.returncode == 0 else None



def submodule_specs(config_file: Path) -> List[Tuple[str, str, str, Optional[str]]]:
    urls = nightly_mac_guest.git(["config", "--file", str(config_file), "--get-regexp",
                r"^submodule\..*\.url$"], check=False)
    if urls.returncode not in (0, 1):
        raise nightly_mac_guest.NightlyError(f"cannot read submodule configuration from {config_file}")
    specs: List[Tuple[str, str, str, Optional[str]]] = []
    for line in urls.stdout.splitlines():
        key, _, url = line.partition(" ")
        name = key[len("submodule."):-len(".url")]
        path = nightly_mac_guest.config_value(config_file, f"submodule.{name}.path")
        branch = nightly_mac_guest.config_value(config_file, f"submodule.{name}.branch")
        if not path or not url:
            raise nightly_mac_guest.NightlyError(f"incomplete submodule configuration for {name}")
        specs.append((name, path, url, branch))
    return specs



def pin_sources(source_url: str, branches: Sequence[str], input_root: Path) -> Dict[str, str]:
    """Fetch each branch once into a readonly local bare source, then pin its modules."""
    source = input_root / "source.git"
    nightly_mac_guest.git(["init", "--bare", "-q", str(source)])
    commits = _fetch_branch_commits(source, source_url, branches)
    mirrors = _pin_submodule_mirrors(source, input_root, commits)
    _write_pins_metadata(input_root, source_url, commits, mirrors)
    return commits


def _fetch_branch_commits(source: Path, source_url: str,
                          branches: Sequence[str]) -> Dict[str, str]:
    commits: Dict[str, str] = {}
    for branch in branches:
        refspec = f"+refs/heads/{branch}:refs/heads/{branch}"
        nightly_mac_guest.git(["-C", str(source), "fetch", "--no-tags", "--force", source_url, refspec])
        commits[branch] = nightly_mac_guest.git([
            "-C", str(source), "rev-parse", "--verify", f"refs/heads/{branch}^{{commit}}"
        ]).stdout.strip()
        nightly_mac_guest.log(f"pinned {branch} at {commits[branch]}")
    return commits


def _pin_submodule_mirrors(source: Path, input_root: Path,
                           commits: Dict[str, str]) -> Dict[str, Path]:
    mirrors: Dict[str, Path] = {}
    urls: Dict[str, List[Tuple[str, Optional[str]]]] = {}
    for branch, commit in commits.items():
        config_text = nightly_mac_guest.git(["-C", str(source), "show", f"{commit}:.gitmodules"], check=False)
        if config_text.returncode:
            continue
        config_file = input_root / f"gitmodules-{nightly_mac_guest.branch_slug(branch)}.tmp"
        config_file.write_text(config_text.stdout, encoding="utf-8")
        try:
            specs = nightly_mac_guest.submodule_specs(config_file)
            for spec in specs:
                _pin_one_submodule(source, input_root, branch, commit, spec,
                                   mirrors=mirrors, urls=urls)
        finally:
            config_file.unlink(missing_ok=True)
    return mirrors


def _pin_one_submodule(source: Path, input_root: Path, branch: str, commit: str,
                       spec: Tuple[str, str, str, Optional[str]], *,
                       mirrors: Dict[str, Path],
                       urls: Dict[str, List[Tuple[str, Optional[str]]]]) -> None:
    name, path, url, sub_branch = spec
    tree = nightly_mac_guest.git(["-C", str(source), "ls-tree", commit, "--", path]).stdout.strip()
    fields = tree.split()
    if len(fields) < 3 or fields[0] != "160000" or fields[1] != "commit":
        raise nightly_mac_guest.NightlyError(f"{branch} has no pinned submodule at {path}")
    pinned = fields[2]
    mirror = mirrors.setdefault(
        name, input_root / "submodules" / f"{nightly_mac_guest.branch_slug(name)}.git")
    if not mirror.exists():
        mirror.parent.mkdir(parents=True, exist_ok=True)
        nightly_mac_guest.git(["init", "--bare", "-q", str(mirror)])
    if not nightly_mac_guest.git_has_commit(mirror, pinned):
        urls.setdefault(name, []).append((url, sub_branch))
        if not _fetch_pinned_commit(mirror, urls, name, pinned, branch, path):
            raise nightly_mac_guest.NightlyError(
                f"could not stage pinned submodule commit {pinned} for {branch}:{path}"
            )


def _fetch_pinned_commit(mirror: Path, urls: Dict[str, List[Tuple[str, Optional[str]]]],
                         name: str, pinned: str, branch: str, path: str) -> bool:
    for candidate_url, candidate_branch in urls[name]:
        if candidate_branch:
            branch_ref = f"+refs/heads/{candidate_branch}:refs/heads/{candidate_branch}"
            nightly_mac_guest.git(["-C", str(mirror), "fetch", "--no-tags", candidate_url, branch_ref], check=False)
        if nightly_mac_guest.git_has_commit(mirror, pinned):
            return True
        nightly_mac_guest.git(["-C", str(mirror), "fetch", "--no-tags", candidate_url, pinned], check=False)
        if nightly_mac_guest.git_has_commit(mirror, pinned):
            return True
    return False


def _write_pins_metadata(input_root: Path, source_url: str, commits: Dict[str, str],
                         mirrors: Dict[str, Path]) -> None:
    metadata = {
        "branches": commits,
        "source": source_url,
        "submodules": {
            name: str(path.relative_to(input_root)) for name, path in mirrors.items()
        },
    }
    (input_root / "branch-pins.json").write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
