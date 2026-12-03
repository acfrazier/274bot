use super::*;
use crate::combat::risk::{
    assess, drive_synchronously,
    tests::{estimate, facts, fixture, input, tile},
    timeline, RiskInput,
};
use nav_planner::{
    producer,
    router::{Leg, Route},
    transport::TransportEdge,
    world::NavWorld,
};
use std::future::ready;

fn route_ceiling(
    world: &NavWorld,
    route: &Route,
    context: &Estimate<'_>,
    input: RiskInput,
) -> (usize, Vec<Floor>) {
    let view = producer::route_view(world, route).unwrap();
    let assessment = assess(view, context, input);
    let route = NetRoute {
        path: view,
        assessment: &assessment,
        zones: context.zones.unwrap(),
        wilderness: context.wilderness,
    };
    let path = RoutePath::new(view).unwrap();
    let account =
        timeline::known_poison_charge(input.poison, input.tick, context.risks.poison_unknown_v)
            .unwrap()
            .account_pulse();
    drive_synchronously(async {
        let mut work = Work::default();
        let mut checkpoint = || ready(());
        let clock = Clock::route(path, 5, &mut work, &mut checkpoint)
            .await
            .unwrap();
        let mut model = schedule(&clock, context, route, &mut work, &mut checkpoint)
            .await
            .unwrap();
        prefix_poison(&mut model, &clock, account, &mut work, &mut checkpoint)
            .await
            .unwrap();
        let floors = ceiling(
            route,
            path,
            &clock,
            &model,
            account,
            &mut work,
            &mut checkpoint,
        )
        .await
        .unwrap();
        (usize::from(clock.end), floors)
    })
}

const PACED_ENTRY_HP: u8 = 6;

fn wolf_ceiling() -> Option<(usize, Vec<Floor>)> {
    let (combat, risks) = facts()?;
    let (world, route) = fixture(&[(102, 839)], false, 113);
    let mut condition = input(PoisonState::Clear);
    condition.hp = PACED_ENTRY_HP;
    Some(route_ceiling(
        &world,
        &route,
        &estimate(&world, combat, risks),
        condition,
    ))
}

#[test]
fn ceiling_prices_the_second_running_step_before_acquisition() {
    let Some((_, floors)) = wolf_ceiling() else {
        return;
    };
    // From x=100, only the second running step reaches the wolf's
    // acquisition tile. Pursuit does not start until tick 1.
    assert!(
        matches!(floors[0], Floor::At(hp) if hp >= PACED_ENTRY_HP),
        "the second step must make fire certain at tick 0, got {:?}",
        floors[0]
    );
}

#[test]
fn ceiling_keeps_pursuit_after_the_walk_ends() {
    let Some((end, floors)) = wolf_ceiling() else {
        return;
    };
    // There are no positions left to raise the ceiling beyond the
    // walk clock, but a pursuer can still be retained.
    assert_eq!(floors.get(end + 1), Some(&Floor::Unbounded));
}

#[test]
fn ceiling_covers_the_bounded_hold_on_a_poisoned_ladder() {
    let Some((combat, risks)) = facts() else {
        return;
    };
    let (world, mut route) = fixture(&[], false, 100);
    let at = tile(100);
    let to = api::WorldTile { level: 1, ..at };
    let edge = TransportEdge {
        kind: nav_planner::transport::TransportKind::Ladder,
        at,
        to,
        takeoff: None,
        player_delta: None,
        loc_id: 1747,
        option: 1,
        ticks: 3,
        dir: None,
        open_loc_id: None,
        skill_req: vec![],
        item_req: vec![],
        consumed_req: vec![],
        item_returns: vec![],
        quest_req: vec![],
        varp_req: vec![],
        worn_req: vec![],
        worn_all_req: vec![],
        forbidden_held: vec![],
        forbidden_worn: vec![],
        members_req: false,
        wildy_cap: None,
        quest_gates: None,
        extra: None,
    };
    route.ticks = f64::from(edge.ticks);
    route.legs[0] = Leg::Transport {
        edge: Box::new(edge),
    };
    route.dest = to;
    let condition = input(PoisonState::Poisoned {
        per_tick: 2,
        last_mark: 999,
        hit_since_mark: true,
    });
    let (end, floors) = route_ceiling(&world, &route, &estimate(&world, combat, risks), condition);
    // No pursuer or walking position can cover the middle of this hold.
    assert_eq!(floors[end / 2], Floor::Unbounded);
}

fn attack(tick: u16, hit: f64, amount: u8) -> Event {
    Event {
        tick,
        hit: HitChance::ceil_from(hit),
        kind: EventKind::Attack,
        amount,
    }
}

fn fixed(tick: u16, amount: u8) -> Event {
    Event {
        tick,
        amount,
        hit: HitChance::ceil_from(0.0),
        kind: EventKind::Poison,
    }
}

#[test]
fn b_first_charges_before_a_and_before_heal() {
    let a = attack(1, 0.9, 1);
    let b = attack(0, 0.1, 10);
    let mut work = Work::default();
    let bounds = super::super::drive_synchronously(solve(
        &[b, a],
        &[Floor::At(11), Floor::At(0)],
        20,
        &mut work,
        &mut || std::future::ready(()),
    ))
    .unwrap();
    assert!(bounds.fire >= 1.0 / 55.0);
    assert!(bounds.sum > DEATH_BOUND);
    assert_eq!(bounds.death_before_fire, 0.0);

    let mut reordered = Chain::new(20).unwrap();
    reordered.apply(a, &mut work).unwrap();
    reordered.test(Floor::At(11), &mut work).unwrap();
    reordered.apply(b, &mut work).unwrap();
    reordered.test(Floor::At(0), &mut work).unwrap();
    assert_eq!(reordered.fire, 0.0);
    // All the paths that fire in this example could escape alive. Giving
    // escape credit would admit them, even though the fire bound exceeds 1%.
    assert_eq!(reordered.death(), 0.0);
}

#[test]
fn entry_tests_the_second_running_step_and_uncertified_positions() {
    let mut work = Work::default();
    let mut chain = Chain::new(20).unwrap();
    let tiles = [Floor::At(4), Floor::At(0), Floor::At(30), Floor::Unbounded];
    chain
        .test(paced_floor(tiles.into_iter()), &mut work)
        .unwrap();
    assert_eq!(chain.fire, 1.0);
    let mut omitted = Chain::new(20).unwrap();
    omitted
        .test(paced_floor(tiles.into_iter().take(2)), &mut work)
        .unwrap();
    assert_eq!(omitted.fire, 0.0);
    assert_eq!(
        paced_floor([Floor::Dormant, Floor::Unbounded].into_iter()),
        Floor::Unbounded
    );
}

#[derive(Clone, Copy)]
struct Roll {
    amount: u8,
    hit_num: u128,
    hit_den: u128,
    stochastic: bool,
}

impl Roll {
    fn event(self, tick: u16) -> Event {
        if self.stochastic {
            attack(tick, self.hit_num as f64 / self.hit_den as f64, self.amount)
        } else {
            fixed(tick, self.amount)
        }
    }

    fn outcomes(self) -> impl Iterator<Item = (u8, u128, u128)> {
        let width = u128::from(self.amount) + 1;
        (0..=self.amount).filter_map(move |damage| {
            if self.stochastic {
                let den = self.hit_den * width;
                let num = if damage == 0 {
                    den - self.hit_num * (width - 1)
                } else {
                    self.hit_num
                };
                (num != 0).then_some((damage, num, den))
            } else {
                (damage == self.amount).then_some((damage, 1, 1))
            }
        })
    }
}

// Cross-multiply against the exact binary value of the returned upper bound.
fn covers(bound: f64, num: u128, den: u128) -> bool {
    if num == 0 {
        return bound >= 0.0;
    }
    if bound == 0.0 {
        return false;
    }
    let bits = bound.to_bits();
    let shift = 1075 - ((bits >> 52) & 0x7ff) as u32;
    let mantissa = u128::from((bits & ((1 << 52) - 1)) | (1 << 52));
    mantissa * den >= num << shift
}

#[derive(Clone, Copy)]
struct Path {
    model: u8,
    real: u8,
    fire: bool,
    real_fire: bool,
    mass: u128,
}

#[test]
fn exact_oracle_covers_every_prefix_and_first_fire() {
    let first = Roll {
        amount: 3,
        hit_num: 1,
        hit_den: 2,
        stochastic: true,
    };
    let second = Roll {
        amount: 2,
        hit_num: 1,
        hit_den: 4,
        stochastic: true,
    };
    let mark = Roll {
        amount: 1,
        hit_num: 0,
        hit_den: 1,
        stochastic: false,
    };
    for hp in 1..=6 {
        for rate_a in [2, 3] {
            for rate_b in [2, 3] {
                for phase in 0..3 {
                    for (floor_one, floor_three) in [
                        (Floor::At(hp), Floor::Dormant),
                        (Floor::At(1), Floor::At(2)),
                        (Floor::Dormant, Floor::At(0)),
                        (Floor::Dormant, Floor::Unbounded),
                        (Floor::Dormant, Floor::Dormant),
                    ] {
                        let floors = [Floor::Dormant, floor_one, Floor::Dormant, floor_three];
                        let mut paths = vec![Path {
                            model: hp,
                            real: hp,
                            fire: false,
                            real_fire: false,
                            mass: 1,
                        }];
                        let mut den = 1;
                        let mut work = Work::default();
                        let mut production = Chain::new(hp).unwrap();
                        let mut no_fire = Chain::new(hp).unwrap();
                        for (tick, floor) in (0..4u16).zip(floors) {
                            for roll in [
                                (tick % rate_a == 0).then_some(first),
                                (tick >= 1 && (tick - 1) % rate_b == 0).then_some(second),
                                (tick == phase).then_some(mark),
                            ]
                            .into_iter()
                            .flatten()
                            {
                                production.apply(roll.event(tick), &mut work).unwrap();
                                no_fire.apply(roll.event(tick), &mut work).unwrap();
                                den *= roll.outcomes().next().unwrap().2;
                                paths = paths
                                    .into_iter()
                                    .flat_map(|path| {
                                        roll.outcomes().map(move |(damage, num, _)| Path {
                                            model: path.model.saturating_sub(damage),
                                            real: path.real.saturating_sub(damage),
                                            mass: path.mass * num,
                                            ..path
                                        })
                                    })
                                    .collect();
                            }
                            let exact_death = paths
                                .iter()
                                .filter(|path| path.model == 0)
                                .map(|path| path.mass)
                                .sum();
                            assert!(covers(no_fire.death(), exact_death, den));
                            production.test(floor, &mut work).unwrap();
                            for path in &mut paths {
                                // A bite from tick 1 settles only on tick 2.
                                if tick == 2 && path.real != 0 {
                                    path.real = hp;
                                }
                                assert!(path.model <= path.real || path.real == 0);
                                match floor {
                                    Floor::Dormant => {}
                                    Floor::At(value) => {
                                        path.fire |= path.model <= value;
                                        path.real_fire |= (1..=value).contains(&path.real);
                                    }
                                    Floor::Unbounded => {
                                        path.fire = true;
                                        path.real_fire |= path.real != 0;
                                    }
                                }
                            }
                            let exact_fire = paths
                                .iter()
                                .filter(|path| path.fire)
                                .map(|path| path.mass)
                                .sum();
                            let real_fire = paths
                                .iter()
                                .filter(|path| path.real_fire)
                                .map(|path| path.mass)
                                .sum();
                            assert!(exact_fire >= real_fire);
                            assert!(covers(production.fire, exact_fire, den));
                            assert!(production.fire - exact_fire as f64 / (den as f64) < 1e-12);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn lethal_dormant_shadow_is_charged_when_the_next_floor_appears() {
    let mut work = Work::default();
    let mut chain = Chain::new(2).unwrap();
    // The real HP may have been raised by a delayed bite. Its model is
    // already at zero but must stay available for the *first* fire test.
    chain.apply(fixed(0, 2), &mut work).unwrap();
    chain.test(Floor::Dormant, &mut work).unwrap();
    assert_eq!(chain.fire, 0.0);
    assert_eq!(chain.death(), 1.0);
    chain.test(Floor::At(1), &mut work).unwrap();
    assert_eq!(chain.fire, 1.0);
    // Removing the dead shadow on the dormant edge yields no fire here.
    let mut discarded = Chain::new(2).unwrap();
    discarded.rows[discarded.active].fill(0.0);
    discarded.test(Floor::At(1), &mut work).unwrap();
    assert_eq!(discarded.fire, 0.0);
}

#[test]
fn probability_budget_refuses_before_reporting_a_partial_bound() {
    let mut work = Work::new(0);
    let mut chain = Chain::new(99).unwrap();
    assert_eq!(
        chain.apply(attack(0, 1.0, 5), &mut work),
        Err(UnknownWhy::Overflow)
    );
}

#[test]
fn a_landing_range_rephases_once_not_at_every_possible_edge() {
    let mut model = Schedule::new(80);
    model.hits.push(Application::hit(0, 6, 134));
    let clock = Clock {
        points: Vec::new(),
        holds: vec![Hold {
            at: 0,
            wait: Window {
                first: 15,
                last: 35,
            },
        }],
        end: 80,
    };
    super::super::drive_synchronously(prefix_poison(
        &mut model,
        &clock,
        0,
        &mut Work::default(),
        &mut || std::future::ready(()),
    ))
    .unwrap();
    // The latest allowed boundary cannot yield a new mark on every edge.
    // A 30-tick residue and a single rephase permit at most four marks here.
    let marks = model.events.events();
    let total: u32 = marks.iter().map(|mark| u32::from(mark.amount)).sum();
    assert_eq!(total, 24);
    assert!(
        marks[0].tick <= 1,
        "first leg starts in the worst allowed phase"
    );
}
