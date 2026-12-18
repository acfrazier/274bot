use super::super::{REPLAY_ZONE_SIDE, REPLAY_ZONE_WORDS};
use super::*;

const EXPECTED: ShopTradeInterfaceIds = ShopTradeInterfaceIds {
    shop_main: 3824,
    shop_stock_inv: 3900,
    shop_side: 3822,
    shop_side_inv: 3823,
    trade_main: 3323,
    trade_confirm: 3443,
    trade_main_inv: 3415,
    trade_main_other_inv: 3416,
    trade_main_other_player: 3417,
    trade_side_inv: 3322,
    trade_confirm_inv1: 3542,
    trade_confirm_inv2: 3538,
    trade_confirm_other_inv1: 3532,
    trade_confirm_other_inv2: 3539,
    trade_accept: 3420,
    trade_decline: 3422,
    trade_confirm_accept: 3546,
    trade_confirm_decline: 3548,
};

#[test]
fn shop_trade_interface_ids_match_rev_289_and_other_revisions() {
    for revision in [
        ClientRevision::R274,
        ClientRevision::R289,
        ClientRevision::R377,
    ] {
        assert_eq!(
            shop_trade_interface_ids_for(revision),
            &EXPECTED,
            "{revision:?}"
        );
    }
}

#[test]
fn replay_zone_words_match_snapshot_layout() {
    assert_eq!(REPLAY_ZONE_WORDS, 3);
    assert_eq!(
        REPLAY_ZONE_WORDS,
        (REPLAY_ZONE_SIDE * REPLAY_ZONE_SIDE).div_ceil(64)
    );
}
