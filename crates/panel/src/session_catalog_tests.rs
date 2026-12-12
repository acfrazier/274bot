use super::*;
use frontend_core::scripts::CardRuntime;

/// Picking a shipped Luau card in Browse selects it and nothing more: it has
/// no JS source, so no transpile is queued for the picked card to refuse as
/// `unavailable: kalphite_queen`.
#[test]
fn picking_a_shipped_luau_card_queues_no_js_preparation() {
    let mut session = Session::new();
    let choice = session
        .scripts
        .browse_cards()
        .find(|card| card.kind() == CardRuntime::Luau)
        .expect("a build with neural combat ships a Luau card")
        .selection();

    session.select_script_selection(choice.duplicate());

    assert_eq!(session.error, None);
    assert_eq!(session.script_sel.as_ref(), Some(&choice));
    assert_eq!(session.transpile_front(), None);
}
