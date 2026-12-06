//! Wire format of `gathering.json` (extractor schema 4) and its decode into the typed catalog. Decoding runs once
//! per prepared catalog, off-pump; every violation is a typed `FactError`, nothing is defaulted or guessed.
//!
//! Field meanings mirror `tools/game-data/extractors/gathering.ts`: a `Know` cell is `known`, `partial` (rows plus
//! gaps) or `unknown` (a gap), refs are `file:first-last` source spans, and placement rows are
//! `line plane lx lz {l|n}id angle` grouped by map file.

mod build;
mod decoder;
mod entities;
mod types;
mod types2;

use crate::selected::{FactError, SourceSpan};
use std::sync::Arc;

/// The extractor schema this decoder reads from the local family file.
pub(super) const SCHEMA: u16 = 4;

pub(super) fn invalid(reason: impl Into<String>) -> FactError {
    FactError::Invalid {
        source: SourceSpan {
            file: Arc::from("gathering.json"),
            first: 0,
            last: 0,
        },
        reason: Arc::from(reason.into()),
    }
}

/// Decode one local family file into the typed catalog.
pub(super) fn decode(bytes: &[u8]) -> Result<super::catalog::GatherCatalog, FactError> {
    let family: types2::Family<'_> = serde_json::from_slice(bytes)
        .map_err(|error| invalid(format!("gathering family: {error}")))?;
    if family.schema != SCHEMA {
        return Err(FactError::Schema {
            expected: SCHEMA,
            actual: family.schema,
        });
    }
    decoder::Decoder::default().build(family.facts)
}
