"""Workspace paths, seeds, feature profiles, and lint maps for nav_clippy."""

from __future__ import annotations

from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
ROOT_MANIFEST = ROOT / "Cargo.toml"
CONFIG_PATHS = (
    ROOT / "crates" / "nav-planner" / "clippy.toml",
    ROOT / "crates" / "nav-bake" / "clippy.toml",
)
PROBE_SOURCE = ROOT / "tools" / "architecture" / "nav_clippy_probes.rs"
PROBE_MANIFEST = ROOT / "tools" / "architecture" / "nav_clippy_probes.json"
EXTERNAL_FACADE_SOURCE = (
    ROOT / "tools" / "architecture" / "nav_clippy_external_facade" / "src" / "lib.rs"
)

SEEDS = {
    "api": ["api::interact", "api::settle", "api::prot"],
    "client": [
        "client::client",
        "client::io::client_prot",
        "client::io::client_prot_289",
        "client::io::client_stream",
    ],
}

RUSTDOC_FEATURES = {
    "api": (),
    "client": ("test-support",),
}

# Feature-gated methods are absent from the default Rustdoc profile.
FEATURED_SEED_METHODS = {
    "client/test-support": ("client::io::client_stream::connect_ws_plain",),
}

# These public methods exist on Unix but are absent from Windows Rustdoc.
PLATFORM_GATED_SEED_METHODS = (
    "client::io::ClientStream::fd",
    "client::io::client_stream::ClientStream::fd",
)


LINT_NAMES = {
    "type": "types",
    "method": "methods",
    "macro": "macros",
}

KIND_MAP = {
    "module": "module",
    "struct": "type",
    "enum": "type",
    "union": "type",
    "trait": "type",
    "trait_alias": "type",
    "type_alias": "type",
    "opaque_ty": "type",
    "foreign_type": "type",
    "primitive": "type",
    "assoc_type": "type",
    "associated_type": "type",
    "function": "method",
    "method": "method",
    "assoc_fn": "method",
    "associated_function": "method",
    "tymethod": "method",
    "foreign_function": "method",
    "macro": "macro",
    "proc_macro": "macro",
    "proc_macro_attribute": "macro",
    "proc_macro_derive": "macro",
    "macro_attribute": "macro",
    "macro_derive": "macro",
    "constant": "value",
    "static": "value",
    "assoc_const": "value",
    "associated_constant": "value",
    "struct_field": "field",
    "field": "field",
    "variant": "variant",
    "import": "reexport",
    "use": "reexport",
    "extern_crate": "crate_alias",
}

PROBE_LINTS = {
    "clippy::disallowed_types",
    "clippy::disallowed_methods",
    "clippy::disallowed_macros",
}