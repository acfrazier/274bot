use super::*;
use frontend_core::scripts::CardRuntime;
use frontend_core::test_support::{scripts::bare_scripts, IsolatedStores};

/// A shipped Luau card is a fleet card choice, and an open drop-down
/// recognises it on the next frame instead of rebuilding every frame.
#[test]
fn shipped_luau_card_is_a_stable_fleet_card_entry() {
    let stores = IsolatedStores::enter("panel-fleet-card-menu");
    let scripts = bare_scripts(stores.dir());
    let mut menu = CardMenu::default();
    menu.sync(&scripts, &[]);

    let (index, card) = scripts
        .browse_cards()
        .enumerate()
        .find(|(_, card)| card.kind() == CardRuntime::Luau)
        .expect("a build with neural combat ships a Luau card");
    assert_eq!(menu.cards[index].choice, card.selection());
    assert!(
        menu.unchanged(&scripts, &[]),
        "a second frame finds the menu current"
    );
}
