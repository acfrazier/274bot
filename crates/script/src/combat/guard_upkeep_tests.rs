use super::*;
use crate::combat::risk::odds::{Event, EventKind, HitChance};
use crate::combat::risk::{guarded_bound, Food, GuardTick};
use api::obj_names::ItemDefView;
use api::snapshot::{
    GameSnapshot, HitmarkView, HitmarksView, ItemActionFamily, ItemContainer, ItemView, StatView,
    WorldStateView, WorldTile,
};

const SHRIMP: i32 = 315;
const SHARK: i32 = 385;
const KARAMBWAN: i32 = 3144;
const TICK: u16 = 100;

fn frame_with_food(rows: &[i32]) -> GameSnapshot {
    let mut snapshot = GameSnapshot::new();
    snapshot.seed_ingame(2);
    snapshot.seed_tick(u32::from(TICK));
    snapshot.seed_world(WorldStateView::default());
    snapshot.seed_local_player(crate::quester::families::tests::local_player(WorldTile {
        x: 3200,
        z: 3200,
        level: 0,
    }));
    snapshot.seed_stats(vec![StatView {
        index: 3,
        name: "Hitpoints".into(),
        effective: 30,
        base: 50,
        xp: 0,
        used: true,
    }]);
    snapshot.seed_equipment(Vec::new());
    snapshot.seed_inventory(
        rows.iter()
            .enumerate()
            .map(|(slot, &id)| ItemView {
                def: ItemDefView {
                    id,
                    name: Some(format!("Food {id}")),
                    stackable: false,
                    members: false,
                    base_value: 0,
                    noted: false,
                    certificate_link: -1,
                    certificate_template: -1,
                },
                container: ItemContainer::Inventory,
                action_family: ItemActionFamily::Held,
                slot: slot as i32,
                count: 1,
                actions: vec![Some("Eat".into())],
                component_id: 0,
            })
            .collect(),
        28,
    );
    snapshot.seed_varps(Vec::new());
    snapshot.seed_hitmarks(HitmarksView {
        marks: [HitmarkView {
            value: 0,
            kind: 0,
            cycle: 0,
        }; 4],
        loop_cycle: 0,
    });
    snapshot
}

fn frame(snapshot: &GameSnapshot) -> Frame<'_> {
    let tick = u64::from(snapshot.tick());
    Frame::borrow(SnapshotView::new(
        Some(snapshot),
        api::quest_progress::EvidenceStamp {
            tick,
            sequence: tick,
            run: api::selected::RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
        },
    ))
    .unwrap()
}

#[test]
fn guard_replay_and_supplies_agree_on_bite_boundaries() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = shared_tables().unwrap();
    let fast = 22 * policy::hits_before_bite(1);
    let mixed = 15 * policy::hits_before_bite(1) + 12 * policy::hits_before_bite(4);
    // label, HP, cap, volley, burst, poison, exact caller floor, top-up,
    // input held, food, bite. One guaranteed hit at T+3 distinguishes an
    // admitted, delivered heal from merely computing an eating line.
    let cases = [
        (
            "full",
            50,
            50,
            Some(30),
            60,
            0,
            55,
            true,
            false,
            SHRIMP,
            false,
        ),
        (
            "above even line",
            45,
            50,
            Some(0),
            0,
            0,
            44,
            false,
            false,
            SHRIMP,
            false,
        ),
        (
            "at even line",
            44,
            50,
            Some(0),
            0,
            0,
            44,
            false,
            false,
            SHRIMP,
            true,
        ),
        (
            "below even line",
            43,
            50,
            Some(0),
            0,
            0,
            44,
            false,
            false,
            SHRIMP,
            true,
        ),
        (
            "non-fitting caution",
            44,
            50,
            Some(0),
            0,
            0,
            44,
            false,
            false,
            SHARK,
            false,
        ),
        (
            "fast critical",
            45,
            50,
            Some(22),
            fast,
            0,
            0,
            false,
            false,
            SHARK,
            true,
        ),
        (
            "above fast critical",
            46,
            50,
            Some(22),
            fast,
            0,
            0,
            false,
            false,
            SHARK,
            false,
        ),
        (
            "mixed rates",
            43,
            50,
            Some(27),
            mixed,
            0,
            0,
            false,
            false,
            SHARK,
            true,
        ),
        (
            "unpoisoned",
            43,
            50,
            Some(21),
            40,
            0,
            0,
            false,
            false,
            SHARK,
            false,
        ),
        (
            "poison mark",
            43,
            50,
            Some(21),
            40,
            2,
            0,
            false,
            false,
            SHARK,
            true,
        ),
        (
            "unknown danger",
            26,
            99,
            None,
            0,
            1,
            0,
            false,
            false,
            SHRIMP,
            true,
        ),
        (
            "pre-entry",
            45,
            50,
            Some(0),
            0,
            0,
            1,
            true,
            false,
            SHRIMP,
            true,
        ),
        (
            "pre-entry no overheal",
            45,
            50,
            Some(0),
            0,
            0,
            1,
            true,
            false,
            SHARK,
            false,
        ),
        (
            "held input",
            45,
            50,
            Some(22),
            fast,
            0,
            0,
            false,
            true,
            SHARK,
            false,
        ),
    ];
    for (name, hp, hp_max, danger, burst, poison_fire, eat_floor, top_up, locked, id, expected) in
        cases
    {
        let snapshot = frame_with_food(&[id]);
        let frame = frame(&snapshot);
        let mut guard = WalkGuard::new(Arc::clone(&tables), true, true, None);
        if locked {
            guard
                .schedule
                .admitted(OpKind::Drink, TICK - 1, 0, false, InputEffect::Standard);
        }
        let inputs = policy::EatInputs {
            danger,
            burst: danger.map(|_| burst),
            poison_fire,
            hp,
            hp_max,
            tick: TICK,
            eat_floor,
            top_up,
        };
        let selected = guard
            .choose_eat(&frame, inputs)
            .and_then(|choice| choice.ordinary);
        assert_eq!(selected, expected.then_some(id), "guard: {name}");
        let replayed = super::super::risk::replay_bite(&frame, &tables, &guard.schedule, inputs);
        assert_eq!(replayed, expected.then_some(id), "replay: {name}");
        let hit = Event {
            tick: 3,
            kind: EventKind::Certain,
            amount: hp as u8,
            hit: HitChance::ceil_from(1.0),
        };
        let bound = guarded_bound(
            &[hit],
            hp as u8,
            hp_max as u8,
            Food {
                item: id,
                heal: tables.food(id).unwrap().heal as u8,
                count: 1,
            },
            |tick| GuardTick {
                danger,
                burst: inputs.burst,
                poison_fire,
                eat_floor,
                top_up,
                input_locked: locked || tick != 0,
            },
        )
        .unwrap();
        assert_eq!(
            bound.bound,
            if expected { 0.0 } else { 1.0 },
            "supplies: {name}"
        );
    }
}

#[test]
fn top_up_selects_largest_fitting_unreserved_food_not_combo() {
    if !api::test_support::game_data_available() {
        return;
    }
    let tables = shared_tables().unwrap();
    let snapshot = frame_with_food(&[SHRIMP, SHARK, KARAMBWAN]);
    let frame = frame(&snapshot);
    let inputs = policy::EatInputs {
        danger: Some(0),
        burst: Some(0),
        poison_fire: 0,
        hp: 30,
        hp_max: 50,
        tick: TICK,
        eat_floor: 1,
        top_up: true,
    };
    let mut guard = WalkGuard::new(Arc::clone(&tables), true, true, None);
    assert_eq!(
        guard.choose_eat(&frame, inputs).unwrap().ordinary,
        Some(SHARK)
    );
    guard.protected_items = Some(Arc::from([super::super::FoodReserve { id: SHARK, qty: 1 }]));
    let choice = guard.choose_eat(&frame, inputs).unwrap();
    assert_eq!((choice.ordinary, choice.combo), (None, Some(KARAMBWAN)));
    guard.schedule.admitted(
        OpKind::Eat,
        TICK,
        0,
        false,
        InputEffect::Food(tables.food(KARAMBWAN).unwrap()),
    );
    assert!(
        guard.choose_eat(&frame, inputs).is_none(),
        "delayed bite still owns input"
    );
}
