"""Anonymous git: branch lists, tree updates and commit identity.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
def catalog_cells(tree: Path) -> list[str]:
    """Scenario names from the checked-out catalog's registries, in order."""
    text = run_nightly.rtext(tree / run_nightly.CATALOG_RS)
    start = text.index("const REGISTRY: &[Entry] = &[")
    end = text.index("\n];", start)
    block = text[start:end]
    names = run_nightly.re.findall(r'Entry::(?:new|fallible)\(\s*"([A-Za-z0-9_]+)"', block)
    entries = len(run_nightly.re.findall(r"Entry::(?:new|fallible)\(", block))
    if not names or len(names) != entries:
        raise RuntimeError(
            f"{run_nightly.CATALOG_RS}: parsed {len(names)} names from {entries} REGISTRY entries; "
            "the registry format changed, update catalog_cells()")

    file_start = text.find("const FILE_REGISTRY: &[FileEntry] = &[")
    if file_start >= 0:
        file_end = text.index("\n];", file_start)
        file_block = text[file_start:file_end]
        file_names = run_nightly.re.findall(
            r'FileEntry\s*\{\s*name\s*:\s*"([A-Za-z0-9_]+)"', file_block)
        file_entries = len(run_nightly.re.findall(r"FileEntry\s*\{", file_block))
        if len(file_names) != file_entries:
            raise RuntimeError(
                f"{run_nightly.CATALOG_RS}: parsed {len(file_names)} names from "
                f"{file_entries} FILE_REGISTRY entries; the registry format changed, "
                "update catalog_cells()")
        seen = set(names)
        for name in file_names:
            if name not in seen:
                names.append(name)
                seen.add(name)
    return names


def runner_head(repo: Path) -> str:
    """The runner checkout's HEAD, or "unknown" when it cannot be read."""
    try:
        return run_nightly.run(run_nightly.git_cmd("-C", str(repo), "rev-parse", "HEAD"), env=run_nightly.git_env()).stdout.strip()
    except (run_nightly.subprocess.SubprocessError, OSError):
        return "unknown"


def fetch_branch_tip(repo: Path, timeout: float | None = run_nightly.FETCH_TIMEOUT_S) -> str:
    """Fetch origin's dev into the runner checkout; return the tip SHA."""
    run_nightly.run(run_nightly.git_cmd("-C", str(repo), "fetch", "--prune", "--no-recurse-submodules", "origin",
                f"+refs/heads/dev:refs/remotes/{run_nightly.BRANCHES_REF}"),
        env=run_nightly.git_env(), timeout=timeout)
    return run_nightly.run(run_nightly.git_cmd("-C", str(repo), "rev-parse", run_nightly.BRANCHES_REF), env=run_nightly.git_env()).stdout.strip()


def parse_branch_lines(text: str) -> list[str]:
    """One branch per line; `#` starts a comment, like read_list."""
    return [row for line in text.splitlines()
            if (row := line.split("#", 1)[0].strip())]


def read_remote_branches(repo: Path) -> tuple[list[str], str]:
    """The branch list from origin/dev: fetch, then show the file. Return the
    list and the tip SHA. Raise on a fetch failure or an empty list."""
    tip = run_nightly.fetch_branch_tip(repo)
    text = run_nightly.run(run_nightly.git_cmd("-C", str(repo), "show", f"{run_nightly.BRANCHES_REF}:{run_nightly.BRANCHES_REL}"),
               env=run_nightly.git_env()).stdout
    branches = run_nightly.parse_branch_lines(text)
    if not branches:
        raise RuntimeError(f"{run_nightly.BRANCHES_REL} on {run_nightly.BRANCHES_REF} names no branches")
    return branches, tip


def resolve_branch_list(requested: list[str] | None, repo: Path,
                        local_path: Path | None = None) -> tuple[list[str], dict]:
    """The night's branches and where they came from.

    Precedence: --branch, then NIGHTLY_BRANCHES, then the GitHub list on
    origin/dev. When the fetch fails, the local file is used and the note
    says so, so a night is never lost to a fetch failure.
    """
    if requested:
        return list(requested), {"source": "cli", "commit": "",
                                 "note": "from --branch"}
    env_branches = run_nightly.os.environ.get("NIGHTLY_BRANCHES", "").split()
    if env_branches:
        return env_branches, {"source": "env", "commit": "",
                              "note": "from NIGHTLY_BRANCHES"}
    local_path = local_path or run_nightly.HERE / "branches.conf"
    try:
        branches, tip = run_nightly.read_remote_branches(repo)
    except (run_nightly.subprocess.SubprocessError, OSError, RuntimeError) as error:
        branches = run_nightly.parse_branch_lines(run_nightly.rtext(local_path))
        head = run_nightly.runner_head(repo)
        return branches, {"source": "local", "commit": head,
                          "note": (f"fetch of {run_nightly.BRANCHES_REF} failed "
                                   f"({run_nightly._short_line(error)}); using local {local_path.name}")}
    return branches, {"source": "github", "commit": tip,
                      "note": f"from {run_nightly.BRANCHES_REF} at {tip}"}


def git_head(path: Path) -> str:
    try:
        return run_nightly.run(run_nightly.git_cmd("-C", str(path), "rev-parse", "--short=9", "HEAD")).stdout.strip() or "unknown"
    except (run_nightly.subprocess.CalledProcessError, OSError):
        return "unknown"


def current_runner_commit() -> str:
    override = run_nightly.os.environ.get(run_nightly.RUNNER_COMMIT_ENV)
    if override is None:
        return run_nightly.git_head(run_nightly.RUNNER_REPO)
    if run_nightly.re.fullmatch(r"[0-9a-f]{40}", override):
        return override[:9]
    if run_nightly.re.fullmatch(r"[0-9a-f]{9}", override):
        return override
    return "unknown"


def mirror_fetch(url: str, mirror: Path, refspecs: list[str], build_log: Path) -> None:
    env = run_nightly.git_env()
    if not (mirror / "HEAD").exists():
        mirror.parent.mkdir(parents=True, exist_ok=True)
        run_nightly.run(run_nightly.git_cmd("init", "--bare", "-q", str(mirror)), env=env, log_to=build_log)
    run_nightly.run(run_nightly.git_cmd("-C", str(mirror), "fetch", "-q", "--no-tags", url, *refspecs), env=env, log_to=build_log)


def has_commit(repo: Path, sha: str) -> bool:
    return run_nightly.run(run_nightly.git_cmd("-C", str(repo), "cat-file", "-e", f"{sha}^{{commit}}"), check=False).returncode == 0


def update_tree(branch: str, tree: Path, build_log: Path) -> tuple[str, str]:
    env = run_nightly.git_env()
    if not (tree / ".git").exists():
        tree.parent.mkdir(parents=True, exist_ok=True)
        run_nightly.run(run_nightly.git_cmd("clone", "--no-checkout", run_nightly.REPO_URL, str(tree)), env=env, log_to=build_log)
    git = run_nightly.git_cmd("-C", str(tree))
    run_nightly.run(git + ["remote", "set-url", "origin", run_nightly.REPO_URL], env=env, log_to=build_log)
    run_nightly.run(git + ["fetch", "--prune", "origin", f"+refs/heads/{branch}:refs/remotes/origin/{branch}"],
        env=env, log_to=build_log)
    run_nightly.run(git + ["checkout", "--force", "--detach", f"origin/{branch}"], env=env, log_to=build_log)
    run_nightly.run(git + ["submodule", "sync", "--recursive"], env=env, log_to=build_log)
    run_nightly.run(git + ["submodule", "update", "--init", "--recursive", "--force"], env=env, log_to=build_log)
    run_nightly.run(git + ["clean", "-ffdxq"], env=env, log_to=build_log)
    run_nightly.run(git + ["submodule", "foreach", "--recursive", "git clean -ffdxq"], env=env, log_to=build_log)
    full = run_nightly.run(git + ["rev-parse", "HEAD"]).stdout.strip()
    return full, full[:9]
