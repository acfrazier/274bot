//! Live fixture and example files that back gold cards.

use std::path::PathBuf;

/// Live gold file fixtures under `tests/fixtures/` (not catalog whales).
pub fn live_file_fixture_path(name: &str) -> Option<PathBuf> {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    match name {
        "TradeBot" => Some(base.join("trade_bot.ts")),
        _ => None,
    }
}

/// File stem registered by [`live_file_fixture_path`] for a gold card name.
pub fn live_file_fixture_stem(name: &str) -> Option<&'static str> {
    match name {
        "TradeBot" => Some("trade_bot"),
        _ => None,
    }
}

/// Exact in-tree example files loaded as File cards (not catalog, not fixtures).
/// Lookup is by file name including extension so `.ts` and `.js` stay distinct.
pub fn live_example_path(file_name: &str) -> Option<PathBuf> {
    match file_name {
        "guardian_claim_toggle.js" | "boat_fare_v1.ts" => {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("examples")
                .join(file_name);
            path.is_file().then_some(path)
        }
        _ => None,
    }
}
