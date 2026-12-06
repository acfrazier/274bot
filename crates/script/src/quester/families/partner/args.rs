//! The partner step's argument documents and the exact item rows of its transfer.
use super::super::super::compile::{CompileContext, CompileError};

use serde::Deserialize;
use std::sync::Arc;

/// One mirrored phase; both roles author the same rendezvous and opposite items.
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct Args {
    /// Stable protocol phase identity, distinct from admission.
    pub(super) phase: String,
    /// Exact unnoted quest items this role gives.
    pub(super) give: Vec<ItemArg>,
    /// Exact unnoted quest items this role receives.
    pub(super) take: Vec<ItemArg>,
    /// Verified shared world rendezvous.
    pub(super) rendezvous: Anchor,
    /// Optional finite local trade budget, in game ticks.
    #[serde(default)]
    pub(super) timeout_ticks: Option<u16>,
}
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct ItemArg {
    /// Selected object alias.
    pub(super) obj: String,
    /// Exact quantity, never all held valuables.
    pub(super) qty: i32,
}
#[derive(Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct Anchor {
    /// World x, z and level.
    pub(super) tile: [i32; 3],
    /// Content placement receipt.
    pub(super) source: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Item {
    pub(super) id: i32,
    pub(super) qty: i32,
}
pub(super) fn items(
    args: Vec<ItemArg>,
    cx: &CompileContext<'_>,
) -> Result<Arc<[Item]>, CompileError> {
    if args.len() > 4 {
        return Err(CompileError::code("partner-too-many-items"));
    }
    let mut out = Vec::with_capacity(args.len());
    for item in args {
        if !(1..=28).contains(&item.qty) {
            return Err(CompileError::code("partner-invalid-quantity"));
        }
        let id = super::super::resolve_obj(cx, item.obj.strip_prefix("obj:").unwrap_or(&item.obj))?;
        if out.iter().any(|row: &Item| row.id == id) {
            return Err(CompileError::code("partner-duplicate-item"));
        }
        out.push(Item { id, qty: item.qty });
    }
    out.sort_unstable_by_key(|row| row.id);
    Ok(out.into())
}
