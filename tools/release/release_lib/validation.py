"""Release identity, tag, host, and remote-root validation."""

import re

from release_lib.common import ReleaseError
from release_lib.constants import (
    RELEASE_TAG,
    SAFE_REMOTE,
    SAFE_WINDOWS_REMOTE,
    TARGET,
)

__all__ = [
    "validate_tag",
    "validate_release_identity",
    "validate_rustc_host",
    "validate_remote_root",
]


def validate_tag(tag, _version=None):
    if not isinstance(tag, str) or not RELEASE_TAG.fullmatch(tag) or ".." in tag:
        raise ReleaseError("release tag must be a safe single filename token (letters, digits, ., _, -)")


def validate_release_identity(expect, manifest, tag):
    validate_tag(tag, expect["version"])
    if manifest.get("version") != expect["version"]:
        raise ReleaseError("package manifest version does not match expect.json")
    if manifest.get("release") != expect.get("release"):
        raise ReleaseError("package manifest release name does not match expect.json")


def validate_rustc_host(output, platform):
    match = re.search(r"(?m)^host: (\S+)$", output)
    if not match or match.group(1) != TARGET[platform]:
        found = match.group(1) if match else "missing"
        raise ReleaseError(
            f"rustc host {found} does not match {TARGET[platform]} for {platform}"
        )


def validate_remote_root(value, label, windows=False):
    pattern = SAFE_WINDOWS_REMOTE if windows else SAFE_REMOTE
    if (
        not isinstance(value, str)
        or not pattern.fullmatch(value)
        or (not windows and not value.startswith("/"))
    ):
        kind = "absolute drive path" if windows else "absolute POSIX path"
        raise ReleaseError(
            f"{label} must be an {kind} to a request evidence directory"
        )
    parts = value[3:].split("/") if windows else value[1:].split("/")
    if not parts or any(part in ("", ".", "..") for part in parts):
        raise ReleaseError(
            f"{label} must not contain empty, '.' or '..' path components"
        )
    return value

