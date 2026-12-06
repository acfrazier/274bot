"""Platform, naming, and validation constants shared by the release tools."""

import re
from pathlib import Path

__all__ = [
    "PLATFORMS",
    "ARCHIVE_SUFFIX",
    "ARCH_NAME",
    "TARGET",
    "NAV_NAMES",
    "GAME_DATA_ENV",
    "FULL_COMMIT",
    "SHA256",
    "SHORT_COMMIT",
    "NOTES_FOOTER",
    "SAFE_REMOTE",
    "SAFE_WINDOWS_REMOTE",
    "RELEASE_TAG",
]

PLATFORMS = ("macos", "linux", "windows")
ARCHIVE_SUFFIX = {"macos": ".zip", "linux": ".tar.gz", "windows": ".zip"}
ARCH_NAME = {"macos": "macos-arm64", "linux": "linux-x64", "windows": "windows-x64"}
TARGET = {
    "macos": "aarch64-apple-darwin",
    "linux": "x86_64-unknown-linux-gnu",
    "windows": "x86_64-pc-windows-msvc",
}
NAV_NAMES = (
    "274bot.navpack",
    "274bot.navflags",
)
GAME_DATA_ENV = (
    "GAME_DATA_274_ENGINE",
    "GAME_DATA_274_CONTENT",
    "GAME_DATA_289_ENGINE",
    "GAME_DATA_289_CONTENT",
    "GAME_DATA_377_ENGINE",
    "GAME_DATA_377_CONTENT",
    "RS2B0T",
)
FULL_COMMIT = re.compile(r"^[0-9a-f]{40}$")
SHA256 = re.compile(r"^[0-9a-f]{64}$")
SHORT_COMMIT = re.compile(r"^[0-9a-f]{7,40}$")
# One directory above this package: the release tool directory itself.
NOTES_FOOTER = Path(__file__).resolve().parents[1] / "notes-footer.md"
SAFE_REMOTE = re.compile(r"^[A-Za-z0-9._/-]+$")
SAFE_WINDOWS_REMOTE = re.compile(r"^[A-Za-z]:/[A-Za-z0-9._/-]+$")
RELEASE_TAG = re.compile(r"^[0-9A-Za-z][0-9A-Za-z._-]*$")
