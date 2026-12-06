"""Engine slots, console session and engine/catalog identity.

Every nightly constant and every name the tests patch lives on the
run_nightly facade; this module reads them through `run_nightly.` so
monkeypatches stay effective.
"""

from __future__ import annotations

import run_nightly
CONSOLE_PS = r"""
$ErrorActionPreference = 'Stop'
$consoleUser = [string](Get-CimInstance Win32_ComputerSystem).UserName
$sessions = (query user 2>&1 | Out-String)
$pattern = '(?im)^\s*>?' + [regex]::Escape($env:USERNAME) + '\s+console\s+(\d+)\s+Active'
$m = [regex]::Match($sessions, $pattern)
[ordered]@{
  console_user = $consoleUser
  expected_user = "$env:COMPUTERNAME\$env:USERNAME"
  console_session_id = $(if ($m.Success) { [int]$m.Groups[1].Value } else { $null })
  own_session_id = [int](Get-Process -Id __PID__).SessionId
  query_user = $sessions.Trim()
} | ConvertTo-Json -Compress
"""



def _check_engine_endpoint(host: str, game_port: int, http_port: int) -> tuple[bool, str, str]:
    """Check one engine endpoint's /crc identity and game TCP port."""
    url = f"http://{host}:{http_port}/crc"
    opener = run_nightly.urllib.request.build_opener(run_nightly.urllib.request.ProxyHandler({}))
    try:
        with opener.open(url, timeout=15) as response:
            body = response.read()
    except OSError as error:
        return False, f"{url}: {error}", ""
    digest = run_nightly.hashlib.sha256(body).hexdigest()
    if run_nightly.ENGINE_CRC_SHA256 and (len(body) != 40 or digest != run_nightly.ENGINE_CRC_SHA256):
        return False, (f"identity mismatch: {url}: {len(body)} bytes, sha256 {digest}, "
                       f"expected 40 bytes {run_nightly.ENGINE_CRC_SHA256}"), digest
    try:
        run_nightly.socket.create_connection((host, game_port), timeout=15).close()
    except OSError as error:
        return False, f"{host}:{game_port}: {error}", digest
    return True, f"{host}:{game_port}/{http_port}", digest


def engine_check() -> tuple[bool, str]:
    """A running engine (or every configured slot) answers /crc with its identity and game port."""
    if run_nightly.ENGINE_SLOTS:
        checked: list[str] = []
        first_digest = ""
        for host, game_port, http_port in run_nightly.ENGINE_SLOTS:
            ok, detail, digest = run_nightly._check_engine_endpoint(host, game_port, http_port)
            if not ok:
                return False, detail
            if not first_digest:
                first_digest = digest
            checked.append(detail)
        return True, (
            f"{run_nightly.ENGINE_LABEL} ({len(checked)} slots: {', '.join(checked)}), "
            f"/crc sha256 {first_digest[:16]}"
        )
    ok, detail, digest = run_nightly._check_engine_endpoint(run_nightly.ENGINE_HOST, run_nightly.GAME_PORT, run_nightly.HTTP_PORT)
    if not ok:
        return False, detail
    return True, f"{run_nightly.ENGINE_LABEL} at {detail}, /crc sha256 {digest[:16]}"


def remote_engine_failure(detail: str) -> str:
    """Keep an answered HTTP identity mismatch separate from an unreachable engine."""
    if detail.startswith("identity mismatch:"):
        return f"{run_nightly.ENGINE_LABEL} {detail}"
    return f"{run_nightly.ENGINE_LABEL} not reachable: {detail}"


def copy_engine(run_dir: Path | None) -> None:
    if run_nightly.IS_WINDOWS:
        run_nightly.rmtree(run_nightly.ENGINE_RUN)
        run_nightly.shutil.copytree(run_nightly.ENGINE_PRISTINE, run_nightly.ENGINE_RUN)
    else:
        run_nightly.run(["rsync", "-a", "--delete", f"{run_nightly.ENGINE_PRISTINE}/", f"{run_nightly.ENGINE_RUN}/"],
            log_to=run_dir / "engine-control.log" if run_dir else None)


def engine_start(run_dir: Path) -> tuple[bool, str]:
    """Local: a fresh engine from the pristine copy (empty saves and account DB).

    Remote: a fresh copy of the engine data the clients read, and a check that
    the running engine answers; it is never started, stopped or changed.
    """
    if run_nightly.ENGINE_MODE == "remote":
        run_nightly.copy_engine(run_dir)
        return run_nightly.engine_check()
    run_nightly.engine_stop(None)
    try:
        run_nightly.copy_engine(run_dir)
        run_nightly.run([str(run_nightly.ENGINE_RUN / f"start-{run_nightly.ENGINE_SCRIPT_REVISION}.sh")], cwd=run_nightly.ENGINE_RUN,
            log_to=run_dir / "engine-control.log")
    except run_nightly.subprocess.CalledProcessError as error:
        return False, f"failed to start: {error}"
    return True, "fresh copy started, stopped after the run"


def engine_stop(run_dir: Path | None) -> None:
    if run_nightly.ENGINE_MODE == "remote" or not (run_nightly.ENGINE_RUN / "runtime" / "pids" / "engine.pid").exists():
        return
    control = run_dir / "engine-control.log" if run_dir else None
    run_nightly.run([str(run_nightly.ENGINE_RUN / f"stop-{run_nightly.ENGINE_SCRIPT_REVISION}.sh")], cwd=run_nightly.ENGINE_RUN, log_to=control, check=False,
        quiet_sensitive=False)
    if run_dir:
        engine_log = run_nightly.ENGINE_RUN / "runtime" / "logs" / "engine.log"
        if engine_log.is_file():
            run_nightly.shutil.copyfile(engine_log, run_dir / "engine.log")


def console_session() -> tuple[bool, str, dict]:
    """The scenario driver's checks: this user is the console user, its console
    session is Active (the ID is read, not pinned), and this process runs in it."""
    if not run_nightly.REQUIRE_CONSOLE:
        return True, "console session not required on this platform", {}
    script = run_nightly.CONSOLE_PS.replace("__PID__", str(run_nightly.os.getpid()))
    try:
        out = run_nightly.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script], timeout=60).stdout
        facts = run_nightly.json.loads(out.strip().splitlines()[-1])
    except (run_nightly.subprocess.SubprocessError, OSError, ValueError, IndexError) as error:
        return False, f"BotTest console session not active (check failed: {error})", {}
    failure = _console_facts_failure(facts)
    if failure is not None:
        return False, failure, facts
    return True, f"console session {facts['console_session_id']} active", facts


def _console_facts_failure(facts: dict) -> str | None:
    """The failure message when the console facts do not confirm an active console session; else None."""
    if str(facts.get("console_user", "")).lower() != str(facts.get("expected_user", "")).lower():
        return f"BotTest console session not active (console user is {facts.get('console_user')!r})"
    if facts.get("console_session_id") is None:
        return "BotTest console session not active (query user shows no Active console session)"
    if facts.get("own_session_id") != facts.get("console_session_id"):
        return (f"BotTest console session not active (runner is in session {facts.get('own_session_id')}, "
                f"console is {facts.get('console_session_id')})")
    return None


def git_worktree_identity(root: Path) -> dict[str, object] | None:
    """Identify the committed and dirty source state of one Git-backed tree."""
    try:
        facts = _git_worktree_facts(root)
        if not facts["repo_root_text"] or not run_nightly.re.fullmatch(r"[0-9a-f]{40,64}", facts["head"]):
            return None
        digest = _worktree_digest(facts)
        if digest is None:
            return None
        return {"head": facts["head"], "dirty": bool(facts["status"]), "worktree_sha256": digest}
    except (OSError, run_nightly.subprocess.SubprocessError, UnicodeError, ValueError):
        return None


def _git_worktree_facts(root: Path) -> dict:
    """The repo root, head, status, patch and untracked list of one tree."""
    repo_root_text = run_nightly.run(
        run_nightly.git_cmd("-C", str(root), "rev-parse", "--show-toplevel"), env=run_nightly.git_env()
    ).stdout.strip()
    head = run_nightly.run(
        run_nightly.git_cmd("-C", str(root), "rev-parse", "--verify", "HEAD^{commit}"),
        env=run_nightly.git_env(),
    ).stdout.strip()
    status = run_nightly.run(
        run_nightly.git_cmd("-C", str(root), "status", "--porcelain=v1", "--untracked-files=all", "-z"),
        env=run_nightly.git_env(),
    ).stdout
    patch = run_nightly.run(
        run_nightly.git_cmd("-C", str(root), "diff", "--no-ext-diff", "--no-textconv",
                "--no-color", "--binary", "HEAD"),
        env=run_nightly.git_env(),
    ).stdout
    untracked = run_nightly.run(
        run_nightly.git_cmd("-C", str(root), "ls-files", "--others", "--exclude-standard",
                "-z", "--full-name"),
        env=run_nightly.git_env(),
    ).stdout
    return {"repo_root_text": repo_root_text, "head": head, "status": status,
            "patch": patch, "untracked": untracked}


def _worktree_digest(facts: dict) -> str | None:
    """Hash head, status, patch and every untracked file; None if an untracked path is unreadable."""
    repo_root = run_nightly.Path(facts["repo_root_text"])
    digest = run_nightly.hashlib.sha256()
    digest.update(facts["head"].encode("ascii"))
    digest.update(b"\0")
    digest.update(facts["status"].encode("utf-8"))
    digest.update(b"\0")
    digest.update(facts["patch"].encode("utf-8"))
    for name in facts["untracked"].split("\0"):
        if not name:
            continue
        path = repo_root / name
        if path.is_symlink():
            contents = run_nightly.os.fsencode(run_nightly.os.readlink(path))
        elif path.is_file():
            contents = path.read_bytes()
        else:
            return None
        digest.update(b"\0")
        digest.update(run_nightly.os.fsencode(name))
        digest.update(b"\0")
        digest.update(run_nightly.hashlib.sha256(contents).digest())
    return digest.hexdigest()


def catalog_proof_identity(root: Path) -> dict | None:
    """Bind a clean Git catalog to the release tool's src/bot/scripts digest."""
    try:
        commit = _catalog_clean_git(root)
        if commit is None:
            return None
        return _catalog_identity(root, commit)
    except (OSError, RuntimeError, run_nightly.subprocess.SubprocessError, UnicodeError):
        return None


def _catalog_identity(root: Path, commit: str) -> dict | None:
    """The catalog identity for a clean commit; None when scripts are absent, a symlink or unsafe."""
    scripts = root.resolve() / "src" / "bot" / "scripts"
    if scripts.resolve(strict=True) != scripts:
        return None
    # Match catalog_scripts_digest in tools/release/release.py.
    scanned = _catalog_scan(scripts)
    if scanned is None:
        return None
    files, total = scanned
    if not files:
        return None
    digest = _catalog_digest(scripts, files)
    if digest is None:
        return None
    return {"commit": commit, "clean": True, "sha256": digest}


def _catalog_git(root: Path, *args: str) -> str:
    """One Git query against root, returning its stdout."""
    return run_nightly.run(run_nightly.git_cmd("-C", str(root), *args), env=run_nightly.git_env(), timeout=5).stdout


def _catalog_clean_git(root: Path) -> str | None:
    """The HEAD commit when root is a clean Git catalog root; else None."""
    top = _catalog_git(root, "rev-parse", "--show-toplevel").strip()
    commit = _catalog_git(root, "rev-parse", "--verify", "HEAD^{commit}").strip()
    if (not top or run_nightly.Path(top).resolve() != root.resolve()
            or not run_nightly.re.fullmatch(r"(?:[0-9a-f]{40}|[0-9a-f]{64})", commit)
            or _catalog_git(root, "status", "--porcelain=v1", "--untracked-files=all", "-z")):
        return None
    return commit


def _catalog_scan(scripts: Path) -> tuple[list, int] | None:
    """The relative (path, size) files under scripts and their total size; None on a reparse, odd entry or overflow."""
    files = []
    dirs = [scripts]
    total = 0
    for directory in dirs:
        added = _scan_scripts_dir(scripts, directory, files, dirs)
        if added is None:
            return None
        total += added
        if len(dirs) > 20_000 or len(files) > 20_000 or total > 1 << 30:
            return None
    return files, total


def _scan_scripts_dir(scripts: Path, directory: Path, files: list, dirs: list) -> int | None:
    """Scan one directory into files/dirs and return the bytes added; None on a reparse point or odd entry."""
    added = 0
    with run_nightly.os.scandir(directory) as entries:
        for entry in entries:
            size = _scan_entry(scripts, entry, files, dirs)
            if size is None:
                return None
            added += size
    return added


def _scan_entry(scripts: Path, entry: object, files: list, dirs: list) -> int | None:
    """Classify one directory entry into files/dirs and return the bytes it adds; None if unsafe."""
    info = entry.stat(follow_symlinks=False)
    if getattr(info, "st_file_attributes", 0) & run_nightly.stat.FILE_ATTRIBUTE_REPARSE_POINT:
        return None
    path = run_nightly.Path(entry.path)
    if run_nightly.stat.S_ISDIR(info.st_mode):
        dirs.append(path)
        return 0
    if run_nightly.stat.S_ISREG(info.st_mode) and info.st_size <= 256 * (1 << 20):
        files.append((path.relative_to(scripts), info.st_size))
        return info.st_size
    return None


def _catalog_digest(scripts: Path, files: list) -> str | None:
    """Hash every scanned file's path and bytes; None if a file changed size mid-read."""
    digest = run_nightly.hashlib.sha256()
    for relative, size in sorted(files, key=lambda row: row[0].parts):
        digest.update(relative.as_posix().encode("utf-8"))
        digest.update(b"\0")
        content = _digest_script_file(scripts / relative, size)
        if content is None:
            return None
        digest.update(content)
        digest.update(b"\0")
    return digest.hexdigest()


def _digest_script_file(path: Path, size: int) -> bytes | None:
    """Read a script file's bytes exactly as recorded; None if it changed size mid-read."""
    chunks = []
    remaining = size
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(min(remaining + 1, 1 << 20)), b""):
            remaining -= len(chunk)
            if remaining < 0:
                return None
            chunks.append(chunk)
    if remaining != 0:
        return None
    return b"".join(chunks)


def local_engine_identity() -> dict[str, dict[str, object]] | None:
    """Identify both source roots copied into a local engine instance."""
    engine = run_nightly.git_worktree_identity(run_nightly.ENGINE_PRISTINE / "engine")
    content = run_nightly.git_worktree_identity(run_nightly.ENGINE_PRISTINE / "content")
    if engine is None or content is None:
        return None
    return {"engine": engine, "content": content}


def engine_commits(local_identity: dict | None) -> dict[str, object] | None:
    """Name the engine and content commits: the local git heads when the identity names them,
    else the dispatcher's NIGHTLY_ENGINE_COMMITS; None when neither names them."""
    parts = [local_identity.get(name) if local_identity else None for name in ("engine", "content")]
    if all(isinstance(part, dict) and isinstance(part.get("head"), str) for part in parts):
        return {"engine": parts[0]["head"], "content": parts[1]["head"]}
    return run_nightly.parse_engine_commits(run_nightly.ENGINE_COMMITS_RAW)


def parse_engine_commits(raw: str) -> dict[str, object] | None:
    """Accept {"engine": <40 hex>, "content": <40 hex>}, with "same_repository": true only when
    both name the same commit; anything else is logged and ignored."""
    if not raw:
        return None
    try:
        value = run_nightly.json.loads(raw)
    except ValueError:
        value = None
    if (not isinstance(value, dict)
            or set(value) not in ({"engine", "content"}, {"engine", "content", "same_repository"})
            or not all(isinstance(value[key], str)
                       and run_nightly.re.fullmatch(r"[0-9a-f]{40}", value[key]) for key in ("engine", "content"))
            or ("same_repository" in value
                and (value["same_repository"] is not True or value["engine"] != value["content"]))):
        run_nightly.log(f"NIGHTLY_ENGINE_COMMITS ignored: expected {{\"engine\": sha, \"content\": sha}}, got {raw!r}")
        return None
    commits: dict[str, object] = {"engine": value["engine"], "content": value["content"]}
    if "same_repository" in value:
        commits["same_repository"] = True
    return commits


def engine_commits_text(commits: dict | None) -> str:
    if not commits:
        return "not recorded"
    text = f"engine `{commits['engine']}`, content `{commits['content']}`"
    return f"{text} (same repository)" if commits.get("same_repository") else text


def engine_summary(status: str, local_identity: dict | None) -> dict:
    summary = dict(status=status, mode=run_nightly.ENGINE_MODE, source=run_nightly.engine_source(),
                   commits=run_nightly.engine_commits(local_identity))
    if run_nightly.ENGINE_MODE == "local":
        summary["identity"] = local_identity
    return summary


def engine_source() -> str:
    if run_nightly.ENGINE_MODE == "local":
        return f"{run_nightly.ENGINE_PRISTINE} ({run_nightly.REVISION} engine copy, fresh DB)"
    return (f"{run_nightly.ENGINE_LABEL} (running, shared; never started or stopped), "
            f"{run_nightly.ENGINE_HOST}:{run_nightly.GAME_PORT}/{run_nightly.HTTP_PORT}; client data from {run_nightly.ENGINE_PRISTINE}")


def engine_source_identity(source: object) -> str | None:
    """Normalize only the guest-local root, which changes between fresh Tart clones."""
    if not isinstance(source, str):
        return None
    if run_nightly.ENGINE_MODE == "local":
        suffix = f" ({run_nightly.REVISION} engine copy, fresh DB)"
        if not source.endswith(suffix):
            return None
        return f"{run_nightly.Path(source[:-len(suffix)]).name}{suffix}"
    marker = "; client data from "
    prefix, separator, path = source.rpartition(marker)
    if not separator:
        return None
    return f"{prefix}{marker}{run_nightly.Path(path).name}"
