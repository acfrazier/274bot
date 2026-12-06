"""SSH/scp command builders, remote root layout, and the Windows transport."""

import sys
from pathlib import Path

from release_lib.common import ReleaseError, run
from release_lib.validation import validate_remote_root

__all__ = [
    "ssh_base",
    "scp_base",
    "linux_root",
    "linux_run",
    "linux_put",
    "linux_get",
    "windows_transport",
    "windows_root",
    "validate_remote_roots",
    "powershell_quote",
    "powershell_root_assignment",
]

# One directory above this package: the release tool directory itself.
_WINDOWS_SSH = Path(__file__).resolve().parents[1] / "windows-ssh.py"


def ssh_base(identity=None, known_hosts=None):
    command = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15",
               "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes"]
    if known_hosts:
        command += ["-o", f"UserKnownHostsFile={known_hosts}"]
    if identity:
        command += ["-i", str(identity)]
    return command


def scp_base(identity=None, known_hosts=None):
    command = ["scp", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15",
               "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes"]
    if known_hosts:
        command += ["-o", f"UserKnownHostsFile={known_hosts}"]
    if identity:
        command += ["-i", str(identity)]
    return command


def linux_root(args, commit):
    root = validate_remote_root(args.linux_remote_root, "--linux-remote-root")
    return f"{root}/{commit}/linux"


def linux_run(args, script):
    run([*ssh_base(args.linux_identity, args.linux_known_hosts), args.linux_host, script])


def linux_put(args, local, remote):
    run([*scp_base(args.linux_identity, args.linux_known_hosts), local,
         f"{args.linux_host}:{remote}"])


def linux_get(args, remote, local):
    run([*scp_base(args.linux_identity, args.linux_known_hosts),
         f"{args.linux_host}:{remote}", local])


def windows_transport(args, action, *values):
    command = [sys.executable, _WINDOWS_SSH, "--host", args.windows_host]
    if args.windows_identity:
        command += ["--identity", str(args.windows_identity)]
    if args.windows_known_hosts:
        command += ["--known-hosts", str(args.windows_known_hosts)]
    command += [action, *map(str, values)]
    run(command)


def windows_root(args, commit):
    root = validate_remote_root(
        args.windows_remote_root, "--windows-remote-root", windows=True
    )
    return f"{root}/{commit}/windows"


def validate_remote_roots(args, platforms):
    if "linux" in platforms:
        linux_root(args, args.commit)
    if "windows" in platforms:
        windows_root(args, args.commit)


def powershell_quote(value):
    value = str(value)
    if any(character in value for character in "\x00\r\n\u2018\u2019\u201a\u201b"):
        raise ReleaseError(
            "PowerShell argument contains a forbidden quote or control character"
        )
    return "'" + value.replace("'", "''") + "'"


def powershell_root_assignment(remote):
    path = str(remote).replace("/", "\\")
    return "$root = " + powershell_quote(path)
