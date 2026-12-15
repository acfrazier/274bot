use super::*;
use api::bank_memory::{BankMemory, ObservedAt};
use api::obj_names::ItemDefView;
use api::snapshot::{ItemActionFamily, ItemContainer, ItemView, WorldTile};
use client::io::ClientRevision;

#[derive(Debug)]
struct StaticWilderness;
impl WildernessLevels for StaticWilderness {
    fn level(&self, tile: WorldTile) -> i32 {
        if tile.level == 0 && tile.z >= 3525 {
            ((tile.z - 3520) / 8) + 1
        } else {
            0
        }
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
            stackable: id == COINS_ITEM_ID,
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

fn session_bank(rows: &[(i32, i32)]) -> BankMemory {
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

fn test_world<'a>(
    data: &'a Arc<SelectedGameData>,
    recipes: Option<&'a Arc<api::recipes::RecipeCatalog>>,
    gather: Option<&'a Arc<api::gather_methods::GatherCatalog>>,
    stats: &'a [StatView],
    allow_wilderness: bool,
) -> PreflightWorld<'a> {
    PreflightWorld {
        data,
        recipes,
        gather,
        stats,
        quests: None,
        quest_points: Some(32),
        members: false,
        allow_wilderness,
        wilderness: Some(&StaticWilderness),
        walk: WalkOptions::default(),
        evidence: EvidenceStamp {
            run: api::selected::RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        },
    }
}

#[test]
fn requests_bank_scan_when_bank_is_unknown_and_passes_once_known() {
    let Ok(data) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    let spec = PreflightSpec {
        quest_id: "dragon".to_owned(),
        min_quest_points: 32,
        extra_coins: 2_000,
        food: Some(FoodRequest::for_hp(120, 10)),
        ..PreflightSpec::default()
    };
    let stats = [
        stat("Attack", 40),
        stat("Defence", 40),
        stat("Strength", 40),
    ];

    // Unknown bank -> NeedsBankScan instead of false shortage.
    let unknown_bank = BankMemory::default();
    let stock_unknown = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&unknown_bank),
    };
    assert_eq!(
        evaluate(
            &spec,
            &stock_unknown,
            test_world(&data, None, None, &stats, false)
        ),
        PreflightVerdict::NeedsBankScan
    );

    // Known bank with 2,000 coins + 10 lobsters (120 HP) -> Ready!
    let bank = session_bank(&[(COINS_ITEM_ID, 2_000), (379, 10)]);
    let stock_ready = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&bank),
    };
    match evaluate(
        &spec,
        &stock_ready,
        test_world(&data, None, None, &stats, false),
    ) {
        PreflightVerdict::Ready(summary) => {
            assert_eq!(summary.estimated_coins, 2_000);
            assert!(summary.food.expect("food plan").satisfied());
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // Known empty bank -> Blocked upfront with both coin and food shortages!
    let empty_bank = session_bank(&[]);
    let stock_short = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&empty_bank),
    };
    match evaluate(
        &spec,
        &stock_short,
        test_world(&data, None, None, &stats, false),
    ) {
        PreflightVerdict::Blocked { shortages } => {
            assert!(shortages.iter().any(|s| matches!(
                s,
                PreflightShortage::Coins {
                    have: 0,
                    need: 2_000
                }
            )));
            assert!(shortages.iter().any(|s| matches!(
                s,
                PreflightShortage::Food {
                    have_hp: 0,
                    need_hp: 120,
                    ..
                }
            )));
        }
        other => panic!("expected Blocked, got {other:?}"),
    }
}

#[test]
fn iron_bar_preflight_respects_allow_wilderness_at_level_one() {
    let Ok(data) = api::game_data::for_revision(ClientRevision::R289) else {
        return;
    };
    let recipes = crate::quester::compile::prepare_for_test({
        let data = Arc::clone(&data);
        move |worker| data.prepare_recipes(worker)
    })
    .expect("289 recipes");
    let gather = crate::quester::compile::prepare_for_test({
        let data = Arc::clone(&data);
        move |worker| data.prepare_gathering(worker)
    })
    .expect("289 gathering");
    let spec = PreflightSpec {
        quest_id: "hunt".to_owned(),
        items: vec![PreflightItem::required("iron_bar", 1)],
        ..PreflightSpec::default()
    };
    let stats = [stat("Mining", 1), stat("Smithing", 1)];
    let empty_bank = session_bank(&[]);
    let stock = Stock {
        pack: Some(&[]),
        capacity: Some(28),
        worn: Some(&[]),
        bank: Some(&empty_bank),
    };

    // Wilderness off + level 1 Mining/Smithing -> blocked upfront.
    assert!(matches!(
        evaluate(
            &spec,
            &stock,
            test_world(&data, Some(&recipes), Some(&gather), &stats, false)
        ),
        PreflightVerdict::Blocked { .. }
    ));

    // Wilderness on -> Ready via Wilderness iron bar spawn!
    assert!(matches!(
        evaluate(
            &spec,
            &stock,
            test_world(&data, Some(&recipes), Some(&gather), &stats, true)
        ),
        PreflightVerdict::Ready(_)
    ));
}
