"""Cargo JSON build-log reading and the embedded-game-data refusal gates."""

import json
from pathlib import Path

from release_lib.common import ReleaseError

__all__ = ["cargo_json_messages", "require_embedded_game_data"]


def cargo_json_messages(path):
    with Path(path).open() as source:
        yield from _cargo_json_lines(source)


def _cargo_json_lines(source):
    for line in source:
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(message, dict):
            yield message


def _api_compiler_artifacts(build_log):
    """The API lib package ids and whether any was built with the
    embedded-game-data feature."""
    api_packages = set()
    embedded = False
    for message in cargo_json_messages(build_log):
        if message.get("reason") != "compiler-artifact":
            continue
        target = message.get("target") or {}
        kinds = target.get("kind") or []
        if target.get("name") != "api" or not ({"lib", "rlib"} & set(kinds)):
            continue
        package_id = message.get("package_id")
        if isinstance(package_id, str):
            api_packages.add(package_id)
        features = message.get("features")
        if isinstance(features, list) and "embedded-game-data" in features:
            embedded = True
    return api_packages, embedded


def _message_cfg_names(message):
    """The cfg names a build-script-executed message reports, skipping
    entries that are not strings."""
    cfgs = message.get("cfgs")
    if not isinstance(cfgs, list):
        return ()
    return tuple(cfg.split("=", 1)[0] for cfg in cfgs if isinstance(cfg, str))


def _api_build_cfgs(build_log, api_packages):
    """Whether an API build script executed, and the two no-local-game-data
    cfg names it reported."""
    api_build_seen = False
    no_local_game_data = False
    no_local_game_data_377 = False
    for message in cargo_json_messages(build_log):
        if (
            message.get("reason") != "build-script-executed"
            or message.get("package_id") not in api_packages
        ):
            continue
        api_build_seen = True
        names = _message_cfg_names(message)
        if "no_local_game_data" in names:
            no_local_game_data = True
        if "no_local_game_data_377" in names:
            no_local_game_data_377 = True
    return api_build_seen, no_local_game_data, no_local_game_data_377


def require_embedded_game_data(build_log, *, require_377=False):
    """Refuse release artifacts unless Cargo reports the real API build cfgs."""
    api_packages, embedded = _api_compiler_artifacts(build_log)
    if not api_packages:
        raise ReleaseError("Cargo JSON did not report an API compiler artifact")
    api_build_seen, no_local_game_data, no_local_game_data_377 = _api_build_cfgs(
        build_log, api_packages
    )
    if no_local_game_data:
        raise ReleaseError(
            "API was compiled with no_local_game_data; refusing a release build"
        )
    if require_377 and no_local_game_data_377:
        raise ReleaseError(
            "API was compiled with no_local_game_data_377 while revision 377 was bundled; "
            "refusing a release build without embedded 377.json"
        )
    if not embedded:
        raise ReleaseError(
            "Cargo did not compile the API with embedded-game-data; refusing a release build"
        )
    if not api_build_seen:
        raise ReleaseError(
            "Cargo did not report executing the API build script; refusing a release build"
        )
