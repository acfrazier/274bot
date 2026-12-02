//! Frozen `Traversal.walkTo` / `walkResilient` boat-fare recovery over the
//! whole plantation job: employment, picking, a full crate, route-reported fare
//! payment and the re-walk to the boat. Driven through the registered
//! machine families and synthetic posts only.

use super::BoatFacts;
use crate::compat::walk::tests::{post_walk_outcome, reset, NoJs};
use crate::machine::{self, Outcome, Started, Take};
use crate::scene::observed::{self, CarryRow, ChatLine, EntityRow, ItemRow, SceneRow};
use api::query::ReachQueryView;
use api::snapshot::WorldTile;
use script::interact::InteractReq;
use serde_json::json;
use std::rc::Rc;
const MUSA: WorldTile = WorldTile {
    x: 2954,
    z: 3147,
    level: 0,
};
const PORT_SARIM: WorldTile = WorldTile {
    x: 3029,
    z: 3217,
    level: 0,
};

fn selected_facts() -> Rc<BoatFacts> {
    let data = api::game_data::for_revision(client::io::ClientRevision::R289)
        .expect("selected Karamja game data");
    crate::scene::selected_data::configure(Some(data));
    BoatFacts::selected().expect("selected Karamja facts")
}

/// The synthetic scene: the tile, pack, chat and the plantation rows.
struct World {
    facts: Rc<BoatFacts>,
    tick: u64,
    here: WorldTile,
    coins: i32,
    bananas: i32,
    filler: i32,
    modal: i32,
    cont: bool,
    options: Vec<String>,
    lines: Vec<ChatLine>,
    seq: i32,
    luthas_posted: bool,
    ours: bool,
    /// The reach flood the host would post from the player's tile, posted again
    /// on every [`Self::post`] so it always starts where the player stands.
    flood: Option<Flood>,
}

impl World {
    fn new(here: WorldTile, coins: i32) -> Self {
        Self {
            facts: selected_facts(),
            tick: 1,
            here,
            coins,
            bananas: 0,
            filler: 0,
            modal: -1,
            cont: false,
            options: Vec::new(),
            lines: Vec::new(),
            seq: 0,
            luthas_posted: true,
            ours: false,
            flood: None,
        }
    }

    fn post(&mut self) {
        self.tick += 1;
        if let Some(flood) = &self.flood {
            flood.install(self.here);
        }
        let mut inv = vec![ItemRow {
            id: self.facts.coins,
            count: self.coins,
            name: Some("Coins".into()),
            slot: Some(0),
            ..ItemRow::default()
        }];
        inv.extend((0..self.bananas).map(|slot| ItemRow {
            id: self.facts.banana,
            count: 1,
            name: Some("Banana".into()),
            slot: Some(1 + slot),
            ..ItemRow::default()
        }));
        inv.extend((0..self.filler).map(|slot| ItemRow {
            id: 1511,
            count: 1,
            name: Some("Logs".into()),
            slot: Some(1 + self.bananas + slot),
            ..ItemRow::default()
        }));
        let here = self.here;
        let mut locs = vec![loc(
            self.facts.crate_loc,
            "Crate",
            self.facts.crate_tile.x,
            self.facts.crate_tile.z,
            self.facts.crate_tile.level,
            0,
            &self.facts.crate_search,
        )];
        locs.extend(self.facts.tree_actions.iter().map(|tree| {
            loc(
                tree.id,
                "Banana Tree",
                self.facts.grove_tile.x - 1,
                self.facts.grove_tile.z,
                self.facts.grove_tile.level,
                1,
                &tree.action,
            )
        }));
        observed::post(self.tick, |post| {
            post.session(true)
                .ours(self.ours)
                .here(observed::Tile {
                    x: here.x,
                    z: here.z,
                    level: here.level,
                })
                .inv_size(28)
                .inv(inv)
                .chat_modal_id(self.modal)
                .chat_continue(self.cont)
                .chat_options(self.options.clone())
                .chat_lines(self.lines.clone())
                .npcs(if self.luthas_posted {
                    vec![EntityRow {
                        index: 50,
                        name: Some(self.facts.luthas_name.clone().into()),
                        x: self.facts.luthas_anchor.x,
                        z: self.facts.luthas_anchor.z + 1,
                        level: self.facts.luthas_anchor.level,
                        distance: 1,
                        size: 1,
                        nx: self.facts.luthas_anchor.x,
                        nz: self.facts.luthas_anchor.z + 1,
                        actions: vec!["Talk-to".into()].into(),
                        reachable_adj: true,
                        ..EntityRow::default()
                    }]
                } else {
                    Vec::new()
                })
                .locs(locs);
        });
    }

    fn say(&mut self, text: &str) {
        self.seq += 1;
        self.lines.push(ChatLine {
            seq: self.seq,
            text: text.into(),
        });
    }
}

fn loc(id: i32, name: &str, x: i32, z: i32, level: i32, distance: i32, action: &str) -> SceneRow {
    SceneRow {
        id,
        name: Some(name.into()),
        x,
        z,
        level,
        distance,
        actions: vec![action.into()].into(),
        shape: 10,
        angle: 0,
        in_combat: false,
    }
}

fn tick() -> Vec<InteractReq> {
    machine::step(&mut NoJs);
    machine::merge_ops(Vec::new())
}

/// Tick until an op matches, with no other op on the way; the match.
fn until(world: &mut World, what: &str, want: impl Fn(&InteractReq) -> bool) -> InteractReq {
    for _ in 0..40 {
        world.post();
        let ops = tick();
        if let Some(hit) = ops.iter().find(|op| want(op)) {
            assert_eq!(ops.len(), 1, "{what}: one op, got {ops:?}");
            return hit.clone();
        }
        assert!(ops.is_empty(), "{what}: unexpected ops {ops:?}");
    }
    panic!("{what}: never emitted");
}

fn walk_near(to: WorldTile, radius: i32) -> impl Fn(&InteractReq) -> bool {
    move |op| {
        matches!(
            op,
            InteractReq::WalkNear {
                x,
                z,
                level,
                radius: r,
                compat_tile_intent: true,
                ..
            } if *x == to.x && *z == to.z && *level == to.level && *r == radius
        )
    }
}
fn is_walk(op: &InteractReq) -> bool {
    matches!(op, InteractReq::Walk { .. })
}

fn token(op: &InteractReq) -> u64 {
    match op {
        InteractReq::Walk { request_id, .. } | InteractReq::WalkNear { request_id, .. } => {
            *request_id
        }
        other => panic!("not a walk: {other:?}"),
    }
}
fn walk_tile(op: &InteractReq) -> WorldTile {
    match op {
        InteractReq::Walk { x, z, level, .. } | InteractReq::WalkNear { x, z, level, .. } => {
            WorldTile {
                x: *x,
                z: *z,
                level: *level,
            }
        }
        other => panic!("not a walk: {other:?}"),
    }
}

fn orthogonally_adjacent(left: WorldTile, right: WorldTile) -> bool {
    left.level == right.level
        && u64::from(left.x.abs_diff(right.x)) + u64::from(left.z.abs_diff(right.z)) == 1
}

fn set_reach_bit(bits: &mut [u32], index: usize) {
    bits[index / 32] |= 1 << (index % 32);
}

fn luthas_tile(anchor: WorldTile) -> WorldTile {
    WorldTile {
        x: anchor.x,
        z: anchor.z + 1,
        level: anchor.level,
    }
}

/// The four stands beside Luthas, except `blocked`, all reachable.
fn luthas_flood(anchor: WorldTile, blocked: Option<WorldTile>) -> Flood {
    let npc = luthas_tile(anchor);
    let reached = [(0, -1), (1, 0), (0, 1), (-1, 0)]
        .into_iter()
        .map(|(dx, dz)| WorldTile {
            x: npc.x + dx,
            z: npc.z + dz,
            level: npc.level,
        })
        .filter(|stand| blocked != Some(*stand))
        .map(|stand| (stand, 1))
        .collect();
    Flood {
        npc,
        reached,
        walkable_only: Vec::new(),
    }
}

/// What the host posts for a player's tile: one flood from it. Tiles in `reached`
/// are exactly reachable with the dequeue order given by their rank, ties broken
/// by distance from the player, and every step between tiles is open; the player's
/// own tile has rank 0.
#[derive(Clone)]
struct Flood {
    npc: WorldTile,
    reached: Vec<(WorldTile, u16)>,
    walkable_only: Vec<WorldTile>,
}

impl Flood {
    fn install(&self, here: WorldTile) {
        let mut order: Vec<(u16, u32, WorldTile)> = self
            .reached
            .iter()
            .filter(|(stand, _)| *stand != here)
            .map(|&(stand, rank)| {
                let distance = here.x.abs_diff(stand.x) + here.z.abs_diff(stand.z);
                (rank, distance, stand)
            })
            .collect();
        order.sort_by_key(|&(rank, distance, stand)| (rank, distance, stand.x, stand.z));
        let tiles: Vec<WorldTile> = [here, self.npc]
            .into_iter()
            .chain(order.iter().map(|&(_, _, stand)| stand))
            .chain(self.walkable_only.iter().copied())
            .collect();
        let min_x = tiles.iter().map(|tile| tile.x).min().unwrap_or(here.x) - 2;
        let min_z = tiles.iter().map(|tile| tile.z).min().unwrap_or(here.z) - 2;
        let width = tiles.iter().map(|tile| tile.x).max().unwrap_or(here.x) + 3 - min_x;
        let height = tiles.iter().map(|tile| tile.z).max().unwrap_or(here.z) + 3 - min_z;
        let cells = (width * height) as usize;
        let index = |tile: WorldTile| ((tile.x - min_x) * height + (tile.z - min_z)) as usize;
        let mut walkable = vec![0; cells.div_ceil(32)];
        let mut reachable = vec![0; cells.div_ceil(32)];
        let mut reachable_adj = vec![0; cells.div_ceil(32)];
        let mut exact_rank = vec![u16::MAX; cells];
        let mut adjacent_rank = vec![u16::MAX; cells];
        let mut reach = |tile: WorldTile, rank: u16| {
            let i = index(tile);
            set_reach_bit(&mut walkable, i);
            set_reach_bit(&mut reachable, i);
            set_reach_bit(&mut reachable_adj, i);
            exact_rank[i] = rank;
            adjacent_rank[i] = rank;
        };
        reach(here, 0);
        for (position, &(_, _, stand)) in order.iter().enumerate() {
            reach(stand, position as u16 + 1);
        }
        for &tile in &self.walkable_only {
            set_reach_bit(&mut walkable, index(tile));
        }
        set_reach_bit(&mut reachable_adj, index(self.npc));
        adjacent_rank[index(self.npc)] = 1;
        crate::materialize::reach_query::set_view_for_tests(ReachQueryView {
            available: true,
            base_x: min_x,
            base_z: min_z,
            level: self.npc.level,
            width,
            height,
            walkable,
            reachable,
            reachable_adj,
            exact_rank,
            adjacent_rank,
            step: vec![u8::MAX; cells],
            canlight: Vec::new(),
        });
    }
}

fn is_talk(name: String) -> impl Fn(&InteractReq) -> bool {
    move |op| {
        matches!(op, InteractReq::Npc { name: got, action, index: Some(50) }
            if got == &name && action == "Talk-to")
    }
}

fn is_loc(id: i32, action: String) -> impl Fn(&InteractReq) -> bool {
    move |op| {
        matches!(op, InteractReq::Loc { action: got_action, id: Some(got_id), .. }
            if *got_id == id && got_action == &action)
    }
}

fn is_continue(op: &InteractReq) -> bool {
    matches!(op, InteractReq::ContinueDialog { component_id: None })
}

/// A failed walk whose navigator named `(id, count)` as the one short.
fn fail_short(world: &mut World, token: u64, dest: WorldTile, radius: i32, short: (i32, i32)) {
    world.tick += 1;
    post_walk_outcome(world.tick, token, world.here, dest, radius, true);
    observed::post(world.tick, |post| {
        post.walk_missing_carry(vec![CarryRow {
            id: short.0,
            count: short.1,
            name: Some("Coins".into()),
        }]);
    });
}

/// Talk-to Luthas, answer his option list with the preferred line, turn one
/// Continue page, then let the chat close.
fn talk(world: &mut World, options: &[String], want: i32, after_answer: impl FnOnce(&mut World)) {
    let luthas_name = world.facts.luthas_name.clone();
    until(world, "talk to Luthas", is_talk(luthas_name));
    world.modal = 4882;
    world.options = options.to_vec();
    let answer = until(world, "answer Luthas", |op| {
        matches!(op, InteractReq::Answer { .. })
    });
    assert_eq!(answer, InteractReq::Answer { option: want });
    world.modal = 4883;
    world.options.clear();
    world.cont = true;
    after_answer(world);
    until(world, "continue Luthas", is_continue);
    world.modal = -1;
    world.cont = false;
}

fn start_walk_to(world: &mut World, consent: (Option<bool>, Option<bool>)) -> machine::Handle {
    world.post();
    let args = json!({
        "tile": { "x": PORT_SARIM.x, "z": PORT_SARIM.z, "level": 0 },
        "allowPrereqDialogue": consent.0,
        "allowQuestStart": consent.1,
    });
    match machine::start("walk-to", args, Vec::new(), 0) {
        Started::Running(handle) => handle,
        other => panic!("walk-to runs, got {other:?}"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryPoint {
    InitialTalk,
    PostFillTalk,
}

fn fail_luthas_reach(world: &mut World, what: &str) -> WorldTile {
    let luthas = world.facts.luthas_anchor;
    let name = world.facts.luthas_name.clone();
    until(world, what, is_talk(name));
    world.say("I can't reach that!");
    world.post();
    let ops = tick();
    let stand = match ops.as_slice() {
        [InteractReq::Walk { x, z, level, .. }] => WorldTile {
            x: *x,
            z: *z,
            level: *level,
        },
        other => panic!("failed Luthas reach starts a fresh stand walk: {other:?}"),
    };
    let npc = WorldTile {
        x: luthas.x,
        z: luthas.z + 1,
        level: luthas.level,
    };
    assert_ne!(stand, luthas, "retry uses another Luthas stand");
    assert!(
        orthogonally_adjacent(stand, npc),
        "retry stand {stand:?} is orthogonally adjacent to posted Luthas {npc:?}"
    );
    world.here = stand;
    stand
}

/// The whole plantation job up to the re-walk to the boat; returns the
/// row, the world, the first walk and the re-walk.
fn earn_the_fare(
    retry_point: Option<RetryPoint>,
    consent: (Option<bool>, Option<bool>),
) -> (machine::Handle, World, InteractReq, InteractReq) {
    reset();
    let mut world = World::new(MUSA, 5);
    world.flood = Some(luthas_flood(world.facts.luthas_anchor, None));
    let luthas = world.facts.luthas_anchor;
    let crate_tile = world.facts.crate_tile;
    let grove_tile = world.facts.grove_tile;
    let crate_id = world.facts.crate_loc;
    let crate_action = world.facts.crate_search.clone();
    let tree_id = world.facts.tree_actions[0].id;
    let tree_action = world.facts.tree_actions[0].action.clone();
    let capacity = world.facts.crate_capacity;
    let employment = world.facts.preferences[0].clone();
    let paid = world.facts.preferences[1].clone();
    let coins_id = world.facts.coins;
    let fare = world.facts.coin_payout;
    let h = start_walk_to(&mut world, consent);
    let first = machine::merge_ops(Vec::new());
    assert!(
        matches!(first.as_slice(), [op] if walk_near(PORT_SARIM, 2)(op)),
        "the first walk goes out in the caller's tick: {first:?}"
    );

    // The navigator reports the route's required coin count.
    fail_short(
        &mut world,
        token(&first[0]),
        PORT_SARIM,
        2,
        (coins_id, fare),
    );
    let walk_to_luthas = until(&mut world, "walk to Luthas", is_walk);
    assert_ne!(token(&walk_to_luthas), token(&first[0]));
    let first_stand = walk_tile(&walk_to_luthas);
    let npc = WorldTile {
        x: luthas.x,
        z: luthas.z + 1,
        level: luthas.level,
    };
    assert!(orthogonally_adjacent(first_stand, npc));
    world.here = first_stand;
    if retry_point == Some(RetryPoint::InitialTalk) {
        fail_luthas_reach(&mut world, "first talk to Luthas");
    }

    // Employment (luthas.rs2:8–10, the multi2's first line).
    let employment_options = [
        employment,
        "That customs officer is annoying isn't she?".into(),
    ];
    talk(&mut world, &employment_options, 1, |_| {});

    // fillCrate: the empty crate, then the grove.
    until(&mut world, "walk to the crate", walk_near(crate_tile, 2));
    world.here = crate_tile;
    until(
        &mut world,
        "search the crate",
        is_loc(crate_id, crate_action.clone()),
    );
    world.say("The crate is completely empty.");
    until(&mut world, "walk to the grove", walk_near(grove_tile, 4));
    world.here = grove_tile;
    for picked in 0..capacity {
        until(
            &mut world,
            "search a banana tree",
            is_loc(tree_id, tree_action.clone()),
        );
        world.bananas = picked + 1;
        world.say("You pick a banana.");
    }

    // Pack each banana (banana_crate.rs2 `oplocu`): one use per banana.
    until(
        &mut world,
        "walk back to the crate",
        walk_near(crate_tile, 2),
    );
    world.here = crate_tile;
    for packed in 0..capacity {
        let use_on = until(&mut world, "use a banana on the crate", |op| {
            matches!(op, InteractReq::UseOn { .. })
        });
        match use_on {
            InteractReq::UseOn {
                kind,
                x,
                z,
                source_item_id,
                ..
            } => {
                assert_eq!(kind, "loc");
                assert_eq!((x, z), (crate_tile.x, crate_tile.z));
                assert_eq!(source_item_id, Some(world.facts.banana));
            }
            _ => unreachable!(),
        }
        world.bananas = capacity - 1 - packed;
    }
    assert_eq!(world.bananas, 0);

    // The closing read says full; back to Luthas for the route-reported fare.
    until(
        &mut world,
        "re-read the crate",
        is_loc(crate_id, crate_action),
    );
    world.say("The crate is full of bananas.");
    let walk_back_to_luthas = until(&mut world, "walk back to Luthas", is_walk);
    let second_stand = walk_tile(&walk_back_to_luthas);
    let npc = WorldTile {
        x: luthas.x,
        z: luthas.z + 1,
        level: luthas.level,
    };
    assert!(orthogonally_adjacent(second_stand, npc));
    world.here = second_stand;
    let paid_options = [
        "Will you pay me for another crate full?".into(),
        paid,
        "So where are these bananas going to be delivered to?".into(),
        "That customs officer is annoying isn't she?".into(),
    ];
    if retry_point == Some(RetryPoint::PostFillTalk) {
        fail_luthas_reach(&mut world, "first post-fill talk to Luthas");
    }

    talk(&mut world, &paid_options, 2, |world| {
        world.coins = fare + 5;
        world.say(&format!("Luthas hands you {fare} coins."));
    });

    let again = until(
        &mut world,
        "walk to the boat again",
        walk_near(PORT_SARIM, 2),
    );
    (h, world, first[0].clone(), again)
}

#[test]
fn walk_to_retries_a_failed_luthas_approach_and_completes() {
    if !api::test_support::game_data_available() {
        return;
    }
    let (h, mut world, first, again) = earn_the_fare(Some(RetryPoint::InitialTalk), (None, None));
    assert_eq!(machine::take(h), Take::Pending);
    world.here = PORT_SARIM;
    world.post();
    assert!(tick().is_empty());
    assert_ne!(token(&again), token(&first));
    assert_eq!(machine::take(h), Take::Settled(Outcome::Done(json!(true))));
}
