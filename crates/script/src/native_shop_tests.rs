use super::*;
use api::selected::ClientRevision;

#[test]
fn keeper_plan_names_resolve_against_real_content_and_refuse_what_is_not_there() {
    if !crate::native::has_local_game_data_for_test(ClientRevision::R289) {
        return;
    }
    let data = api::game_data::for_revision(ClientRevision::R289).expect("289 content");
    let plan = KeeperPlan::resolve(&data, "shantay", "Shantay pass", 3).expect("Shantay");
    assert_eq!((plan.npc_id, plan.item_id), (836, 1854));
    assert_eq!(plan.request(2).map(|request| request.qty), Some(5));
    assert!(plan.request(i32::MAX).is_none());
    for (keeper, item, quantity, why) in [
        (
            "Shantay",
            "Shantay pass",
            0,
            "buy quantity must be positive",
        ),
        ("Shantay", "No such item", 1, "no item has that name"),
        (
            "Bank booth",
            "Shantay pass",
            1,
            "no shopkeeper has that name",
        ),
    ] {
        let refused = KeeperPlan::resolve(&data, keeper, item, quantity).unwrap_err();
        assert_eq!(refused, why);
    }
}

#[test]
fn a_receipt_names_the_refusal_the_machine_saw() {
    let machine = |refusal| crate::acquire::buy::BuyReceipt {
        held: 4,
        bought: 2,
        refusal,
        stock: 0,
        restock_at: None,
    };
    let coins = KeeperBuyReceipt::from_machine(&machine(Some(PurchaseRefusal::Coins)));
    assert_eq!(
        (coins.bought, coins.held, coins.refusal.as_deref()),
        (2, 4, Some("coins"))
    );
    assert_eq!(KeeperBuyReceipt::from_machine(&machine(None)).refusal, None);
}
