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

fn item_id(data: &SelectedGameData, name: &str) -> i32 {
    data.items()
        .iter()
        .find(|i| {
            i.name.as_deref() == Some(name) && i.certificate_template == -1 && !i.stack_variant
        })
        .map(|i| i.id)
        .unwrap_or_else(|| panic!("missing item {name}"))
}

#[test]
fn prefers_highest_hp_per_slot_and_never_wedges_reserved_slots() {
    let Ok(data) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    let lobster = item_id(&data, "Lobster");
    let trout = item_id(&data, "Trout");
    let cabbage = item_id(&data, "Cabbage");
    let cake = item_id(&data, "Cake");

    assert_eq!(food_hp_per_slot(&data, lobster, false), Some(12));
    assert_eq!(food_hp_per_slot(&data, trout, false), Some(7));
    assert_eq!(food_hp_per_slot(&data, cabbage, false), Some(1));
    assert_eq!(food_hp_per_slot(&data, cake, false), Some(12));

    let bank = bank_with(&[(cabbage, 50), (trout, 20), (lobster, 5)]);
    let stock = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&bank),
    };
    let plan = plan_food_supply(FoodRequest::for_hp(100, 18), &stock, &data, false);
    assert_eq!(plan.slots_used, 10);
    assert_eq!(plan.total_hp, 95);
    assert_eq!(plan.shortfall_hp, 5);
    assert!(plan.withdraw.contains(&(lobster, 5)));
    assert!(plan.withdraw.contains(&(trout, 5)));
    assert!(!plan.withdraw.iter().any(|(id, _)| *id == cabbage));
}
