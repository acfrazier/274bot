"""Verified-catalog parsing and the catalog source tree identity/digest."""

import hashlib
import json
import os
import re
import stat
from pathlib import Path

from release_lib.common import ReleaseError, run, sha256_file
from release_lib.constants import FULL_COMMIT, SHA256, SHORT_COMMIT
from release_lib.gitops import run_git

__all__ = [
    "validate_verified_catalog",
    "read_json_object",
    "exact_catalog_card",
    "catalog_scripts_digest",
    "catalog_entry_sha256",
    "catalog_source_identity",
    "verify_catalog_source",
]

_CATALOG_FILE_LIMIT = 256 * 1024 * 1024
_CATALOG_TOTAL_LIMIT = 1024 * 1024 * 1024
_CATALOG_ENTRY_LIMIT = 20_000


def validate_verified_catalog(data):
    """Return the `(sha256, picker name, rs2b0t commit or None)` rows.

    A row is `<sha256>\\t<picker name>`, optionally followed by
    `\\t<rs2b0t commit>` (7 to 40 lowercase hex digits).
    """
    if not isinstance(data, bytes):
        raise ReleaseError("verified catalog must be bytes")
    if not data:
        return []
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as error:
        raise ReleaseError(f"verified catalog is not UTF-8: {error}") from error
    if "\r" in text or not text.endswith("\n"):
        raise ReleaseError("verified catalog must use LF-delimited rows")
    rows = []
    previous_name = None
    for line in text[:-1].split("\n"):
        fields = line.split("\t")
        if len(fields) not in (2, 3):
            raise ReleaseError(
                "verified catalog rows must be SHA-256<TAB>picker-name[<TAB>rs2b0t-commit]"
            )
        digest, name = fields[:2]
        commit = fields[2] if len(fields) == 3 else None
        if not SHA256.fullmatch(digest):
            raise ReleaseError(f"invalid verified catalog entry SHA-256: {digest!r}")
        if not name or any(character in name for character in "\r\n\t\x00"):
            raise ReleaseError("verified catalog contains an invalid picker name")
        if commit is not None and not SHORT_COMMIT.fullmatch(commit):
            raise ReleaseError(f"invalid verified catalog rs2b0t commit: {commit!r}")
        if previous_name is not None and name <= previous_name:
            raise ReleaseError("verified catalog picker names must be unique and sorted")
        rows.append((digest, name, commit))
        previous_name = name
    return rows


def read_json_object(path):
    if path is None:
        return None
    try:
        value = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError):
        return None
    return value if isinstance(value, dict) else None


def exact_catalog_card(value):
    if not isinstance(value, dict) or set(value) != {"name", "sha256"}:
        return None
    name = value.get("name")
    digest = value.get("sha256")
    if (not isinstance(name, str) or not name or any(ch in name for ch in "\r\n\t\x00")
            or not isinstance(digest, str) or not SHA256.fullmatch(digest)):
        return None
    return name, digest


def catalog_scripts_digest(catalog_root):
    """Return the nightly catalog tree digest, or None when the tree is unresolved."""
    scripts = Path(catalog_root) / "src" / "bot" / "scripts"
    try:
        root_stat = scripts.lstat()
    except OSError:
        return None
    if not stat.S_ISDIR(root_stat.st_mode) or stat.S_ISLNK(root_stat.st_mode):
        return None
    files = _catalog_tree_files(scripts)
    if files is None:
        return None
    files.sort(key=lambda item: item[0].relative_to(scripts).parts)
    digest = hashlib.sha256()
    bytes_read = 0
    for path, expected_size in files:
        size = _catalog_hash_entry(scripts, path, expected_size, digest)
        if size is None:
            return None
        digest.update(b"\0")
        bytes_read += size
    return {"sha256": digest.hexdigest(), "bytes": bytes_read, "files": len(files)}


def _catalog_directory_entries(directory):
    """The directory's entries, or None when it is not a plain directory."""
    try:
        metadata = directory.lstat()
        if not stat.S_ISDIR(metadata.st_mode) or stat.S_ISLNK(metadata.st_mode):
            return None
        return list(directory.iterdir())
    except OSError:
        return None


def _catalog_file_entry(path):
    """`(path, size)` for a regular file, `(path, None)` for a subdirectory,
    or None for a symlink, an unreadable entry, or an oversized file."""
    try:
        metadata = path.lstat()
    except OSError:
        return None
    if stat.S_ISLNK(metadata.st_mode):
        return None
    if stat.S_ISDIR(metadata.st_mode):
        return path, None
    if not stat.S_ISREG(metadata.st_mode) or metadata.st_size > _CATALOG_FILE_LIMIT:
        return None
    return path, metadata.st_size


def _catalog_collect_entry(path, stack, files, total):
    """Add one tree entry: a directory joins `stack`, a file joins
    `files` and `total`. Returns the running total and whether the walk
    may continue (False on a symlink, an unreadable entry, or a passed
    limit)."""
    entry = _catalog_file_entry(path)
    if entry is None:
        return total, False
    path, size = entry
    if size is None:
        stack.append(path)
        return total, True
    total += size
    if total > _CATALOG_TOTAL_LIMIT or len(files) + 1 > _CATALOG_ENTRY_LIMIT:
        return total, False
    files.append((path, size))
    return total, True


def _catalog_tree_files(scripts):
    """Every regular file under the scripts tree as (path, size) pairs,
    or None when the tree holds a symlink, an unreadable entry, or passes
    the entry, size, or total limits."""
    files = []
    stack = [scripts]
    directories = 0
    total = 0
    while stack:
        directory = stack.pop()
        directories += 1
        if directories > _CATALOG_ENTRY_LIMIT:
            return None
        entries = _catalog_directory_entries(directory)
        if entries is None:
            return None
        for path in entries:
            total, continue_walk = _catalog_collect_entry(path, stack, files, total)
            if not continue_walk:
                return None
    return files


def _catalog_digest_stream(source, relative, expected_size, digest):
    digest.update(relative)
    digest.update(b"\0")
    size = 0
    for chunk in iter(lambda: source.read(1024 * 1024), b""):
        digest.update(chunk)
        size += len(chunk)
        if size > expected_size:
            return None
    return size


def _catalog_hash_entry(scripts, path, expected_size, digest):
    """Hash one file's relative path and bytes into `digest`; the number of
    bytes hashed, or None when the file changed, shrank, or is not regular."""
    try:
        relative = path.relative_to(scripts).as_posix().encode("utf-8")
        with path.open("rb") as source:
            before = os.fstat(source.fileno())
            if not stat.S_ISREG(before.st_mode) or before.st_size != expected_size:
                return None
            size = _catalog_digest_stream(source, relative, expected_size, digest)
            if size is None:
                return None
            after = os.fstat(source.fileno())
            current = path.lstat()
    except (OSError, UnicodeEncodeError):
        return None
    if (size != expected_size or after.st_size != expected_size
            or not stat.S_ISREG(current.st_mode) or stat.S_ISLNK(current.st_mode)
            or (before.st_dev, before.st_ino) != (current.st_dev, current.st_ino)):
        return None
    return size


def catalog_source_identity(catalog_root):
    tree = catalog_scripts_digest(catalog_root)
    try:
        commit = run_git(catalog_root, "rev-parse", "--verify", "HEAD^{commit}")
        if not FULL_COMMIT.fullmatch(commit):
            commit = None
    except ReleaseError:
        commit = None
    return {
        "catalog_commit": commit,
        "catalog_sha256": tree["sha256"] if tree is not None else None,
        "catalog_bytes": tree["bytes"] if tree is not None else None,
        "catalog_files": tree["files"] if tree is not None else None,
    }


def verify_catalog_source(catalog_root, expected_identity):
    if expected_identity["catalog_sha256"] is None:
        return
    try:
        commit = run_git(catalog_root, "rev-parse", "--verify", "HEAD^{commit}")
    except ReleaseError as error:
        if expected_identity["catalog_commit"] is not None:
            raise ReleaseError("catalog source commit changed during preparation") from error
        commit = None
    tree = catalog_scripts_digest(catalog_root)
    expected_tree = {
        "sha256": expected_identity["catalog_sha256"],
        "bytes": expected_identity["catalog_bytes"],
        "files": expected_identity["catalog_files"],
    }
    if commit != expected_identity["catalog_commit"] or tree != expected_tree:
        raise ReleaseError("catalog source changed during preparation")


_REGISTRATION_MARKER = re.compile(r"(?:ScriptRegistry\.register|builtins\.push)\s*\(")


def _read_catalog_registry_text(scripts):
    """Read the script registration module (`index.ts`, or `builtins.ts` when delegated)."""
    try:
        index_text = (scripts / "index.ts").read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return None
    if _REGISTRATION_MARKER.search(index_text) is not None:
        return index_text
    builtins_path = scripts / "builtins.ts"
    try:
        return builtins_path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return index_text


def catalog_entry_sha256(catalog_root, picker_name):
    """Hash the source imported by the registration for this picker name."""
    if not isinstance(picker_name, str) or not picker_name:
        return None
    scripts = Path(catalog_root) / "src" / "bot" / "scripts"
    index_text = _read_catalog_registry_text(scripts)
    if index_text is None:
        return None
    import_paths = _catalog_import_paths(index_text)
    entry_paths = _catalog_entry_paths(index_text, picker_name, import_paths)
    if entry_paths is None or len(entry_paths) != 1:
        return None
    return _catalog_entry_file_sha256(scripts, entry_paths[0])


def _catalog_import_paths(index_text):
    """Map every imported binding name in index.ts/builtins.ts to its relative source."""
    import_paths = {}
    import_matches = list(re.finditer(r"(?m)^[ \t]*import\b", index_text))
    registry_positions = [
        match.start() for match in _REGISTRATION_MARKER.finditer(index_text)
    ]
    for index, match in enumerate(import_matches):
        end = (import_matches[index + 1].start()
               if index + 1 < len(import_matches) else len(index_text))
        next_registry = next(
            (position for position in registry_positions if position > match.start()), end
        )
        statement = index_text[match.start():min(end, next_registry)]
        source_match = re.search(r"""\bfrom\s*(['"])(\./[^'"]+)\1""", statement)
        if source_match is None:
            continue
        relative = source_match.group(2)
        bindings = statement[match.end() - match.start():source_match.start()]
        _register_import_bindings(import_paths, bindings, relative)
    return import_paths


def _register_import_bindings(import_paths, bindings, relative):
    named = re.search(r"\{(.*?)\}", bindings, re.DOTALL)
    prefix = bindings[:named.start()] if named else bindings
    default = re.match(r"\s*(?:type\s+)?([A-Za-z_$][A-Za-z0-9_$]*)", prefix)
    if default is not None:
        import_paths.setdefault(default.group(1), relative)
    namespace = re.match(r"\s*\*\s+as\s+([A-Za-z_$][A-Za-z0-9_$]*)", prefix)
    if namespace is not None:
        import_paths.setdefault(namespace.group(1), relative)
    if named is not None:
        for item in named.group(1).split(","):
            item = re.sub(r"/\*.*?\*/|//[^\r\n]*", "", item, flags=re.DOTALL).strip()
            binding = re.fullmatch(
                r"(?:type\s+)?([A-Za-z_$][A-Za-z0-9_$]*)"
                r"(?:\s+as\s+([A-Za-z_$][A-Za-z0-9_$]*))?",
                item,
            )
            if binding is not None:
                local = binding.group(2) or binding.group(1)
                import_paths.setdefault(local, relative)


def _comment_end(index_text, position):
    """The position just past the comment starting at `position`, or
    `position` itself when no comment starts there, or None for an
    unterminated block comment."""
    if index_text.startswith("//", position):
        newline = index_text.find("\n", position)
        return len(index_text) if newline < 0 else newline + 1
    if index_text.startswith("/*", position):
        end = index_text.find("*/", position + 2)
        return None if end < 0 else end + 2
    return position


def _skip_comments(index_text, position):
    """The position just past any whitespace and comments at `position`."""
    while position < len(index_text):
        if index_text[position].isspace():
            position += 1
            continue
        end = _comment_end(index_text, position)
        if end is None:
            return None
        if end == position:
            break
        position = end
    return position


def _string_step(index_text, position, quote):
    """The scan state after one character inside the `quote` literal:
    (position, quote), where quote None means the literal just closed."""
    char = index_text[position]
    if char == "\\":
        return position + 2, quote
    if char == quote:
        return position + 1, None
    return position + 1, quote


def _registered_object(index_text, start):
    """The object literal `{...}` following `start`, or None. Strings and
    comments are skipped so braces inside them do not end the object."""
    position = _skip_comments(index_text, start)
    if position is None or position >= len(index_text) or index_text[position] != "{":
        return None
    object_start = position
    depth = 0
    quote = None
    while position < len(index_text):
        if quote is not None:
            position, quote = _string_step(index_text, position, quote)
            continue
        char = index_text[position]
        end = _comment_end(index_text, position)
        if end != position:
            if end is None:
                return None
            position = end
            continue
        if char in ("'", '"', "`"):
            quote = char
            position += 1
            continue
        if char == "{":
            depth += 1
            position += 1
            continue
        if char == "}":
            depth -= 1
            if depth == 0:
                return index_text[object_start:position + 1]
            position += 1
            continue
        position += 1
    return None


def _registered_constructor(block):
    """The constructor class or factory named by the first `create` entry
    (`create: () => new X(...)`, `create: () => fn(...)`, or `create: fn`)
    in the registration block, or None."""
    rest = block
    while True:
        found = rest.find("create")
        if found < 0:
            return None
        after = rest[found + len("create"):]
        bare = re.match(r"\s*:\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:[,}\n]|$)", after)
        if bare is not None:
            return bare.group(1)
        arrow = after.find("=>")
        if arrow < 0:
            return None
        created = re.match(
            r"\s*(?:new\s+)?([A-Za-z_$][A-Za-z0-9_$]*)\s*\(",
            after[arrow + 2:],
        )
        if created is not None:
            return created.group(1)
        rest = after


def _catalog_entry_paths(index_text, picker_name, import_paths):
    """The relative sources imported by every registration named `picker_name`."""
    entry_paths = []
    for registration in _REGISTRATION_MARKER.finditer(index_text):
        block = _registered_object(index_text, registration.end())
        if block is None:
            continue
        name = re.search(r"""\bname\s*:\s*(['"])((?:\\.|[^\\])*?)\1""", block)
        if name is None or name.group(2) != picker_name:
            continue
        constructor = _registered_constructor(block)
        relative = import_paths.get(constructor)
        if relative is None:
            return None
        entry_paths.append(relative)
    return entry_paths


def _catalog_entry_file_sha256(scripts, relative):
    """The SHA-256 of the one entry source, or None when it is not a plain
    file inside the scripts tree."""
    if not relative.startswith("./") or "\\" in relative:
        return None
    parts = relative[2:].split("/")
    if any(part in ("", ".", "..") for part in parts):
        return None
    path = scripts.joinpath(*parts)
    if not path.is_file() and relative.endswith(".js"):
        path = path.with_suffix(".ts")
    try:
        metadata = path.lstat()
        if not stat.S_ISREG(metadata.st_mode) or stat.S_ISLNK(metadata.st_mode):
            return None
        resolved = path.resolve(strict=True)
        resolved.relative_to(scripts.resolve(strict=True))
        return sha256_file(resolved)
    except (OSError, RuntimeError, ValueError):
        return None
