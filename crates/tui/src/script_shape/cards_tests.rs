use super::*;
use frontend_core::test_support::{scripts::bare_scripts, IsolatedStores};

/// A shipped Luau script appears as a Browse row with no file behind it:
/// the rows the Script pane draws come from the same shared card.
#[test]
fn shipped_luau_card_is_a_row_without_a_file() {
    let stores = IsolatedStores::enter("tui-shipped-luau-row");
    let scripts = bare_scripts(stores.dir());
    let row = scripts
        .browse_cards()
        .find(|card| card.display_name() == "Kalphite Queen team")
        .map(|card| BrowseCard::from_core(card, false))
        .expect("the shipped Kalphite Queen script is listed");

    assert_eq!(row.kind, CardRuntime::Luau);
    assert_eq!(row.source, CardSource::Builtin);
    assert_eq!(row.identity(), "kalphite_queen");
    let origin = row.origin.as_ref().expect("a Luau card carries an origin");
    assert_eq!(origin.path, None);
    assert_eq!(origin.provenance, "Built in");
    assert!(origin
        .details
        .iter()
        .any(|(label, value)| *label == "API" && value.contains("native")));
}
