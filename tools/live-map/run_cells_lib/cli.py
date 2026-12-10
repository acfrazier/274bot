"""Command-line entry body for the live-cell runner."""
from __future__ import annotations

import json
import os
import sys
from dataclasses import dataclass, field
from pathlib import Path

import live_map
import run_cells


@dataclass
class _Selection:
    cells: list[live_map.Cell] = field(default_factory=list)
    upstream_manifest: live_map.UpstreamManifest | None = None
    upstream_cases: tuple[live_map.UpstreamCase, ...] = ()
    upstream_archive: Path | None = None
    exit_code: int | None = None


@dataclass
class _Prereqs:
    """Resolved pre-flight bindings shared by the dry-run and live paths."""

    catalog_root: str | None = None
    unpack_source: str | None = None
    partner_prefix: str | None = None


def _attach_upstream_if_selected(repo: Path, selection: _Selection) -> _Selection:
    if any(cell.name == live_map.UPSTREAM_RUNNER_CELL for cell in selection.cells):
        selection.upstream_manifest = run_cells.load_upstream_manifest_for_repo(repo)
        selection.upstream_cases = run_cells.upstream_cases_from_env(
            selection.upstream_manifest
        )
        selection.upstream_archive = run_cells.ensure_upstream_archive(
            os.environ.get("UEP_UPSTREAM"), selection.upstream_cases
        )
    return selection


def _select_named_cells(repo: Path, args, config: dict) -> _Selection:
    names = [part.strip() for part in args.cells.split(",") if part.strip()]
    if not names:
        print("run-cells: --cells is empty", file=sys.stderr)
        return _Selection(exit_code=2)
    cells = run_cells.resolve_cells(config, names)
    return _attach_upstream_if_selected(repo, _Selection(cells=cells))


def _select_suite_cells(repo: Path, args, config: dict) -> _Selection:
    prefixes = [part.strip() for part in args.suite.split(",") if part.strip()]
    if not prefixes:
        print("run-cells: --suite is empty", file=sys.stderr)
        return _Selection(exit_code=2)
    cells = run_cells.resolve_suite(config, prefixes)
    return _attach_upstream_if_selected(repo, _Selection(cells=cells))

def _select_diff_cells(repo: Path, args, config: dict) -> _Selection:
    paths = live_map.diff_paths(args.diff, repo)
    upstream_manifest = run_cells.load_upstream_manifest_for_repo(repo)
    plan = live_map.make_plan(paths, config, upstream_manifest)
    selection = _Selection(cells=list(plan.cells), upstream_manifest=upstream_manifest)
    selection.upstream_cases = plan.upstream_cases
    if plan.upstream_cases:
        selection.upstream_archive = run_cells.ensure_upstream_archive(
            os.environ.get("UEP_UPSTREAM"), plan.upstream_cases
        )
    if plan.uncovered or plan.unclassified:
        print(
            "run-cells: diff has uncovered or unclassified paths; "
            "running covering cells only",
            file=sys.stderr,
        )
    if not selection.cells:
        print("run-cells: diff selects no cells", file=sys.stderr)
        selection.exit_code = 1
    return selection


def _select_cells(repo: Path, args) -> _Selection:
    config = run_cells.load_map_for_repo(repo)
    if args.cells:
        return _select_named_cells(repo, args, config)
    if args.suite:
        return _select_suite_cells(repo, args, config)
    return _select_diff_cells(repo, args, config)


def _dry_run(repo: Path, evidence_root: Path, args, selection: _Selection, prereqs: _Prereqs) -> int:
    defaults = run_cells.host_defaults(repo)
    for cell in selection.cells:
        cell_dir = evidence_root / cell.name
        pass_dir = cell_dir / "pass1"
        live_dir = pass_dir / "evidence"
        request = run_cells.CellEnvRequest(
            cell_name=cell.name,
            cell_command=cell.command,
            prefix=args.prefix,
            live_evidence_dir=str(live_dir),
            bot_cache_dir=str(live_dir / "cache-289"),
            client_unpack_dir=str(cell_dir / "client-unpack"),
            bot_unpack_dir=str(cell_dir / "client-unpack"),
            panel_home=str(pass_dir / "panel-home"),
            repo=str(repo),
            engine_game_port=args.engine_game_port,
            engine_http_port=args.engine_http_port,
            quest_game_port=args.quest_game_port,
            quest_http_port=args.quest_http_port,
            defaults=defaults,
            catalog_root=prereqs.catalog_root,
            partner_prefix=prereqs.partner_prefix,
        )
        env, command = run_cells.build_cell_env(request)
        print(json.dumps({
            "cell": cell.name, "command": command,
            "env": {
                name: env[name] for name in (
                    "WORLD_ENGINE_DIR", "WORLD_GAME_PORT", "WORLD_HTTP_PORT"
                ) if name in env
            },
        }))
    return 0


def _live_run(repo: Path, evidence_root: Path, args, selection: _Selection, prereqs: _Prereqs) -> int:
    defaults = run_cells.host_defaults(repo)
    evidence_root.mkdir(parents=True, exist_ok=True)
    options = run_cells.RunOptions(
        repo=repo,
        evidence_root=evidence_root,
        prefix=args.prefix,
        passes=args.passes,
        engine_game_port=args.engine_game_port,
        engine_http_port=args.engine_http_port,
        quest_game_port=args.quest_game_port,
        quest_http_port=args.quest_http_port,
        defaults=defaults,
        catalog_root=prereqs.catalog_root,
        unpack_source=prereqs.unpack_source,
        partner_prefix=prereqs.partner_prefix,
        upstream_manifest=selection.upstream_manifest,
        upstream_cases=selection.upstream_cases,
        upstream_archive=selection.upstream_archive,
        jobs=args.jobs,
    )
    results = run_cells.run_all(selection.cells, options)
    head = run_cells.repo_head(repo)
    summary = run_cells.format_summary(
        results,
        repo=str(repo),
        head=head,
        prefix=args.prefix,
        evidence=str(evidence_root),
    )
    print(summary)
    (evidence_root / "summary.txt").write_text(summary + "\n", encoding="utf-8")
    return 0 if all(item.exit_code == 0 for item in results) else 1


def _resolve_prereqs(args, selection: _Selection) -> _Prereqs:
    run_cells.ensure_no_tick_override(selection.cells)
    return _Prereqs(
        catalog_root=run_cells.ensure_catalog_root(selection.cells, args.catalog_root),
        unpack_source=run_cells.ensure_unpack_source(selection.cells, args.unpack_source),
        partner_prefix=run_cells.ensure_partner_prefix(
            selection.cells, args.partner_prefix, args.prefix
        ),
    )


def _select_and_validate(repo: Path, args):
    selection = _select_cells(repo, args)
    if selection.exit_code is not None:
        return selection.exit_code, None, None
    return None, selection, _resolve_prereqs(args, selection)


def _run_selected(args, repo: Path, evidence_root: Path) -> int:
    exit_code, selection, prereqs = _select_and_validate(repo, args)
    if exit_code is not None:
        return exit_code
    run_cells.require_isohome(selection.cells)
    run_cells.require_configured_paths(selection.cells)
    if args.dry_run:
        return _dry_run(repo, evidence_root, args, selection, prereqs)
    return _live_run(repo, evidence_root, args, selection, prereqs)


def run_main(argv: list[str] | None) -> int:
    args = run_cells.parse_run_args(argv)
    repo = Path(args.repo)
    if not repo.is_dir():
        print(f"run-cells: --repo is not a directory: {repo}", file=sys.stderr)
        return 2
    evidence_root = Path(args.evidence)
    try:
        if not args.dry_run:
            run_cells.ensure_clean(repo)
        return _run_selected(args, repo, evidence_root)
    except live_map.MapError as error:
        print(f"run-cells: {error}", file=sys.stderr)
        return 2