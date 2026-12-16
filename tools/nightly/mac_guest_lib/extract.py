"""Shared tar member extraction helpers."""

from __future__ import annotations

import os
import shutil
import tarfile
from pathlib import Path

import nightly_mac_guest


def extract_file_member(
    bundle: tarfile.TarFile, member: tarfile.TarInfo, target: Path, description: str
) -> None:
    target.parent.mkdir(parents=True, exist_ok=True)
    source = bundle.extractfile(member)
    if source is None:
        raise nightly_mac_guest.NightlyError(f"{description} has no data: {member.name}")
    with source, target.open("wb") as output:
        shutil.copyfileobj(source, output, length=1024 * 1024)
    os.chmod(str(target), member.mode & 0o777)
