"""Deriving the verified catalog from nightly and upstream e2e outcomes,
and the expect.json verified-catalog record helpers."""

import hashlib
import json
import os
import re
import tempfile
from pathlib import Path

from release_lib.catalog import (
    catalog_entry_sha256,
    catalog_scripts_digest,
    catalog_source_identity,
    exact_catalog_card,
    read_json_object,
    validate_verified_catalog,
)
from release_lib.common import ReleaseError
from release_lib.constants import FULL_COMMIT, SHA256
from release_lib.gitops import run_git

__all__ = [
    "derive_verified_catalog",
    "upstream_case_manifest",
    "upstream_e2e_outcome",
    "catalog_scenario_names",
    "nightly_catalog_outcome",
    "verified_catalog_record",
    "validate_verified_catalog_record",
    "verify_verified_catalog_file",
    "staged_map_catalogue_receipt",
]


def derive_verified_catalog(nightly_path, repo, catalog_root, candidate_commit, revision,
                            *, upstream_e2e_path=None):
    """Return the immutable list and the source identity carried into the worker.

    A script is verified when nightly or the upstream rs2b0t e2e V8 oracle
    passed it, and neither source failed it.
    Each row names the first 8 digits of the catalog checkout's commit.
    """
    identity = catalog_source_identity(catalog_root)
    empty = (b"", identity)
    if not _identity_binds_candidate(identity, candidate_commit):
        return empty
    if not _catalog_checkout_is_clean(catalog_root, identity):
        return empty
    verified, failures = {}, set()
    if nightly_path is not None:
        nightly = nightly_catalog_outcome(
            nightly_path, repo, catalog_root, candidate_commit, revision, identity,
        )
        if nightly is None:
            return empty
        verified, failures = nightly
    if upstream_e2e_path is not None:
        upstream = upstream_e2e_outcome(
            upstream_e2e_path, repo, catalog_root, candidate_commit, identity["catalog_commit"],
        )
        if upstream is None:
            return empty
        upstream_passes, upstream_failures = upstream
        verified.update(upstream_passes)
        failures.update(upstream_failures)
    return _verified_catalog_data(verified, failures, identity)


def _identity_binds_candidate(identity, candidate_commit):
    return (bool(identity["catalog_commit"]) and bool(identity["catalog_sha256"])
            and isinstance(candidate_commit, str)
            and bool(FULL_COMMIT.fullmatch(candidate_commit)))


def _catalog_checkout_is_clean(catalog_root, identity):
    try:
        if Path(run_git(catalog_root, "rev-parse", "--show-toplevel")).resolve() != Path(catalog_root).resolve():
            return False
        actual = run_git(catalog_root, "rev-parse", "--verify", "HEAD^{commit}")
        if actual != identity["catalog_commit"]:
            return False
        if run_git(catalog_root, "status", "--porcelain=v1", "--untracked-files=all"):
            return False
    except (OSError, ReleaseError):
        return False
    return True


def _verified_catalog_data(verified, failures, identity):
    short_commit = identity["catalog_commit"][:8]
    data = "".join(
        f"{verified[name]}\t{name}\t{short_commit}\n"
        for name in sorted(verified) if name not in failures
    ).encode("utf-8")
    validate_verified_catalog(data)
    return data, identity


def upstream_case_manifest(repo):
    """Return `{case id: (family, eligibility)}` from the host commit's
    `tools/live-map/upstream-cases.json`, or None when it is unreadable."""
    manifest = read_json_object(Path(repo) / "tools/live-map/upstream-cases.json")
    cases = manifest.get("cases") if manifest is not None else None
    if not isinstance(cases, list):
        return None
    known = {}
    for case in cases:
        if (not isinstance(case, dict) or not isinstance(case.get("id"), str)
                or case["id"] in known
                or not isinstance(case.get("family"), str) or not case["family"]
                or case.get("eligibility") not in ("adopted", "excluded")):
            return None
        known[case["id"]] = (case["family"], case["eligibility"])
    return known


def _e2e_row_binding(row, known, case_ids):
    """Whether a verdict row binds to the host's case manifest and has not
    been seen yet; a row that does not bind refuses the whole verdict."""
    return (isinstance(row, dict) and isinstance(row.get("id"), str)
            and row["id"] not in case_ids
            and known.get(row["id"]) == (row.get("family"), row.get("eligibility"))
            and row.get("verdict") in ("PASS", "FAIL", "UNSUPPORTED"))


def _e2e_row_families(row, passed, failed):
    """Record one binding row's outcome: an adopted PASS row joins
    `passed`; an adopted non-PASS row and any non-adopted FAIL row join
    `failed`."""
    family = row["family"]
    if row["eligibility"] == "adopted":
        if row["verdict"] == "PASS":
            passed.setdefault(family, set()).add(row["id"])
        else:
            failed.add(family)
    elif row["verdict"] == "FAIL":
        failed.add(family)


def upstream_e2e_outcome(path, repo, catalog_root, candidate_commit, catalog_commit):
    """Read the upstream rs2b0t e2e V8 oracle's `verdict.json`.

    Return the `{picker name: entry SHA-256}` of every family for which every
    adopted case in the host's upstream case manifest ran and passed and no
    case failed, and the families with a failed case; or None when the
    verdict does not bind to this host candidate, catalog checkout and case
    manifest. A family that is not a catalog script entry verifies nothing.
    """
    verdict = read_json_object(path)
    known = upstream_case_manifest(repo)
    if verdict is None or known is None:
        return None
    tested = verdict.get("catalog_commit", verdict.get("abi_pin"))
    results = verdict.get("results")
    if (verdict.get("host_commit") != candidate_commit
            or not isinstance(tested, str) or tested != catalog_commit
            or not isinstance(results, list)):
        return None
    adopted_by_family = _adopted_cases_by_family(known)
    case_ids = set()
    passed = {}
    failed = set()
    for row in results:
        if not _e2e_row_binding(row, known, case_ids):
            return None
        case_ids.add(row["id"])
        _e2e_row_families(row, passed, failed)
    return _upstream_family_passes(catalog_root, adopted_by_family, passed, failed)


def _adopted_cases_by_family(known):
    adopted_by_family = {}
    for case_id, (family, eligibility) in known.items():
        if eligibility == "adopted":
            adopted_by_family.setdefault(family, set()).add(case_id)
    return adopted_by_family


def _upstream_family_passes(catalog_root, adopted_by_family, passed, failed):
    passes = {}
    for family, case_ids_passed in passed.items():
        if family in failed or case_ids_passed != adopted_by_family.get(family):
            continue
        digest = catalog_entry_sha256(catalog_root, family)
        if digest is not None:
            passes[family] = digest
    return passes, failed


def _parse_case_table(source):
    """Parse `const CASE_ROWS: &[(CoreCase, &str, &str)] = &[ ... ];` rows."""
    block = re.search(
        r"(?ms)^const CASE_ROWS:\s*&\[\(\w+,\s*&str,\s*&str\)\]\s*=\s*&\[(.*?)^\];",
        source,
    )
    if block is None:
        return None
    constants = dict(re.findall(r'(?m)^pub const (\w+): &str = ("[^"\n]+");', source))
    scenarios = {}
    cards = {}
    for variant, scenario, card in re.findall(
        r'\(\s*\w+::(\w+)\s*,\s*"([a-z0-9_]+)"\s*,\s*("[^"\n]+"|\w+)\s*,?\s*\)',
        block.group(1),
    ):
        literal = constants.get(card, card)
        if not literal.startswith('"'):
            return None
        scenarios[variant] = scenario
        cards[variant] = literal[1:-1]
    return (scenarios, cards) if scenarios else None


def _parse_case_file(source):
    """Return `(scenarios, cards)` from either a `CASE_ROWS` table or match methods."""
    table = _parse_case_table(source)
    if table is not None:
        return table
    matches = dict(re.findall(
        r"(?ms)^    pub fn (scenario_name|card_name)\(self\) -> &'static str \{\n"
        r"        match self \{\n(.*?)^        \}\n    \}", source,
    ))
    if len(matches) != 2:
        return None
    scenarios = dict(re.findall(r'Self::(\w+)\s*=>\s*"([a-z0-9_]+)"',
                                matches["scenario_name"]))
    cards = _scenario_cards(source, matches["card_name"])
    if cards is None or not scenarios or cards.keys() != scenarios.keys():
        return None
    return scenarios, cards


def catalog_scenario_names(repo, candidate_commit):
    """Read the same canonical scenario and card names as the live core watches."""
    names = {}
    for file in ("catalog_case.rs", "pair_case.rs"):
        try:
            source = run_git(repo, "show", f"{candidate_commit}:crates/host-play/src/{file}")
        except (OSError, ReleaseError):
            return None
        parsed = _parse_case_file(source)
        if parsed is None:
            return None
        scenarios, cards = parsed
        for variant, scenario in scenarios.items():
            if names.setdefault(scenario, cards[variant]) != cards[variant]:
                return None
    return names

def _scenario_cards(source, card_match):
    """`{variant: card name}` from one case file's card_name match, or None
    when a card reference is not a string literal."""
    constants = dict(re.findall(r'(?m)^pub const (\w+): &str = ("[^"\n]+");', source))
    cards = {}
    for variants, card in re.findall(
        r'(Self::\w+(?:\s*\|\s*Self::\w+)*)\s*=>\s*(?:\{\s*)?("[^"\n]+"|\w+)',
        card_match,
    ):
        literal = constants.get(card, card)
        if not literal.startswith('"'):
            return None
        for variant in re.findall(r"Self::(\w+)", variants):
            cards[variant] = literal[1:-1]
    return cards


def nightly_catalog_outcome(path, repo, catalog_root, candidate_commit, revision, identity):
    """Read source-bound catalog results from a matching nightly summary."""
    nightly = read_json_object(path)
    if nightly is None or not _nightly_summary_matches(nightly, candidate_commit, revision, identity):
        return None
    short_candidate = nightly.get("commit")
    if not _short_commits_match(nightly, candidate_commit, identity, short_candidate):
        return None
    scenarios = catalog_scenario_names(repo, candidate_commit)
    if scenarios is None:
        return None
    nightly_rows = _nightly_rows(nightly, steps=nightly.get("steps"))
    if nightly_rows is None:
        return None
    return _nightly_outcome(nightly_rows, scenarios, catalog_root, short_candidate)


def _nightly_summary_matches(nightly, candidate_commit, revision, identity):
    nightly_commit = nightly.get("commit_full")
    nightly_catalog = nightly.get("catalog_identity")
    return (nightly_commit == candidate_commit and nightly.get("revision") == revision
            and nightly.get("interrupted") is False
            and isinstance(nightly.get("build"), dict)
            and nightly["build"].get("ok") is True
            and isinstance(nightly_catalog, dict)
            and nightly_catalog.get("clean") is True
            and nightly_catalog.get("commit") == identity["catalog_commit"]
            and nightly_catalog.get("sha256") == identity["catalog_sha256"])


def _short_commits_match(nightly, candidate_commit, identity, short_candidate):
    short_catalog_commit = nightly.get("catalog_commit")
    return (isinstance(short_catalog_commit, str)
            and 7 <= len(short_catalog_commit) <= 40
            and re.fullmatch(r"[0-9a-f]+", short_catalog_commit)
            and identity["catalog_commit"].startswith(short_catalog_commit)
            and isinstance(short_candidate, str)
            and 7 <= len(short_candidate) <= 40
            and re.fullmatch(r"[0-9a-f]+", short_candidate)
            and candidate_commit.startswith(short_candidate))


def _nightly_rows(nightly, *, steps):
    """`(row, frontend)` pairs from the cells and panel_cells sections, or
    None when a section is malformed or panel cells are missing without a
    recorded panel step."""
    nightly_rows = []
    for section, frontend in (("cells", "tui"), ("panel_cells", "panel")):
        rows = nightly.get(section)
        if (section == "panel_cells" and rows is None
                and (not isinstance(steps, dict) or "panel" not in steps)):
            continue
        if not isinstance(rows, list):
            return None
        for row in rows:
            if not isinstance(row, dict) or not isinstance(row.get("cell"), str):
                return None
            nightly_rows.append((row, frontend))
    return nightly_rows


def _nightly_outcome(nightly_rows, scenarios, catalog_root, short_candidate):
    entry_sha_by_name = {}
    nightly_passes = {}
    nightly_failures = set()
    for row, frontend in nightly_rows:
        # The summary stores the bare scenario name from `--live script_<name>`.
        expected_name = scenarios.get(row["cell"])
        if expected_name is None or row.get("result") in ("SKIP", "UNAVAILABLE", "NOT_RUN"):
            continue
        if (row.get("result") != "PASS" or row.get("exit_code") != 0
                or row.get("frontend") != frontend or row.get("commit") != short_candidate):
            nightly_failures.add(expected_name)
            continue
        card = exact_catalog_card(row.get("catalog_card"))
        if expected_name not in entry_sha_by_name:
            entry_sha_by_name[expected_name] = catalog_entry_sha256(
                catalog_root, expected_name
            )
        source_sha = entry_sha_by_name[expected_name]
        if card is None or card != (expected_name, source_sha):
            nightly_failures.add(expected_name)
            continue
        nightly_passes[expected_name] = source_sha
    return nightly_passes, nightly_failures


def verified_catalog_record(data, identity):
    rows = validate_verified_catalog(data)
    return {
        "sha256": hashlib.sha256(data).hexdigest(),
        "bytes": len(data),
        "entries": len(rows),
        "catalog_commit": identity.get("catalog_commit"),
        "catalog_sha256": identity.get("catalog_sha256"),
    }


def validate_verified_catalog_record(record):
    if not isinstance(record, dict):
        raise ReleaseError("expect.json has no verified catalog record")
    if (set(record) != {"sha256", "bytes", "entries", "catalog_commit", "catalog_sha256"}
            or not isinstance(record.get("sha256"), str)
            or not SHA256.fullmatch(record["sha256"])
            or type(record.get("bytes")) is not int or record["bytes"] < 0
            or type(record.get("entries")) is not int or record["entries"] < 0
            or (record.get("catalog_commit") is not None
                and (not isinstance(record["catalog_commit"], str)
                     or not FULL_COMMIT.fullmatch(record["catalog_commit"])))
            or (record.get("catalog_sha256") is not None
                and (not isinstance(record["catalog_sha256"], str)
                     or not SHA256.fullmatch(record["catalog_sha256"])))):
        raise ReleaseError("expect.json has an invalid verified catalog record")


def verify_verified_catalog_file(root, record):
    validate_verified_catalog_record(record)
    path = Path(root) / "verified-catalog.txt"
    try:
        data = path.read_bytes()
    except OSError as error:
        raise ReleaseError(f"cannot read verified catalog: {error}") from error
    rows = validate_verified_catalog(data)
    if (hashlib.sha256(data).hexdigest() != record["sha256"]
            or len(data) != record["bytes"] or len(rows) != record["entries"]):
        raise ReleaseError("verified catalog does not match expect.json")
    if record["catalog_sha256"] is not None:
        actual = catalog_scripts_digest(Path(root) / "rs2b0t")
        if actual is None or actual["sha256"] != record["catalog_sha256"]:
            raise ReleaseError("transported catalog source does not match expect.json")
    return data


def staged_map_catalogue_receipt(base, revision, repo, run):
    """Build one revision's map catalogue from the packaged data with
    host-play's release_map_catalogue example and verify its receipt.
    `run` is the caller's command runner and `repo` the repository root,
    so a patched release.run is what executes the checker."""
    base = Path(base)
    tool_home = Path.home()
    environment = os.environ.copy()
    environment["BOT_NAV_BUILD"] = "skip"
    environment.setdefault("CARGO_HOME", str(tool_home / ".cargo"))
    environment.setdefault("RUSTUP_HOME", str(tool_home / ".rustup"))
    with tempfile.TemporaryDirectory(
            prefix="274bot-map-catalogue-home-", dir=base.parent) as home:
        environment["HOME"] = home
        environment["TMPDIR"] = home
        if os.name == "nt":
            environment["USERPROFILE"] = home
            environment["TEMP"] = home
            environment["TMP"] = home
        output = run([
            "cargo", "run", "--locked", "--quiet", "-p", "host-play",
            "--no-default-features", "--example", "release_map_catalogue",
            "--", base, "--revision", str(revision),
        ], cwd=repo, env=environment, capture=True, timeout=900)
    try:
        receipt = json.loads(output)
    except json.JSONDecodeError as error:
        raise ReleaseError(f"map catalogue checker returned invalid JSON: {error}") from error
    if not isinstance(receipt, dict) or receipt.get("revision") != revision:
        raise ReleaseError("map catalogue checker returned an invalid revision receipt")
    entries = receipt.get("entries")
    if type(entries) is not int or entries <= 0:
        raise ReleaseError("map catalogue checker found no entries")
    searches = receipt.get("searches")
    if not isinstance(searches, dict):
        raise ReleaseError("map catalogue checker returned no searches")
    for query in ("bank", "lum", "Nulo", "Cook"):
        hits = searches.get(query)
        if type(hits) is not int or hits <= 0:
            raise ReleaseError(f"map catalogue checker found no results for {query!r}")
    return receipt
