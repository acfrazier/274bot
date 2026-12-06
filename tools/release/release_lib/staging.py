"""Clearing a platform's staged payload before a rebuild or cleanup."""

import shlex
import shutil
from pathlib import Path

from release_lib.transport import (
    linux_root,
    linux_run,
    powershell_root_assignment,
    windows_root,
    windows_transport,
)

__all__ = ["clear_platform_stage"]


def clear_platform_stage(args, platform, commit_root):
    if platform == "macos":
        shutil.rmtree(commit_root / platform, ignore_errors=True)
        return
    if platform == "linux":
        remote = linux_root(args, args.commit)
        linux_run(args, f"rm -rf {shlex.quote(remote)}")
        return
    remote = windows_root(args, args.commit)
    script = (
        f"{powershell_root_assignment(remote)}; "
        "if (Test-Path $root) { Remove-Item -Recurse -Force -ErrorAction Stop $root }"
    )
    windows_transport(args, "run", script)


def stage_payload(args, platform, commit_root, payload, transport):
    """Unpack or transfer the built payload for one platform and return
    the staged root. Every helper resolves through `transport`, which
    the caller builds from its own module globals, so a patched
    release attribute is what runs."""
    if platform == "macos":
        root = commit_root / "macos"
        transport["safe_extract_tar"](payload, root)
        return root
    if platform == "linux":
        remote = transport["linux_root"](args, args.commit)
        transport["linux_run"](args, f"mkdir -p {shlex.quote(remote)}")
        transport["linux_put"](args, payload, f"{remote}/payload.tar.gz")
        transport["linux_run"](
            args, f"cd {shlex.quote(remote)} && tar -xzf payload.tar.gz"
        )
        return remote
    remote = transport["windows_root"](args, args.commit)
    create = (
        f"{transport['powershell_root_assignment'](remote)}; "
        "New-Item -ItemType Directory -Force $root | Out-Null"
    )
    transport["windows_transport"](args, "run", create)
    transport["windows_transport"](args, "put", payload, f"{remote}/payload.tar.gz")
    extract = (
        f"{transport['powershell_root_assignment'](remote)}; "
        "Set-Location $root; python -m tarfile -e payload.tar.gz ."
    )
    transport["windows_transport"](args, "run", extract)
    return remote
