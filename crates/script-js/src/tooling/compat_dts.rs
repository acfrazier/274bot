//! TypeScript declarations for the **compat** (JS API v1) surface.
//!
//! Declarations are emitted from the frozen rs2b0t typed source by
//! `compat-js/generate.cjs`, with named host divergences in `overlay*.json`.
//! The checked-in `index.d.ts` is the overlay-applied product, never edited
//! by hand. This module gates it against live shim names, arity and async
//! returns, and exports relative declaration trees for catalog consumers.
//!
//! O-SCRIPT-API extends declarations through the runtime barrel in
//! `src/shim/declared_surface.js`, generated from
//! `tests/fixtures/js_declared_abi.json`. Durable runtime re-exports require
//! both a fixture entry and its declared-ABI renderer mapping. Add the typed
//! sidecar `.d.ts` under `compat-js/`, then regenerate `compat-js/index.d.ts`
//! with `compat-js/generate.cjs`; never hand-edit the generated index.

#[path = "compat_dts/aliases.rs"]
mod aliases;
#[path = "compat_dts/authored.rs"]
mod authored;
#[path = "compat_dts/drift.rs"]
mod drift;
#[path = "compat_dts/model.rs"]
mod model;
#[path = "compat_dts/overlay.rs"]
mod overlay;
#[path = "compat_dts/promises.rs"]
mod promises;
#[path = "compat_dts/shim_exports.rs"]
mod shim_exports;
#[path = "compat_dts/shim_parse.rs"]
mod shim_parse;
#[path = "compat_dts/shim_surface.rs"]
mod shim_surface;
#[path = "compat_dts/tree.rs"]
mod tree;

pub use authored::{authored_dts_dir, load_authored_dts, load_authored_dts_from};
pub use drift::{check_compat_dts_drift, drift_against_shim};
pub use model::{
    compat_dts_path, find_export, member_names, AuthoredModule, AuthoredSurface, CompatExport,
    CompatSurface, FnParam, Member, MemberKind, ShimModule,
};
pub use shim_parse::parse_module_source;
pub use shim_surface::{collect_compat_surface, collect_compat_surface_from, shim_source_pairs};
pub use tree::{write_authored_dts_tree, write_compat_dts_tree};
