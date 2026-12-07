use super::*;

#[test]
fn expected_open_send_is_captured_for_each_access() {
    let from = (3127, 8758, 0);
    for (access, action_code) in [
        (Access::Booth, MiniMenuAction::OP_LOC1),
        (Access::Banker, MiniMenuAction::OP_NPC1),
    ] {
        let action = (action_code, 0, 3128, 8758);
        let witness = open_send_after_pump(true, access, action, from, 17)
            .expect("the player's expected Open send");
        assert_eq!(
            witness,
            OpenSend {
                action,
                from,
                tick: 17
            }
        );
    }
}

#[test]
fn missing_or_stale_open_send_is_not_a_witness() {
    assert!(
        open_send_after_pump(
            false,
            Access::Booth,
            (MiniMenuAction::OP_LOC1, 0, 3128, 8758),
            (0, 0, 0),
            17,
        )
        .is_none(),
        "an Open from before this leg cannot witness its Open"
    );
    assert!(
        open_send_after_pump(true, Access::Booth, (-1, 0, 0, 0), (0, 0, 0), 17).is_none(),
        "a missing menu send cannot witness Open"
    );
    assert!(
        open_send_after_pump(
            true,
            Access::Booth,
            (MiniMenuAction::INV_BUTTON1, 0, 0, 0),
            (3185, 3436, 0),
            18,
        )
        .is_none(),
        "Withdraw observed while Open is the old front is not an Open send"
    );
    assert!(
        open_send_after_pump(
            true,
            Access::Banker,
            (MiniMenuAction::OP_LOC1, 0, 3128, 8758),
            (0, 0, 0),
            18,
        )
        .is_none(),
        "a booth action cannot witness a banker Open"
    );
}
