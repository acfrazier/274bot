"""Shared constants for the live-cell runner."""
from __future__ import annotations

import re
from pathlib import Path

RUNNER_DIR = Path(__file__).resolve().parents[1]
DEFAULT_REPO = RUNNER_DIR.parents[1]
DEFAULT_ENGINE_GAME_PORT = 44594
DEFAULT_ENGINE_HTTP_PORT = 1080
DEFAULT_QUEST_GAME_PORT = 44694
DEFAULT_QUEST_HTTP_PORT = 1180
_ENGINE_ENDPOINTS = {
    "ENGINE_A": (DEFAULT_ENGINE_GAME_PORT, DEFAULT_ENGINE_HTTP_PORT),
    "ENGINE_Q": (DEFAULT_QUEST_GAME_PORT, DEFAULT_QUEST_HTTP_PORT),
    "ENGINE_B": (45594, 2080),
    "ENGINE_L": (47594, 3080),
}
DEFAULT_PASSES = 1
_PREFIX_ALPHABET = "0123456789abcdefghijklmnopqrstuvwxyz"
_PREFIX_LENGTH = 3
_PREFIX_SPACE = len(_PREFIX_ALPHABET) ** _PREFIX_LENGTH
_PINNED_PREFIX_CELLS = {
    "host.gatherer-park-relog": "gsh",
    "host.gatherer-park-resume": "gsh",
    "host.gatherer-tool-buy-axe-wear": "gsh",
    "host.gatherer-tool-buy-harpoon": "gsh",
    "host.gatherer-tool-buy-no-coins": "gsh",
    "host.grinch-cross-region-return": "gr25",
    "host.prereq-phoenix-kitchen": "npr2",
}
_EXCLUSIVE_CELLS = frozenset(
    {
        "host.upstream-e2e-adopted",
        "host.interference-377-measured-live",
    }
)
_CARGO_VALUE_OPTIONS = frozenset(
    {
        "-p",
        "--package",
        "-F",
        "--features",
        "--test",
        "--bin",
        "--example",
        "--bench",
        "--profile",
        "--target",
        "--target-dir",
        "--manifest-path",
        "--config",
        "--exclude",
        "--color",
        "--message-format",
    }
)
_CARGO_FLAG_OPTIONS = frozenset(
    {
        "--locked",
        "--frozen",
        "--offline",
        "--release",
        "--all-features",
        "--no-default-features",
        "--workspace",
        "--tests",
        "--benches",
        "--examples",
        "--bins",
        "--lib",
    }
)
_PORT_ENV_RE = re.compile(r"([A-Z][A-Z0-9_]*_GAME_PORT=)\d+")
_HTTP_ENV_RE = re.compile(r"([A-Z][A-Z0-9_]*_HTTP_PORT=)\d+")
_PORT_FLAG_RE = re.compile(r"(--port[ =])\d+")
_HTTP_FLAG_RE = re.compile(r"(--http-port[ =])\d+")