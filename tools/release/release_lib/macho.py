"""Mach-O header reading, architecture and minimum-OS rules, otool output
parsing, and the package linkage checks."""

import posixpath
import re
import struct
from pathlib import Path

from release_lib.common import ReleaseError
from release_lib.macos_env import MACOS_DEPLOYMENT_TARGET

__all__ = [
    "MACHO_MAGICS",
    "MH_EXECUTE",
    "MACOS_SYSTEM_LIBRARY_PREFIXES",
    "MACOS_REQUIRED_EXECUTABLES",
    "is_macho",
    "macho_filetype",
    "macho_architecture_violations",
    "macos_main_executable_dirs",
    "parse_otool_libraries",
    "parse_otool_rpaths",
    "parse_otool_minimum_os",
    "macho_linkage_violations",
    "macho_minimum_os_violations",
    "otool_linkage_output",
    "macos_package_linkage",
]

MACHO_MAGICS = frozenset({
    b"\xfe\xed\xfa\xce", b"\xce\xfa\xed\xfe",  # 32-bit, both byte orders
    b"\xfe\xed\xfa\xcf", b"\xcf\xfa\xed\xfe",  # 64-bit, both byte orders
    b"\xca\xfe\xba\xbe", b"\xbe\xba\xfe\xca",  # fat, both byte orders
    b"\xca\xfe\xba\xbf", b"\xbf\xba\xfe\xca",  # fat64, both byte orders
})
# Thin magic -> byte order of the header fields that follow it; fat magic
# -> (byte order, 64-bit arch entries). In a thin header cputype is 4
# bytes in, cpusubtype 8, filetype 12.
_MACHO_32_MAGICS = {b"\xfe\xed\xfa\xce": ">", b"\xce\xfa\xed\xfe": "<"}
_MACHO_64_MAGICS = {b"\xfe\xed\xfa\xcf": ">", b"\xcf\xfa\xed\xfe": "<"}
_MACHO_THIN_MAGICS = {**_MACHO_32_MAGICS, **_MACHO_64_MAGICS}
_MACHO_FAT_MAGICS = {
    b"\xca\xfe\xba\xbe": (">", False), b"\xbe\xba\xfe\xca": ("<", False),
    b"\xca\xfe\xba\xbf": (">", True), b"\xbf\xba\xfe\xca": ("<", True),
}
MH_EXECUTE = 2
# mach/machine.h cpu types (and, for arm64, subtypes). The macOS release
# builds a single target, aarch64-apple-darwin (TARGET, ARCH_NAME
# "macos-arm64"), so verification accepts only a thin 64-bit arm64
# Mach-O. The subtype is the low 24 bits of the cpusubtype field (the
# top byte is capability bits): 0 (CPU_SUBTYPE_ARM64_ALL) and 1
# (CPU_SUBTYPE_ARM64_V8) are plain arm64, 2 is arm64e.
_CPU_TYPE_ARM64 = 0x0100000C
_CPU_TYPE_NAMES = {
    7: "x86", 0x01000007: "x86_64",
    12: "arm", 0x0200000C: "arm64_32",
    18: "powerpc", 0x01000012: "powerpc64",
}
MACOS_SYSTEM_LIBRARY_PREFIXES = ("/usr/lib/", "/System/Library/")
MACOS_REQUIRED_EXECUTABLES = (
    "panel-play",
    "tui-play",
    "274bot.app/Contents/MacOS/panel-play",
)


def is_macho(path):
    with Path(path).open("rb") as source:
        return source.read(4) in MACHO_MAGICS


def macho_filetype(path):
    """Mach-O filetype of the thin binary at `path` (None if fat, not a
    thin Mach-O, truncated, or unreadable). Fat binaries are refused by
    macho_architecture_violations, so nothing reads their slices."""
    try:
        with Path(path).open("rb") as source:
            header = source.read(16)
    except OSError:
        return None
    if len(header) < 16:
        return None
    endian = _MACHO_THIN_MAGICS.get(header[:4])
    if endian is None:
        return None
    return struct.unpack_from(endian + "I", header, 12)[0]


def _macho_cpu_name(cputype, cpusubtype):
    subtype = cpusubtype & 0x00FFFFFF
    if cputype == _CPU_TYPE_ARM64:
        if subtype in (0, 1):
            return "arm64"
        if subtype == 2:
            return "arm64e"
        return f"arm64 subtype {subtype}"
    return _CPU_TYPE_NAMES.get(
        cputype, f"cpu type {cputype} subtype {subtype}"
    )


def _fat_macho_cpu_names(source, magic):
    """Architecture name of every slice in a fat header, for the refusal
    message: cputype/cpusubtype lead each fat arch entry, so the slices
    themselves are never read. `source` is just past the magic.
    Best-effort: a truncated header names the slices it can."""
    endian, fat64 = _MACHO_FAT_MAGICS[magic]
    raw = source.read(4)
    if len(raw) < 4:
        return []
    (count,) = struct.unpack(endian + "I", raw)
    entry_size = 32 if fat64 else 20
    names = []
    for _ in range(min(count, 32)):
        entry = source.read(entry_size)
        if len(entry) < entry_size:
            break
        cputype, cpusubtype = struct.unpack_from(endian + "II", entry, 0)
        names.append(_macho_cpu_name(cputype, cpusubtype))
    return names


def _package_label(binary, base):
    try:
        return Path(binary).relative_to(Path(base)).as_posix()
    except ValueError:
        return str(binary)


def _fat_macho_violation(label, magic, source, allowed):
    names = _fat_macho_cpu_names(source, magic)
    slices = ", ".join(names) if names else "unnamed slices"
    return [f"{label}: fat/universal Mach-O ({slices}); {allowed}"]


def _thin_macho_violations(label, magic, header, allowed):
    """The violations of one thin Mach-O header, or None when it is the
    shipped thin 64-bit arm64 binary."""
    endian = _MACHO_THIN_MAGICS.get(magic)
    if endian is None:
        return [f"{label}: not a thin Mach-O; {allowed}"]
    if len(header) < 16:
        return [f"{label}: truncated Mach-O header; {allowed}"]
    cputype, cpusubtype = struct.unpack_from(endian + "II", header, 4)
    name = _macho_cpu_name(cputype, cpusubtype)
    if magic in _MACHO_64_MAGICS and name == "arm64":
        return None
    kind = "64-bit" if magic in _MACHO_64_MAGICS else "32-bit"
    return [f"{label}: {kind} {name} Mach-O; {allowed}"]


def macho_architecture_violations(binary, base):
    """Architecture violations for one Mach-O, as 'binary: cause'
    strings. The macOS release ships a single target,
    aarch64-apple-darwin, so every shipped Mach-O must be a thin 64-bit
    arm64 binary: a fat/universal header (whatever its slices), an
    x86_64 or arm64e thin binary, a 32-bit binary, and a truncated
    header are each refused, naming the binary and what it is. The cpu
    is read from the Mach-O header directly, so no otool output can
    hide a slice: fat files never reach otool at all."""
    label = _package_label(binary, base)
    allowed = (
        "only thin arm64 Mach-O is shipped "
        "(macOS target aarch64-apple-darwin)"
    )
    try:
        with Path(binary).open("rb") as source:
            magic = source.read(4)
            if magic in _MACHO_FAT_MAGICS:
                return _fat_macho_violation(label, magic, source, allowed)
            header = magic + source.read(12)
    except OSError as error:
        return [f"{label}: unreadable Mach-O: {error}"]
    violations = _thin_macho_violations(label, magic, header, allowed)
    return violations if violations is not None else []


def macos_main_executable_dirs(base, macho=None):
    """Directories dyld can mean by @executable_path in this package: the
    parent of every shipped main executable -- the required executables,
    plus any other Mach-O whose filetype is MH_EXECUTE. The package ships
    executables at two depths, so this is not one directory."""
    base = Path(base)
    if macho is None:
        macho = sorted(
            path for path in base.rglob("*") if path.is_file() and is_macho(path)
        )
    required = {base / name for name in MACOS_REQUIRED_EXECUTABLES}
    dirs = []
    for path in macho:
        path = Path(path)
        if path in required or macho_filetype(path) == MH_EXECUTE:
            if path.parent not in dirs:
                dirs.append(path.parent)
    return dirs


def parse_otool_libraries(output):
    """Install names from `otool -arch arm64 -L` output, in order."""
    libraries = []
    for line in output.splitlines():
        # Dependency lines are indented; the file header is not.
        if not line[:1].isspace():
            continue
        entry = re.sub(r"\s+\(compatibility version .*\)$", "", line.strip())
        if entry:
            libraries.append(entry)
    return libraries


def parse_otool_rpaths(output):
    """LC_RPATH paths from `otool -arch arm64 -l` output, in order."""
    rpaths = []
    in_rpath = False
    for line in output.splitlines():
        stripped = line.strip()
        if stripped.startswith("cmd "):
            in_rpath = stripped == "cmd LC_RPATH"
        elif in_rpath and stripped.startswith("path "):
            rpaths.append(
                re.sub(r"\s+\(offset \d+\)$", "", stripped[len("path "):])
            )
            in_rpath = False
    return rpaths


def _build_version_minos(stripped, platform):
    """The `minos` of an LC_BUILD_VERSION line when its platform is macOS
    (otool prints `platform 1` for PLATFORM_MACOS; the name `macos` is
    also accepted); a version for any other platform is not a macOS floor
    and yields None."""
    if not stripped.startswith("minos "):
        return None
    if platform is not None and platform.lower() in ("1", "macos"):
        return stripped.split()[1]
    return None


def _minimum_os_step(state, stripped):
    """One line of `otool -l` output against the (command, platform)
    state: returns the next state plus the macOS floor the line
    completes, if any."""
    command, platform = state
    if stripped.startswith("cmd "):
        return (stripped[len("cmd "):], None), None
    if command == "LC_BUILD_VERSION" and stripped.startswith("platform "):
        return (command, stripped.split()[1]), None
    if command == "LC_BUILD_VERSION" and stripped.startswith("minos "):
        return (None, None), _build_version_minos(stripped, platform)
    if command == "LC_VERSION_MIN_MACOSX" and stripped.startswith("version "):
        return (None, None), stripped.split()[1]
    return state, None


def parse_otool_minimum_os(output):
    """Minimum macOS versions from `otool -arch arm64 -l` output for one
    thin arm64 binary: the `minos` of every LC_BUILD_VERSION whose
    platform is macOS, plus the `version` of every LC_VERSION_MIN_MACOSX,
    in order. A build version for any other platform (iOS `platform 2`,
    Mac Catalyst `platform 6`, ...), or a `minos` with no platform line,
    is not a macOS floor and is ignored, so a binary whose only version
    command targets another platform yields an empty list and is refused
    as missing a macOS floor."""
    versions = []
    state = (None, None)
    for line in output.splitlines():
        state, version = _minimum_os_step(state, line.strip())
        if version is not None:
            versions.append(version)
    return versions


def _inside_package(candidate, base):
    candidate = Path(candidate)
    # A still-relative candidate (a plain relative or nested-@rpath rpath
    # entry) would resolve against the verifier's working directory, which
    # says nothing about where dyld finds it on a user's Mac. Fail closed.
    if not candidate.is_absolute():
        return False
    try:
        candidate.resolve().relative_to(Path(base).resolve())
    except ValueError:
        return False
    return True


def _resolves_inside_package(candidate, base):
    return _inside_package(candidate, base) and Path(candidate).resolve().is_file()


def _expand_rpath(entry, binary, executable_dir):
    """One LC_RPATH entry as dyld expands it for one main executable:
    @executable_path is that main executable's directory, @loader_path is
    the directory of the image that carries the entry. The two tokens are
    not interchangeable."""
    for token, directory in (
        ("@executable_path", Path(executable_dir)),
        ("@loader_path", Path(binary).parent),
    ):
        if entry == token:
            return directory
        if entry.startswith(token + "/"):
            return directory / entry[len(token) + 1:]
    return Path(entry)


def _rpath_resolves_for_main(rpaths, binary, base, rest, executable_dir):
    """Whether dyld, running the main executable in `executable_dir`,
    reaches an in-package file for an @rpath/<rest> reference without
    first trying a candidate outside the package (which might exist on a
    user's Mac and be loaded instead)."""
    for entry in rpaths:
        candidate = _expand_rpath(entry, binary, executable_dir) / rest
        if _resolves_inside_package(candidate, base):
            return True
        if not _inside_package(candidate, base):
            return False
    return False


def _executable_path_allowed(library, base, executable_dirs):
    """An @executable_path reference is allowed only when it resolves
    inside the package under every shipped main executable's directory."""
    rest = library[len("@executable_path/"):]
    return bool(executable_dirs) and all(
        _resolves_inside_package(directory / rest, base)
        for directory in executable_dirs
    )


def _rpath_library_allowed(library, base, binary, rpaths, executable_dirs):
    """An @rpath reference is allowed when every main executable's rpath
    set resolves it inside the package without a candidate outside."""
    rest = library[len("@rpath/"):]
    return bool(executable_dirs) and bool(rpaths) and all(
        _rpath_resolves_for_main(rpaths, binary, base, rest, directory)
        for directory in executable_dirs
    )


def _library_allowed(library, base, binary, rpaths, executable_dirs):
    if library.startswith("/"):
        # Normalise before the prefix test: a raw startswith would
        # let /usr/lib/../opt/local/... through as a system library.
        return posixpath.normpath(library).startswith(
            MACOS_SYSTEM_LIBRARY_PREFIXES
        )
    if library.startswith("@executable_path/"):
        return _executable_path_allowed(library, base, executable_dirs)
    if library.startswith("@rpath/"):
        return _rpath_library_allowed(library, base, binary, rpaths, executable_dirs)
    return False


def macho_linkage_violations(binary, base, libraries, rpaths, executable_dirs=None):
    """Libraries `binary` loads that are neither system libraries nor files
    inside the package at `base`, as 'binary: library' strings. Only
    /usr/lib, /System/Library, and @executable_path/@rpath references that
    resolve to an existing file inside the package are allowed; anything
    else -- /opt/local, /opt/homebrew, /usr/local, @loader_path, a bare
    library name -- is a violation, because a user's Mac will not have it.

    Dyld expands @executable_path to the *main executable's* directory,
    not the referencing binary's, and this package ships main executables
    at two depths. An @executable_path reference (directly, or as an
    LC_RPATH entry feeding an @rpath reference) is therefore allowed only
    when it resolves inside the package under *every* shipped main
    executable's directory (`executable_dirs`); one in-package hit does
    not mask an expansion that leaves the package. @loader_path in an
    LC_RPATH entry is expanded against the referencing binary, which is
    what dyld does; @loader_path as an install name stays rejected.
    """
    binary = Path(binary)
    base = Path(base)
    if executable_dirs is None:
        executable_dirs = macos_main_executable_dirs(base)
    executable_dirs = [Path(directory) for directory in executable_dirs]
    label = _package_label(binary, base)
    violations = []
    for library in libraries:
        if not _library_allowed(library, base, binary, rpaths, executable_dirs):
            violations.append(f"{label}: {library}")
    # The same install name can be listed twice; report it once.
    return list(dict.fromkeys(violations))


def _version_key(version):
    try:
        parts = [int(piece) for piece in str(version).split(".")]
    except ValueError:
        return None
    if not parts:
        return None
    return tuple(parts + [0] * max(0, 3 - len(parts)))


def macho_minimum_os_violations(binary, base, versions):
    """Minimum-OS violations for one thin arm64 Mach-O, as 'binary:
    cause' strings, from its macOS floors (see
    parse_otool_minimum_os): no macOS floor at all, an unparsable
    value, or a floor above the documented MACOS_DEPLOYMENT_TARGET
    (the worker pins that target, but a prebuilt object can still
    record a higher minos, which is why verification reads it back)."""
    label = _package_label(binary, base)
    limit = _version_key(MACOS_DEPLOYMENT_TARGET)
    if not versions:
        return [
            f"{label}: missing minimum macOS version "
            "(no macOS-platform LC_BUILD_VERSION minos or "
            "LC_VERSION_MIN_MACOSX)"
        ]
    violations = []
    for version in dict.fromkeys(versions):
        key = _version_key(version)
        if key is None:
            violations.append(
                f"{label}: unparsable minimum macOS version {version!r}"
            )
        elif key > limit:
            violations.append(
                f"{label}: minos {version} exceeds macOS "
                f"{MACOS_DEPLOYMENT_TARGET}"
            )
    return violations


def otool_linkage_output(path, run):
    """Install names, LC_RPATH paths, and macOS minimum versions for one
    known thin arm64 binary. `run` is the caller's command runner, so a
    patched release.run is what executes otool."""
    try:
        libraries = parse_otool_libraries(
            run(["otool", "-arch", "arm64", "-L", path], capture=True)
        )
        load_commands = run(["otool", "-arch", "arm64", "-l", path], capture=True)
        rpaths = parse_otool_rpaths(load_commands)
        minimum_os = parse_otool_minimum_os(load_commands)
    except OSError as error:
        raise ReleaseError(f"otool is required to verify macOS linkage: {error}")
    return libraries, rpaths, minimum_os


def macos_package_linkage(base, otool):
    """Check every Mach-O in the package, not just the executables named
    today, so a future shipped dylib is checked too. Each one must be
    a thin arm64 binary (the single macOS target) recording a macOS
    minos at most the documented floor, and every library reference
    (read with `otool -arch arm64`) must stay in the system or the
    package under every main executable. A binary that fails the
    architecture rule is refused without running otool on it at all.
    `otool` is the caller's otool_linkage, so a patched release.otool_linkage
    is what runs. Returns the package-relative paths checked."""
    base = Path(base)
    macho = sorted(
        path for path in base.rglob("*") if path.is_file() and is_macho(path)
    )
    checked = {path.relative_to(base).as_posix() for path in macho}
    missing = [name for name in MACOS_REQUIRED_EXECUTABLES if name not in checked]
    if missing:
        raise ReleaseError(
            "macOS package is missing required Mach-O executables: "
            + ", ".join(missing)
        )
    executable_dirs = macos_main_executable_dirs(base, macho)
    violations = []
    for path in macho:
        architecture_violations = macho_architecture_violations(path, base)
        if architecture_violations:
            violations += architecture_violations
            continue
        libraries, rpaths, minimum_os = otool(path)
        violations += macho_linkage_violations(
            path, base, libraries, rpaths, executable_dirs
        )
        violations += macho_minimum_os_violations(path, base, minimum_os)
    if violations:
        raise ReleaseError(
            "macOS package failed otool verification (a Mach-O that is "
            "not thin arm64, a library outside the system and the "
            "package, or a minimum macOS version missing or above "
            f"{MACOS_DEPLOYMENT_TARGET}):\n"
            + "\n".join(violations)
        )
    return sorted(checked)
