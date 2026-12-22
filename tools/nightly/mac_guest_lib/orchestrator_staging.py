"""Input staging for the nightly controller: tree copies, pins, and path maps.

Every nightly constant and every name the tests patch lives on the
nightly-mac-guest.py facade; this module reads them through
`nightly_mac_guest.` so monkeypatches stay effective.
"""

from __future__ import annotations

import json
import re
import shutil
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import nightly_mac_guest


def _write_staged_engine_heads(staged_root: Path, commits: Dict[str, object]) -> None:
    for part in ("engine", "content"):
        head = commits.get(part)
        target = staged_root / part
        if isinstance(head, str) and target.is_dir():
            (target / ".git-head").write_text(f"{head}\n", encoding="utf-8")


class StagingMixin:
    def stage_input_tree(self, input_root: Path) -> None:
        input_root.mkdir(parents=True, exist_ok=False)
        self.input_unavailable = self.settings.unavailable_inputs()
        self._stage_core_trees(input_root)
        self._stage_optional_inputs(input_root)
        self._stage_pins(input_root)

    def _stage_core_trees(self, input_root: Path) -> None:
        nightly_mac_guest.copy_tree(self.settings.runner, input_root / "runner", kind="runner")
        nightly_mac_guest.copy_tree(self.settings.catalog, input_root / "catalog", kind="catalog")
        nightly_mac_guest.copy_tree(self.settings.engine_a, input_root / "engine-a", kind="engine")
        engines = {"main": self.settings.engine_a}
        staged_engines = {"main": input_root / "engine-a"}
        if self.settings.engine_q is not None:
            nightly_mac_guest.copy_tree(self.settings.engine_q, input_root / "engine-q", kind="engine")
            engines["quest"] = self.settings.engine_q
            staged_engines["quest"] = input_root / "engine-q"
        self.engine_commits = {job: commits for job, root in engines.items()
                               if (commits := nightly_mac_guest.engine_commits(root)) is not None}
        for job, commits in self.engine_commits.items():
            _write_staged_engine_heads(staged_engines[job], commits)
        patched = self.settings.lockstep_engine
        if patched is not None:
            if not (patched / "src/app.ts").is_file():
                patched = patched / "engine"
            nightly_mac_guest.copy_tree(patched, input_root / "lockstep-engine", kind="engine")
            if (head := nightly_mac_guest.engine_commit(patched)) is not None:
                (input_root / "lockstep-engine" / ".git-head").write_text(f"{head}\n", encoding="utf-8")

    def _stage_optional_inputs(self, input_root: Path) -> None:
        if self.settings.purged_data.is_dir():
            nightly_mac_guest.copy_tree(self.settings.purged_data, input_root / "purged-data", kind="purged")
        for source, name in (
            (self.settings.game_data_274_engine, "game-data-274-engine"),
            (self.settings.game_data_274_content, "game-data-274-content"),
        ):
            if source is not None:
                nightly_mac_guest.copy_tree(source, input_root / name, kind="engine")
        shutil.copy2(str(self.settings.isohome), str(input_root / "isohome"))
        nightly_mac_guest.copy_tree(self.settings.root / "fixtures", input_root / "fixtures", kind="fixtures")
        if self.settings.nav_fixture is not None:
            for source, name in (
                (self.settings.nav_fixture, "nav-fixture.navpack"),
                (self.settings.nav_fixture.with_suffix(".navflags"), "nav-fixture.navflags"),
            ):
                if source.is_file():
                    shutil.copy2(str(source), str(input_root / "fixtures" / name))
        if self.settings.nav_snapshot.is_dir():
            nightly_mac_guest.copy_tree(self.settings.nav_snapshot, input_root / "nav-snapshot", kind="snapshot")
        if self.settings.multiway_csv is not None and self.settings.multiway_csv.is_file():
            shutil.copy2(str(self.settings.multiway_csv), str(input_root / "multiway.csv"))
        if self.settings.catalogs_root is not None and self.settings.catalogs_root.is_dir():
            nightly_mac_guest.copy_tree(self.settings.catalogs_root, input_root / "catalogs", kind="catalog")
        if self.settings.frozen_catalog is not None and self.settings.frozen_catalog.is_dir():
            frozen = input_root / "frozen-catalog"
            nightly_mac_guest.git(["clone", "--no-local", "--no-hardlinks", "--depth", "1",
                 str(self.settings.frozen_catalog), str(frozen)])

    def _stage_pins(self, input_root: Path) -> None:
        if self.host_input_root is not None and input_root != self.host_input_root:
            self._stage_pinned_inputs(input_root)
        else:
            self.pins = nightly_mac_guest.pin_sources(self.settings.source_repo, self.branches, input_root)

    def _stage_pinned_inputs(self, input_root: Path) -> None:
        pinned = self.host_input_root
        nightly_mac_guest.copy_tree(pinned / "source.git", input_root / "source.git", kind="snapshot")
        staged_submodules = pinned / "submodules"
        if staged_submodules.is_dir():
            destination = input_root / "submodules"
            destination.mkdir()
            for mirror in sorted(staged_submodules.iterdir(), key=lambda path: path.name):
                nightly_mac_guest.copy_tree(mirror, destination / mirror.name, kind="snapshot")
        shutil.copy2(str(pinned / "branch-pins.json"), str(input_root / "branch-pins.json"))

    def stage_inputs(self) -> None:
        if self.vm.session is None:
            raise nightly_mac_guest.NightlyError("Tart session is not available for input staging")
        share = Path(self.vm.session["share"])
        self.input_root = share / "input"
        self.control_root = share / "control"
        self.check_disk()
        self.stage_input_tree(self.input_root)
        self.control_root.mkdir(parents=True, exist_ok=False)
        self.previous_runs_root = self.stage_previous_run_summaries()
        for path in sorted(self.input_root.iterdir(), key=lambda item: item.name):
            nightly_mac_guest.make_readonly(path)
        nightly_mac_guest.make_readonly(self.input_root)
        nightly_mac_guest.write_supervisor(self.control_root / "supervisor.sh")
        nightly_mac_guest.make_readonly(self.control_root)
        self.vm.supervisor_path = self.control_root / "supervisor.sh"
        (share / "results").mkdir(exist_ok=True)
        (share / "quiet").mkdir(exist_ok=True)
        self.write_status("inputs staged")
        nightly_mac_guest.log("staged runner source, vendor pins, catalog, engine source trees, fixtures, and nav snapshot")
        self.check_disk()

    def input_paths(self) -> Dict[str, str]:
        if self.input_root is None or self.vm.session is None:
            raise nightly_mac_guest.NightlyError("nightly inputs are not staged")
        share_input = f"{nightly_mac_guest.GUEST_SHARE}/input"
        guest_home = Path(str(self.vm.session["guest_home"]))
        guest_root = guest_home / "nightly"
        tools_root = guest_home / "toolchains"
        return {
            "guest_home": str(guest_home),
            "guest_root": str(guest_root),
            "tools_root": str(tools_root),
            "input": share_input,
            "runner": f"{share_input}/runner",
            "previous_runs": f"{share_input}/previous-runs",
            "script": f"{share_input}/runner/tools/nightly/nightly-mac-guest.py",
            "source": f"{share_input}/source.git",
            "catalog": f"{share_input}/catalog",
            "fixtures": f"{share_input}/fixtures",
            "frozen_catalog": f"{share_input}/frozen-catalog",
            "catalogs_root": f"{share_input}/catalogs",
            "multiway_csv": f"{share_input}/multiway.csv",
            "nav_snapshot": str(guest_root / "nav-snapshot"),
            "quiet_lock": f"{nightly_mac_guest.GUEST_SHARE}/quiet/MAC-QUIET.lock",
            "outbox": f"{nightly_mac_guest.GUEST_SHARE}/results",
            "purged_data": str(guest_root / "purged-data"),
            "game_data_274_engine": str(guest_root / "game-data-274-engine"),
            "game_data_274_content": str(guest_root / "game-data-274-content"),
        }

    def host_paths(self) -> Dict[str, str]:
        if (self.host_work is None or self.host_root is None or self.host_home is None
                or self.host_input_root is None):
            raise nightly_mac_guest.NightlyError("headless host inputs are not staged")
        input_root = self.host_input_root
        return {
            "guest_home": str(self.host_home),
            "guest_root": str(self.host_root),
            "tools_root": str(self.host_home / "toolchains"),
            "input": str(input_root),
            "runner": str(input_root / "runner"),
            "previous_runs": str(input_root / "previous-runs"),
            "script": str(input_root / "runner/tools/nightly/nightly-mac-guest.py"),
            "source": str(input_root / "source.git"),
            "catalog": str(input_root / "catalog"),
            "fixtures": str(input_root / "fixtures"),
            "frozen_catalog": str(input_root / "frozen-catalog"),
            "catalogs_root": str(input_root / "catalogs"),
            "multiway_csv": str(input_root / "multiway.csv"),
            "nav_snapshot": str(self.host_root / "nav-snapshot"),
            "quiet_lock": str(self.settings.quiet_lock),
            "outbox": str(self.host_work / "results"),
            "purged_data": str(self.host_root / "purged-data"),
            "game_data_274_engine": str(self.host_root / "game-data-274-engine"),
            "game_data_274_content": str(self.host_root / "game-data-274-content"),
        }

    def previous_run_candidates(self) -> List[Tuple[Path, Dict[str, Any]]]:
        archive = self.settings.runs
        if archive.is_symlink():
            raise nightly_mac_guest.NightlyError("Mac run archive is a symlink")
        if not archive.is_dir():
            return []
        selectors = self._run_name_selectors()
        candidates: List[Tuple[Path, Dict[str, Any]]] = []
        for run in archive.iterdir():
            if run.is_symlink() or not run.is_dir():
                continue
            selection = next(
                (item for item in selectors if item[0].fullmatch(run.name)), None
            )
            if selection is None:
                continue
            _pattern, branch, commit, job = selection
            summary = self._read_prior_summary(run)
            if summary is None:
                continue
            if (not isinstance(summary, dict) or summary.get("branch") != branch
                    or summary.get("job") != job or summary.get("commit_full") != commit):
                continue
            candidates.append((run, summary))
        candidates.sort(key=lambda item: item[0].name, reverse=True)
        return candidates

    def _run_name_selectors(self):
        selectors = []
        for branch, commit in self.pins.items():
            for job in self.settings.jobs:
                suffix = "-mac" if job == "main" else "-mac-quest"
                pattern = re.compile(
                    rf"^\d{{4}}-\d{{2}}-\d{{2}}-{re.escape(nightly_mac_guest.branch_slug(branch))}-"
                    rf"{re.escape(commit[:9])}{re.escape(suffix)}(?:-gui)?(?:-r[1-9]\d*)?$"
                )
                selectors.append((pattern, branch, commit, job))
        return selectors

    def _read_prior_summary(self, run: Path) -> Optional[Any]:
        done = run / "DONE"
        summary_path = run / "summary.json"
        manifest_path = run / "SHA256SUMS"
        if (done.is_symlink() or not done.is_file() or summary_path.is_symlink()
                or not summary_path.is_file() or manifest_path.is_symlink()
                or not manifest_path.is_file()):
            return None
        try:
            summary_hashes = [
                match.group(1)
                for line in manifest_path.read_text(encoding="utf-8").splitlines()
                if (match := re.fullmatch(r"([0-9a-f]{64})  summary\.json", line))
            ]
            if (len(summary_hashes) != 1
                    or nightly_mac_guest.sha256_file(summary_path) != summary_hashes[0]):
                raise nightly_mac_guest.NightlyError("archived summary does not match its SHA256SUMS entry")
            summary = json.loads(summary_path.read_text(encoding="utf-8"))
        except (OSError, UnicodeError, ValueError, nightly_mac_guest.NightlyError) as error:
            nightly_mac_guest.log(f"ignored unreadable prior Mac summary {run.name} ({type(error).__name__})")
            return None
        return summary

    def stage_previous_run_summaries(self) -> Optional[Path]:
        if self.input_root is None:
            raise nightly_mac_guest.NightlyError("nightly inputs are not staged")
        try:
            candidates = self.previous_run_candidates()
        except (OSError, nightly_mac_guest.NightlyError) as error:
            nightly_mac_guest.log(f"could not read prior Mac run archive ({type(error).__name__}); guest will run normally")
            return None
        if not candidates:
            return None
        staged_root = self.input_root / "previous-runs"
        try:
            staged_root.mkdir()
        except OSError as error:
            nightly_mac_guest.log(f"could not stage prior Mac summaries ({type(error).__name__}); guest will run normally")
            return None
        staged_count = 0
        for run, _summary in candidates:
            if self._stage_prior_summary(run, staged_root):
                staged_count += 1
        if not staged_count:
            shutil.rmtree(staged_root, ignore_errors=True)
            return None
        nightly_mac_guest.log(f"staged {staged_count} prior Mac run summaries for guest matching")
        return staged_root

    def _stage_prior_summary(self, run: Path, staged_root: Path) -> bool:
        target = staged_root / run.name
        try:
            target.mkdir()
            shutil.copy2(str(run / "summary.json"), str(target / "summary.json"))
            shutil.copy2(str(run / "DONE"), str(target / "DONE"))
        except OSError as error:
            shutil.rmtree(target, ignore_errors=True)
            nightly_mac_guest.log(f"could not stage prior Mac summary {run.name} ({type(error).__name__})")
            return False
        return True