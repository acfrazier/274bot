//! Crate search, banana picking, packing and the fill loop.

use super::*;
use crate::hunt::scene::Scene;

/// Frozen `searchBananaCrate` (`crate.ts:36–60`).
pub(super) struct SearchCrate {
    pub(super) phase: SearchCratePhase,
    pub(super) walk: Option<Resilient>,
}

#[derive(Clone, Copy)]
pub(super) enum SearchCratePhase {
    Walk,
    Settle(u32),
    Read { mark: i32 },
}

impl SearchCrate {
    pub(super) fn start(
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, Option<CrateState>> {
        match leg(facts.crate_tile, 2, host) {
            Ok(walk) => Ok(Self {
                phase: SearchCratePhase::Walk,
                walk: Some(walk),
            }),
            Err(true) => Ok(Self {
                phase: SearchCratePhase::Settle(SETTLE_TICKS),
                walk: None,
            }),
            Err(false) => {
                logs.push_back("could not reach the plantation crate".into());
                Err(None)
            }
        }
    }

    pub(super) fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<Option<CrateState>> {
        match self.phase {
            SearchCratePhase::Walk => {
                let reached = step_leg(
                    self.walk
                        .as_mut()
                        .expect("walking crate search retains its resilient walk"),
                    host,
                    logs,
                )?;
                match reached {
                    true => {
                        self.walk = None;
                        self.phase = SearchCratePhase::Settle(SETTLE_TICKS);
                        None
                    }
                    false => {
                        logs.push_back("could not reach the plantation crate".into());
                        Some(None)
                    }
                }
            }
            SearchCratePhase::Settle(left) if left > 1 => {
                self.phase = SearchCratePhase::Settle(left - 1);
                None
            }
            SearchCratePhase::Settle(_) => {
                let Some(crate_loc) = nearest_loc(6, |row| {
                    row.id == facts.crate_loc && has_op(row, &facts.crate_search)
                }) else {
                    logs.push_back("no searchable Crate at the plantation".into());
                    return Some(None);
                };
                let mark = chat_mark();
                search(&crate_loc, &facts.crate_search, host);
                host.clock().arm(CRATE_READ_MS);
                self.phase = SearchCratePhase::Read { mark };
                None
            }
            SearchCratePhase::Read { mark } => {
                let said = said_since(mark, " ");
                let state = read_crate_messages(&said, facts.crate_capacity);
                if state.is_none() && !host.clock().bound_reached() {
                    return None;
                }
                logs.push_back(match state {
                    Some(state) => format!(
                        "plantation crate: rum={} bananas={}",
                        state.rum, state.bananas
                    ),
                    None => format!(
                        "plantation crate said nothing readable: [{}]",
                        said_since(mark, " | ")
                    ),
                });
                Some(state)
            }
        }
    }
}

/// Frozen `pickBananas(want)` (`karamja.ts:45–74`).
pub(super) struct Pick {
    pub(super) want: i32,
    pub(super) attempt: u32,
    pub(super) phase: PickPhase,
    pub(super) walk: Option<Resilient>,
}

#[derive(Clone, Copy)]
pub(super) enum PickPhase {
    Walk,
    Settle(u32),
    Wait { before: i32 },
}

impl Pick {
    pub(super) fn start(
        facts: &BoatFacts,
        want: i32,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, i32> {
        if held(facts.banana) >= want {
            return Err(held(facts.banana));
        }
        let (phase, walk) = match leg(facts.grove_tile, 4, host) {
            Ok(walk) => (PickPhase::Walk, Some(walk)),
            Err(true) => (PickPhase::Settle(SETTLE_TICKS), None),
            Err(false) => {
                logs.push_back("could not reach the banana grove".into());
                return Err(held(facts.banana));
            }
        };
        let mut pick = Self {
            want,
            attempt: 0,
            phase,
            walk,
        };
        if matches!(pick.phase, PickPhase::Settle(_)) {
            if let Some(done) = pick.next(facts, logs) {
                return Err(done);
            }
        }
        Ok(pick)
    }

    /// The loop head: `Some(picked)` once the loop ends.
    pub(super) fn next(&mut self, facts: &BoatFacts, logs: &mut VecDeque<String>) -> Option<i32> {
        if self.attempt >= PICK_ATTEMPTS || held(facts.banana) >= self.want || inventory_full() {
            return Some(self.finish(facts, logs));
        }
        self.walk = None;
        self.phase = PickPhase::Settle(SETTLE_TICKS);
        None
    }

    pub(super) fn finish(&self, facts: &BoatFacts, logs: &mut VecDeque<String>) -> i32 {
        let picked = held(facts.banana);
        logs.push_back(format!("picked {picked} bananas"));
        picked
    }

    pub(super) fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<i32> {
        match self.phase {
            PickPhase::Walk => {
                let reached = step_leg(
                    self.walk
                        .as_mut()
                        .expect("banana picker retains its resilient walk"),
                    host,
                    logs,
                )?;
                match reached {
                    true => {
                        self.walk = None;
                        self.next(facts, logs)
                    }
                    false => {
                        logs.push_back("could not reach the banana grove".into());
                        Some(held(facts.banana))
                    }
                }
            }
            PickPhase::Settle(left) if left > 1 => {
                self.phase = PickPhase::Settle(left - 1);
                None
            }
            PickPhase::Settle(_) => {
                let Some(tree) = nearest_loc(20, |row| facts.is_fruiting_tree(row)) else {
                    logs.push_back("no bearing Banana Tree in range of the grove anchor".into());
                    return Some(self.finish(facts, logs));
                };
                let Some(action) = facts.tree_action(tree.id) else {
                    logs.push_back("selected banana tree has no content operation".into());
                    return Some(self.finish(facts, logs));
                };
                let before = held(facts.banana);
                search(&tree, action, host);
                host.clock().arm(PICK_MS);
                self.phase = PickPhase::Wait { before };
                None
            }
            PickPhase::Wait { before } => {
                if held(facts.banana) <= before && !host.clock().bound_reached() {
                    return None;
                }
                host.clock().deadline = None;
                self.attempt += 1;
                self.next(facts, logs)
            }
        }
    }
}

/// Frozen `driveUntil(expect, [], log)` (`prompts.ts:73–93`) with the
/// selected banana item as its `useOnLoc` goal.
pub(super) struct DriveUntil {
    pub(super) before: i32,
    pub(super) deadline: std::time::Instant,
    pub(super) choice: Option<DialogPages>,
}

impl DriveUntil {
    pub(super) fn expect(&self, facts: &BoatFacts) -> bool {
        held(facts.banana) < self.before
    }

    pub(super) fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        if let Some(choice) = self.choice.as_mut() {
            if !choice.step(host, logs)? {
                return Some(self.expect(facts));
            }
            self.choice = None;
            return None;
        }
        if host.clock().now() >= self.deadline {
            return Some(self.expect(facts));
        }
        if self.expect(facts) {
            return Some(true);
        }
        let (modal, cont) = chat_state();
        if modal != -1 || cont {
            self.choice = Some(DialogPages::new(false, &[]));
            return self.step(facts, host, logs);
        }
        None
    }
}

/// Frozen `useOnLoc` over selected banana and crate facts (`prompts.ts:316–345`).
pub(super) enum PackOne {
    Walk { before: i32, walk: Resilient },
    Settle { before: i32, left: u32 },
    Drive(DriveUntil),
}

impl PackOne {
    pub(super) fn start(facts: &BoatFacts, host: &mut dyn Host) -> Result<Self, bool> {
        let before = held(facts.banana);
        match leg(facts.crate_tile, 2, host) {
            Ok(walk) => Ok(Self::Walk { before, walk }),
            Err(true) => Ok(Self::Settle {
                before,
                left: SETTLE_TICKS,
            }),
            Err(false) => Err(false),
        }
    }

    pub(super) fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        match self {
            Self::Walk { before, walk } => {
                if !step_leg(walk, host, logs)? {
                    return Some(false);
                }
                *self = Self::Settle {
                    before: *before,
                    left: SETTLE_TICKS,
                };
                None
            }
            Self::Settle { left, .. } if *left > 1 => {
                *left -= 1;
                None
            }
            Self::Settle { before, .. } => {
                let before = *before;
                let target = nearest_loc(6, |row| row.id == facts.crate_loc);
                let item = with_scene(|scene| banana_item(scene, facts.banana));
                let (Some(target), Some((name, slot))) = (target, item) else {
                    logs.push_back(format!(
                        "no crate id {} or item {} near ({},{})",
                        facts.crate_loc, facts.banana, facts.crate_tile.x, facts.crate_tile.z
                    ));
                    return Some(false);
                };
                host.emit(InteractReq::UseOn {
                    name,
                    kind: "loc".into(),
                    target_name: Some(target.name),
                    x: target.x,
                    z: target.z,
                    level: target.level,
                    index: None,
                    source_item_id: Some(facts.banana),
                    source_item_slot: slot,
                    target_item_id: None,
                    target_item_slot: None,
                });
                *self = Self::Drive(DriveUntil {
                    before,
                    deadline: host.clock().now() + Duration::from_millis(DRIVE_UNTIL_MS),
                    choice: None,
                });
                None
            }
            Self::Drive(drive) => drive.step(facts, host, logs),
        }
    }
}

/// Frozen `fillCrate` (`karamja.ts:79–113`).
pub(super) struct Fill {
    pub(super) facts: Rc<BoatFacts>,
    pub(super) pass: i32,
    pub(super) want: i32,
    pub(super) packed: i32,
    pub(super) phase: FillPhase,
}

pub(super) enum FillPhase {
    Search(SearchCrate),
    Pick(Pick),
    WalkCrate(Resilient),
    Settle(u32),
    Pack(PackOne),
    Final(SearchCrate),
}

impl Fill {
    pub(super) fn start(
        facts: Rc<BoatFacts>,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, bool> {
        let mut fill = Self {
            facts,
            pass: 0,
            want: 0,
            packed: 0,
            phase: FillPhase::Settle(0),
        };
        match fill.pass_head(host, logs) {
            Some(done) => Err(done),
            None => Ok(fill),
        }
    }

    /// The `for (pass < crate_capacity)` head, else the closing read.
    pub(super) fn pass_head(
        &mut self,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        let start = SearchCrate::start(&self.facts, host, logs);
        if self.pass >= self.facts.crate_capacity {
            return match start {
                Ok(search) => {
                    self.phase = FillPhase::Final(search);
                    None
                }
                Err(_) => Some(false),
            };
        }
        match start {
            Ok(search) => {
                self.phase = FillPhase::Search(search);
                None
            }
            Err(_) => Some(false),
        }
    }

    pub(super) fn after_read(
        &mut self,
        state: CrateState,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        if state.bananas >= self.facts.crate_capacity {
            return Some(true);
        }
        self.want = self.facts.crate_capacity - state.bananas;
        match Pick::start(&self.facts, self.want, host, logs) {
            Ok(pick) => {
                self.phase = FillPhase::Pick(pick);
                None
            }
            Err(picked) => self.after_pick(picked, host, logs),
        }
    }

    pub(super) fn after_pick(
        &mut self,
        picked: i32,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        if picked == 0 {
            logs.push_back("the grove gave up no bananas".into());
            return Some(false);
        }
        match leg(self.facts.crate_tile, 2, host) {
            Ok(walk) => {
                self.phase = FillPhase::WalkCrate(walk);
                None
            }
            Err(true) => {
                self.phase = FillPhase::Settle(SETTLE_TICKS);
                None
            }
            Err(false) => Some(false),
        }
    }

    /// The pack loop head (`packed < want && held(banana) > 0`).
    pub(super) fn pack_head(
        &mut self,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        if self.packed < self.want && held(self.facts.banana) > 0 {
            if let Ok(pack) = PackOne::start(&self.facts, host) {
                self.phase = FillPhase::Pack(pack);
                return None;
            }
        }
        self.pass += 1;
        self.pass_head(host, logs)
    }

    fn count_pack(&mut self, finished: bool) {
        if finished {
            self.packed += 1;
        } else {
            self.packed = self.want;
        }
    }

    pub(super) fn step(
        &mut self,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        match &mut self.phase {
            FillPhase::Search(search) => match search.step(&self.facts, host, logs)? {
                None => Some(false),
                Some(state) => self.after_read(state, host, logs),
            },
            FillPhase::Final(search) => Some(
                search
                    .step(&self.facts, host, logs)?
                    .is_some_and(|state| state.bananas >= self.facts.crate_capacity),
            ),
            FillPhase::Pick(pick) => {
                let picked = pick.step(&self.facts, host, logs)?;
                self.after_pick(picked, host, logs)
            }
            FillPhase::WalkCrate(walk) => {
                if !step_leg(walk, host, logs)? {
                    return Some(false);
                }
                self.phase = FillPhase::Settle(SETTLE_TICKS);
                None
            }
            FillPhase::Settle(left) if *left > 1 => {
                *left -= 1;
                None
            }
            FillPhase::Settle(_) => {
                self.packed = 0;
                self.pack_head(host, logs)
            }
            FillPhase::Pack(pack) => {
                let finished = pack.step(&self.facts, host, logs)?;
                self.count_pack(finished);
                self.pack_head(host, logs)
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct TriedStands {
    pub(super) tiles: [Option<WorldTile>; TALK_ATTEMPTS as usize * 2],
}

impl TriedStands {
    pub(super) fn contains(&self, tile: WorldTile) -> bool {
        self.tiles.contains(&Some(tile))
    }

    pub(super) fn insert(&mut self, tile: WorldTile) {
        if self.contains(tile) {
            return;
        }
        if let Some(slot) = self.tiles.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(tile);
        }
    }
}

fn untried(tried: &TriedStands) -> impl Fn(WorldTile) -> bool + '_ {
    move |stand| tried.contains(stand)
}

fn banana_item(scene: &dyn Scene, banana: i32) -> Option<(String, Option<i32>)> {
    let mut item = None;
    scene.since_login().for_each_inv(&mut |row| {
        if row.id == banana {
            item = Some((row.name_or_empty().to_string(), row.slot));
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    item
}

pub(super) fn next_talk_stand(
    host: &dyn Host,
    npc: &str,
    tried: &TriedStands,
) -> Result<WorldTile, &'static str> {
    let Some(target) = host.talk_target(npc) else {
        return Err("no posted talkable Luthas row");
    };
    let Some(from) = here() else {
        return Err("the observed player tile is unavailable");
    };
    let search = with_reach_view(host, |view| {
        target.next_stand_in(Some(view), from, untried(tried))
    });
    match search {
        StandSearch::Found(stand) => Ok(stand),
        StandSearch::Unknown => Err("the posted reach flood does not start on the player"),
        StandSearch::Exhausted => Err("no untried reachable stand beside Luthas is available"),
    }
}

/// Whether `here()` is currently an operable stand beside `npc`'s live
/// footprint (`None` when `npc` is not posted in the scene).
pub(super) fn luthas_operable_here(host: &dyn Host, npc: &str) -> Option<bool> {
    let target = host.talk_target(npc)?;
    let from = here()?;
    Some(with_reach_view(host, |view| {
        target.npc_operable_in(Some(view), from)
    }))
}

/// Whether `stand` remains a reachable wall-clear stand beside `npc`'s live
/// footprint (`true` when `npc` or the live flood is temporarily absent).
pub(super) fn stand_still_beside_luthas(host: &dyn Host, npc: &str, stand: WorldTile) -> bool {
    let Some(target) = host.talk_target(npc) else {
        return true;
    };
    let Some(from) = here() else {
        return true;
    };
    with_reach_view(host, |view| {
        !matches!(
            target.next_stand_in(Some(view), from, |tile| tile != stand),
            StandSearch::Exhausted
        )
    })
}

pub(super) fn record_recovery_log(logs: &mut VecDeque<String>, line: String) {
    api::host_log!(
        api::hostlog::Category::ScriptLifecycle,
        api::hostlog::Level::Warn,
        "{}",
        line
    );
    logs.push_back(line);
}

pub(super) fn log_approach_failure(
    logs: &mut VecDeque<String>,
    attempt: u32,
    cause: ApproachFailure,
    stand: WorldTile,
    detail: &str,
) {
    let line = format!(
        "boat fare Luthas approach {attempt}/{TALK_ATTEMPTS} failed cause={} stand=({},{},{}) detail={detail}",
        cause.label(),
        stand.x, stand.z, stand.level
    );
    record_recovery_log(logs, line);
}

pub(super) fn log_staging_failure(
    logs: &mut VecDeque<String>,
    attempt: u32,
    tile: WorldTile,
    detail: &str,
) {
    record_recovery_log(
        logs,
        format!(
            "boat fare Luthas staging attempt {attempt}/{TALK_ATTEMPTS} failed tile=({},{},{}) detail={detail}",
            tile.x, tile.z, tile.level
        ),
    );
}

pub(super) fn log_terminal_failure(logs: &mut VecDeque<String>, attempt: u32, detail: &str) {
    let line = format!(
        "boat fare Luthas recovery ended after attempt {attempt}/{TALK_ATTEMPTS}: {detail}"
    );
    record_recovery_log(logs, line);
}
