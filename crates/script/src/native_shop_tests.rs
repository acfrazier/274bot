use super::*;

fn npc_row(id: i32, config: &str, display: &str, ops: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "id": id, "config": config, "display": display, "ops": ops,
        "size": 1, "wanderrange": 5, "maxrange": 7, "attackrange": 0,
        "huntrange": 0, "vislevel": 0, "hitpoints": 1, "attack": 1,
        "defence": 1, "magic": 1, "attackbonus": 0, "rangeattack": 0,
        "magicattack": 0, "stabdefence": 0, "slashdefence": 0,
        "crushdefence": 0, "magicdefence": 0, "rangedefence": 0,
        "max_dealt": 1000,
    })
}

/// Two towns' `Shop keeper` types, a lone keeper, and a non-trading namesake.
fn synthetic_data() -> api::game_data::SelectedGameData {
    let item = serde_json::json!({
        "alias": "shantay_pass", "id": 1854, "name": "Shantay pass", "cost": 5,
        "stackable": false, "members": false, "certificate_link": -1,
        "certificate_template": -1, "wear_position": -1, "wear_position_2": -1,
        "wear_position_3": -1, "worn_model": false, "tradeable": true,
        "stack_variant": false,
    });
    let rows = [
        npc_row(836, "shantay", "Shantay", &["Talk-to", "Trade"]),
        npc_row(520, "shop_keeper_a", "Shop keeper", &["Trade"]),
        npc_row(524, "shop_keeper_b", "Shop keeper", &["Trade"]),
        npc_row(530, "shop_keeper_c", "Shop keeper", &["Talk-to"]),
    ];
    serde_json::from_value(serde_json::json!({
        "schema_version": 5, "revision": 289, "items": [item],
        "consumption": [], "pickpocket": [],
        "npc_names": {"combat_facts_version": api::game_data::NPC_COMBAT_FACTS_VERSION, "rows": rows},
    }))
    .expect("synthetic keeper content")
}

#[test]
fn keeper_plan_keeps_every_trading_type_that_answers_to_the_name() {
    let data = synthetic_data();
    let single = KeeperPlan::resolve(&data, "shantay", "Shantay pass", 3).expect("Shantay");
    assert_eq!(&*single.npc_ids, &[836]);
    assert_eq!(single.item_id(), 1854);
    let request = single.request(2, 836).expect("request");
    assert_eq!((request.npc_id, request.qty), (836, 5));

    let shared = KeeperPlan::resolve(&data, "Shop keeper", "Shantay pass", 1).expect("shared");
    assert_eq!(
        &*shared.npc_ids,
        &[520, 524],
        "the non-trading namesake is out"
    );
}

#[test]
fn the_keeper_in_scene_wins_and_the_closest_of_several_is_chosen() {
    let data = synthetic_data();
    let plan = KeeperPlan::resolve(&data, "Shop keeper", "Shantay pass", 1).expect("plan");
    let tile = |x| api::WorldTile {
        x,
        z: 3200,
        level: 0,
    };
    let here = Some(tile(3200));
    let scene = [
        (Some(836), tile(3201)),
        (Some(520), tile(3210)),
        (Some(524), tile(3204)),
        (None, tile(3200)),
    ];
    assert_eq!(plan.scene_npc_id(here, scene), 524);
    assert_eq!(plan.scene_npc_id(here, [(Some(836), tile(3201))]), 520);
    assert_eq!(plan.scene_npc_id(here, []), 520, "none in scene falls back");
}

#[test]
fn keeper_plan_refuses_what_cannot_be_bought_without_waiting_on_it() {
    let data = synthetic_data();
    let plan = KeeperPlan::resolve(&data, "Shantay", "Shantay pass", 3).expect("Shantay");
    assert!(
        plan.request(i32::MAX, 836).is_none(),
        "held plus quantity overflows"
    );
    for (keeper, item, quantity, why) in [
        (
            "Shantay",
            "Shantay pass",
            0,
            "buy quantity must be positive",
        ),
        (
            "Shantay",
            "Shantay pass",
            u32::MAX,
            "buy quantity is too large",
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

mod batch_tests {
    use super::super::*;
    use crate::native::{with_test_tick, HostFrame, NativeOutput, ScriptStatus};
    use crate::CompiledTick;
    use api::obj_names::ItemDefView;
    use api::quest_progress::EvidenceStamp;
    use api::selected::{ClientRevision, RunKey};
    use api::snapshot::{GameSnapshot, ItemActionFamily, ItemContainer, ItemView, ShopView};
    use std::time::{Duration, Instant};

    const ITEM: i32 = 1925;

    struct NullOutput;

    impl NativeOutput for NullOutput {
        fn status(&mut self, _status: ScriptStatus) {}
        fn paint(&mut self, _paint: Arc<crate::paint::ScriptPaint>) {}
        fn log(&mut self, _level: api::hostlog::Level, _message: &str) {}
        fn settings_applied(&mut self, _revision: u64) {}
    }

    fn row(id: i32, container: ItemContainer, count: i32) -> ItemView {
        ItemView {
            def: ItemDefView {
                id,
                name: Some("Bucket".to_owned()),
                stackable: id == api::domain::COINS_ITEM_ID,
                members: false,
                base_value: 1,
                noted: false,
                certificate_link: -1,
                certificate_template: -1,
            },
            container,
            action_family: ItemActionFamily::Held,
            slot: 0,
            count,
            actions: Vec::new(),
            component_id: 0,
        }
    }

    fn snapshot(held: i32, side: i32, stock: i32, coins: i32) -> GameSnapshot {
        let mut snapshot = GameSnapshot::default();
        snapshot.seed_ingame(2);
        snapshot.seed_inventory(
            vec![
                row(ITEM, ItemContainer::Inventory, held),
                row(api::domain::COINS_ITEM_ID, ItemContainer::Inventory, coins),
            ],
            28,
        );
        snapshot.seed_shop(ShopView {
            open: true,
            server_closes: 0,
            stock: vec![row(ITEM, ItemContainer::ShopStock, stock)],
            player: vec![row(ITEM, ItemContainer::ShopPlayer, side)],
            player_available: true,
        });
        snapshot
    }

    fn settle(
        machine: &mut BuyMachine,
        before: BatchFacts,
        after: &GameSnapshot,
        tick: u64,
    ) -> (bool, BuyReceipt) {
        let run = RunKey {
            slot: 1,
            run: 1,
            session: 1,
        };
        let mut ledger = None;
        let mut output = NullOutput;
        with_test_tick(
            HostFrame::for_test(None, Some(after), None, CompiledTick::default()),
            (
                EvidenceStamp {
                    run,
                    tick,
                    sequence: tick,
                },
                ClientRevision::R289,
            ),
            (Duration::ZERO, Instant::now()),
            &mut ledger,
            &mut output,
            |tick| {
                let settled = machine.await_batch(before, 10, &mut tick.cx).is_none();
                (settled, machine.receipt(&tick.cx))
            },
        )
    }

    fn machine(quantity: f64) -> BuyMachine {
        BuyMachine {
            request: BuyRequest {
                item_id: ITEM,
                quantity,
            },
            phase: Phase::Buy,
            baseline_held: 0,
            server_closes: 0,
        }
    }

    #[test]
    fn a_rival_purchase_on_the_same_tick_does_not_stall_our_settled_batch() {
        let before = BatchFacts {
            held: 0,
            side: 0,
            coins: 100,
        };
        let after = snapshot(5, 5, 14, 75);
        let mut buying = machine(10.0);
        let (settled, receipt) = settle(&mut buying, before, &after, 11);
        assert!(settled);
        assert!(matches!(buying.phase, Phase::Buy));
        assert_eq!(receipt.bought, 5);
    }

    #[test]
    fn stock_alone_changing_does_not_settle_a_batch() {
        let before = BatchFacts {
            held: 0,
            side: 0,
            coins: 100,
        };
        let after = snapshot(0, 0, 14, 100);
        let mut buying = machine(10.0);
        assert!(!settle(&mut buying, before, &after, 11).0);
    }
}
