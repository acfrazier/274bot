use super::*;
use api::bank_memory::{BankMemory, ObservedAt};
use api::obj_names::ItemDefView;
use api::snapshot::{ItemActionFamily, ItemContainer, ItemView};
use client::io::ClientRevision;

struct StaticQuests<'a>(&'a [&'a str]);
impl QuestProgress for StaticQuests<'_> {
    fn complete(&self, quest: &str) -> Option<bool> {
        Some(self.0.iter().any(|q| q.eq_ignore_ascii_case(quest)))
    }
}

fn stat(name: &str, base: i32) -> StatView {
    StatView {
        index: 0,
        name: name.to_owned(),
        effective: base,
        base,
        xp: 0,
        used: true,
    }
}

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

fn item_id_by_name(data: &SelectedGameData, name: &str) -> i32 {
    data.items()
        .iter()
        .find(|i| {
            i.name.as_deref() == Some(name) && i.certificate_template == -1 && !i.stack_variant
        })
        .map(|i| i.id)
        .unwrap_or_else(|| panic!("missing item {name}"))
}

#[test]
fn picks_rune_chainbody_over_adamant_plate_and_skips_rune_plate_before_dragon_slayer() {
    let Ok(data) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    if data.wear_requirement_rows().is_empty() {
        return;
    }
    let addy_plate = item_id_by_name(&data, "Adamant platebody");
    let rune_chain = item_id_by_name(&data, "Rune chainbody");
    let rune_plate = item_id_by_name(&data, "Rune platebody");
    let rune_scim = item_id_by_name(&data, "Rune scimitar");
    let anti_dragon = item_id_by_name(&data, "Dragonfire shield");
    let rune_2h = item_id_by_name(&data, "Rune 2h sword");

    let bank = bank_with(&[
        (addy_plate, 1),
        (rune_chain, 1),
        (rune_plate, 1),
        (rune_scim, 1),
        (anti_dragon, 1),
        (rune_2h, 1),
    ]);
    let stock = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&bank),
    };
    let stats = [
        stat("Attack", 40),
        stat("Defence", 40),
        stat("Strength", 40),
    ];

    let no_ds = StaticQuests(&[]);
    let plan = plan_best_gear(
        &GearRequest::for_style(GearStyle::Melee).with_locked(WornSlot::LeftHand, anti_dragon),
        &stock,
        GearWorld {
            data: &data,
            stats: &stats,
            quests: Some(&no_ds),
            members: true,
        },
    );
    assert!(plan.ready());
    assert_eq!(plan.desired.get(&WornSlot::Torso), Some(&rune_chain));
    assert_eq!(plan.desired.get(&WornSlot::RightHand), Some(&rune_scim));
    assert_eq!(plan.desired.get(&WornSlot::LeftHand), Some(&anti_dragon));

    let with_ds = StaticQuests(&["dragonquest"]);
    let plan_after = plan_best_gear(
        &GearRequest::for_style(GearStyle::Melee).with_locked(WornSlot::LeftHand, anti_dragon),
        &stock,
        GearWorld {
            data: &data,
            stats: &stats,
            quests: Some(&with_ds),
            members: true,
        },
    );
    assert_eq!(plan_after.desired.get(&WornSlot::Torso), Some(&rune_plate));
}

#[test]
fn downgrades_gracefully_at_low_stats() {
    let Ok(data) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    if data.wear_requirement_rows().is_empty() {
        return;
    }
    let iron_scim = item_id_by_name(&data, "Iron scimitar");
    let rune_scim = item_id_by_name(&data, "Rune scimitar");
    let bank = bank_with(&[(iron_scim, 1), (rune_scim, 1)]);
    let stock = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&bank),
    };
    let stats = [stat("Attack", 1), stat("Defence", 1), stat("Strength", 1)];
    let plan = plan_best_gear(
        &GearRequest::for_style(GearStyle::Melee),
        &stock,
        GearWorld {
            data: &data,
            stats: &stats,
            quests: None,
            members: false,
        },
    );
    assert_eq!(plan.desired.get(&WornSlot::RightHand), Some(&iron_scim));
}
