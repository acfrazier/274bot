"""Cleaning a worker root: keep only the platform's shipped outputs."""

import json
import shutil
from pathlib import Path

from release_lib.constants import ARCHIVE_SUFFIX
from release_lib.payload import package_base, worker_expect

__all__ = ["retain_release_outputs"]


def retain_release_outputs(root, commit, platform):
    root = Path(root).resolve()
    expect = worker_expect(root, commit, platform)
    package = package_base(expect, platform)
    keep = {
        package,
        package + ARCHIVE_SUFFIX[platform],
        f"{platform}-build-receipt.json",
        f"{platform}-build-result.json",
        f"{platform}-finalize-result.json",
        "notarization-id.txt",
    }
    finalized = root / f"{platform}-finalize-result.json"
    if finalized.is_file():
        archive = json.loads(finalized.read_text())["archive"]
        keep |= {archive, archive[: -len(ARCHIVE_SUFFIX[platform])]}
    for path in root.iterdir():
        if path.name in keep:
            continue
        if path.is_dir() and not path.is_symlink():
            shutil.rmtree(path)
        else:
            path.unlink()
    return sorted(path.name for path in root.iterdir())
