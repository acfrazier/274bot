use super::*;
use api::bank_memory::{BankMemory, ObservedAt};
use api::obj_names::ItemDefView;
use api::snapshot::{ItemActionFamily, ItemContainer, ItemView};
use client::io::ClientRevision;

fn item_view(id: i32, slot: i32, count: i32) -> ItemView {
    ItemView {
        def: ItemDefView {
            id,
            name: None,
            stackable: false,
            members: false,
            base_value: 0,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot,
        count,
        actions: Vec::new(),
        component_id: -1,
    }
}

fn bank_with(rows: &[(i32, i32)]) -> BankMemory {
    let mut mem = BankMemory::default();
    let views: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(i, &(id, count))| item_view(id, i as i32, count))
        .collect();
    mem.observe(
        &views,
        rows.len() as i32,
        ObservedAt {
            unix_secs: 1,
            tick: 1,
            bank_session: 1,
        },
    );
    mem
}

#[test]
fn protects_must_keep_iou_and_deposits_surplus_to_reclaim_stashed_items() {
    let Ok(data) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    let iou = 3103;
    let trout = 333;
    let lobster = 379;
    let mut pack = vec![item_view(iou, 0, 1)];
    for slot in 1..28 {
        pack.push(item_view(trout, slot, 1));
    }
    let bank = bank_with(&[(lobster, 4)]);
    let stock = Stock {
        pack: Some(&pack),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&bank),
    };
    let policy = JugglePolicy::default()
        .with_must_keep(iou)
        .with_need(lobster, 4)
        .with_min_free(2);
    let plan = plan_juggle(&policy, &stock, &data);
    match plan {
        JugglePlan::BankTransfer { deposit, withdraw } => {
            assert_eq!(deposit, vec![(trout, 6)]);
            assert_eq!(withdraw, vec![(lobster, 4)]);
            assert!(!deposit.iter().any(|(id, _)| *id == iou));
        }
        other => panic!("expected BankTransfer, got {other:?}"),
    }

    let mut ledger = JuggleLedger::default();
    ledger.note_stashed(trout, 6);
    assert_eq!(ledger.stashed_qty(trout), 6);
    let bank_after = bank_with(&[(trout, 6)]);
    let stock_after = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&bank_after),
    };
    ledger.reconcile(&stock_after);
    assert_eq!(ledger.stashed_qty(trout), 6);
    ledger.note_reclaimed(trout, 6);
    assert_eq!(ledger.stashed_qty(trout), 0);
}

#[test]
fn blocks_honestly_when_pack_is_all_must_keep() {
    let Ok(data) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    let pack: Vec<_> = (0..28).map(|s| item_view(3103, s, 1)).collect();
    let bank = bank_with(&[]);
    let stock = Stock {
        pack: Some(&pack),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&bank),
    };
    let policy = JugglePolicy::default()
        .with_must_keep(3103)
        .with_min_free(2);
    assert!(matches!(
        plan_juggle(&policy, &stock, &data),
        JugglePlan::Blocked { .. }
    ));
}
