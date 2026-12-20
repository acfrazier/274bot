//! Booth opening: selects a scene booth, walks to its stand and sends the open action.

use super::loc::offers_ci;
use super::log::LogCall;
use super::scene::nearest_use_quickly;
use super::timing::{
    access_walk_options, bank_state, current_tile, in_game, resume_walk, walk_request, OpeningWalk,
    TimeBound,
};
use super::*;
use crate::bank::ops::bank_near;
use crate::bank::seat_transfer::unavailable;
use crate::bank::BANK_READY_MS;
use crate::interact::InteractReq;
use crate::reach_rules::Target;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BoothSelection {
    pub(super) id: i32,
    pub(super) tile: WorldTile,
    pub(super) name: Option<String>,
    pub(super) action: Option<String>,
}
pub(super) enum BoothApproach {
    Operate,
    Walk(WorldTile),
    Unavailable,
}

pub(super) fn booth_approach(can_operate: bool, destination: Option<WorldTile>) -> BoothApproach {
    if can_operate {
        BoothApproach::Operate
    } else {
        destination.map_or(BoothApproach::Unavailable, BoothApproach::Walk)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BoothMode {
    Booth,
    Named,
}

pub(super) struct BoothOpen {
    pub(super) mode: BoothMode,
    pub(super) stand: Option<WorldTile>,
    pub(super) wanted: Option<BankSeatObjectAccess>,
    pub(super) phase: BoothPhase,
    pub(super) selected: Option<BoothSelection>,
    pub(super) last_approach_dest: Option<WorldTile>,
    pub(super) walk: Option<OpeningWalk>,
    pub(super) open_generation: u64,
}

pub(super) enum BoothPhase {
    Begin,
    WaitStand { deadline: TimeBound },
    WaitSelected { deadline: TimeBound },
    WaitFresh { deadline: TimeBound },
    WaitReady { deadline: TimeBound },
}

impl BoothOpen {
    pub(super) fn new(
        mode: BoothMode,
        stand: Option<WorldTile>,
        wanted: Option<BankSeatObjectAccess>,
    ) -> Self {
        Self {
            mode,
            stand,
            wanted,
            phase: BoothPhase::Begin,
            selected: None,
            last_approach_dest: None,
            walk: None,
            open_generation: u64::MAX,
        }
    }

    pub(super) fn poll(
        &mut self,
        cx: &mut ActionContext<'_>,
        _log: &mut LogCall,
        _log_enabled: bool,
    ) -> Poll<Result<bool, ActionError>> {
        loop {
            if !in_game(cx) {
                return Poll::Ready(Ok(false));
            }
            let phase = std::mem::replace(&mut self.phase, BoothPhase::Begin);
            match self.step(phase, cx) {
                Flow::Again => {}
                Flow::Wait => return Poll::Pending,
                Flow::Done(result) => return Poll::Ready(result),
            }
        }
    }

    fn step(&mut self, phase: BoothPhase, cx: &mut ActionContext<'_>) -> Flow {
        match phase {
            BoothPhase::Begin => self.step_begin(cx),
            BoothPhase::WaitStand { deadline } => self.step_wait_stand(deadline, cx),
            BoothPhase::WaitSelected { deadline } => self.step_wait_selected(deadline, cx),
            BoothPhase::WaitFresh { deadline } => self.step_wait_fresh(deadline, cx),
            BoothPhase::WaitReady { deadline } => self.step_wait_ready(deadline, cx),
        }
    }

    /// Ends on a loaded open bank; otherwise waits for the item list.
    fn ready_or_wait(&mut self, loaded: bool, cx: &ActionContext<'_>) -> Flow {
        if loaded {
            return Flow::Done(Ok(true));
        }
        self.phase = BoothPhase::WaitReady {
            deadline: TimeBound::new(cx, BANK_READY_MS),
        };
        Flow::Wait
    }

    fn step_begin(&mut self, cx: &mut ActionContext<'_>) -> Flow {
        let (open, loaded, generation) = bank_state(cx);
        if open {
            return self.ready_or_wait(loaded, cx);
        }
        if let Some(stand) = self.stand {
            if !bank_near(current_tile(cx), stand, 1) {
                return self.walk_to_stand(stand, cx);
            }
        }
        self.select_and_approach(generation, cx)
    }

    fn walk_to_stand(&mut self, stand: WorldTile, cx: &mut ActionContext<'_>) -> Flow {
        match cx.walk(walk_request(cx, stand, 1, access_walk_options())) {
            Ok(request_id) => {
                self.walk = Some(OpeningWalk::new(cx, request_id));
                self.phase = BoothPhase::WaitStand {
                    deadline: TimeBound::new(cx, WALK_BOUND_MS),
                };
                Flow::Wait
            }
            Err(ActionError::BudgetExhausted) => {
                self.phase = BoothPhase::Begin;
                Flow::Wait
            }
            Err(error) => Flow::Done(Err(error)),
        }
    }

    fn select_and_approach(&mut self, generation: u64, cx: &mut ActionContext<'_>) -> Flow {
        let Some(selected) = self.select(cx) else {
            return Flow::Done(Ok(false));
        };
        self.selected = Some(selected);
        self.open_generation = generation;
        approach_flow(self.approach_or_open(cx))
    }

    fn step_wait_stand(&mut self, deadline: TimeBound, cx: &mut ActionContext<'_>) -> Flow {
        let (open, loaded, generation) = bank_state(cx);
        if open {
            return self.ready_or_wait(loaded, cx);
        }
        let stand = self.stand.expect("stand walk");
        if bank_near(current_tile(cx), stand, 1) {
            self.open_generation = generation;
            return self.select_and_approach(generation, cx);
        }
        if deadline.reached(cx) {
            return Flow::Done(Ok(false));
        }
        if let Some(walk) = self.walk.as_mut() {
            if let Err(error) = resume_walk(walk, cx, stand, 1) {
                return Flow::Done(Err(error));
            }
        }
        self.phase = BoothPhase::WaitStand { deadline };
        Flow::Wait
    }

    fn step_wait_selected(&mut self, deadline: TimeBound, cx: &mut ActionContext<'_>) -> Flow {
        let (open, loaded, _) = bank_state(cx);
        if open {
            return self.ready_or_wait(loaded, cx);
        }
        if !self.selected_still_present(cx) {
            return Flow::Done(Ok(false));
        }
        let Some(approach) = self.live_approach(cx) else {
            return Flow::Done(Ok(false));
        };
        match approach {
            BoothApproach::Operate => match self.send_open(cx) {
                Ok(()) => Flow::Wait,
                Err(ActionError::BudgetExhausted) => {
                    self.phase = BoothPhase::WaitSelected { deadline };
                    Flow::Wait
                }
                Err(error) => Flow::Done(Err(error)),
            },
            BoothApproach::Unavailable => Flow::Done(Ok(false)),
            BoothApproach::Walk(destination) => {
                if deadline.reached(cx) {
                    return Flow::Done(Ok(false));
                }
                done_flow(self.start_approach(cx, destination, deadline))
            }
        }
    }

    fn step_wait_fresh(&mut self, deadline: TimeBound, cx: &mut ActionContext<'_>) -> Flow {
        let (open, loaded, generation) = bank_state(cx);
        if open && loaded && generation > self.open_generation {
            return Flow::Done(Ok(true));
        }
        if deadline.reached(cx) {
            return Flow::Done(Ok(false));
        }
        self.phase = BoothPhase::WaitFresh { deadline };
        Flow::Wait
    }

    fn step_wait_ready(&mut self, deadline: TimeBound, cx: &mut ActionContext<'_>) -> Flow {
        let (open, loaded, _) = bank_state(cx);
        if open && loaded {
            return Flow::Done(Ok(true));
        }
        if deadline.reached(cx) {
            return Flow::Done(Ok(false));
        }
        self.phase = BoothPhase::WaitReady { deadline };
        Flow::Wait
    }

    pub(super) fn select(&self, cx: &ActionContext<'_>) -> Option<BoothSelection> {
        let rows = cx.snapshot().locs()?.value;
        if let Some(wanted) = self.wanted.as_ref() {
            let here = current_tile(cx);
            let level = here.map(|tile| tile.level);
            let row = ops::booth_named(rows, &wanted.name, &wanted.op, level, here)?;
            return Some(BoothSelection {
                id: row.id,
                tile: row.tile,
                name: Some(wanted.name.clone()),
                action: Some(wanted.op.clone()),
            });
        }
        if self.mode == BoothMode::Named {
            return None;
        }
        let here = current_tile(cx)?;
        let row = nearest_use_quickly(rows, here, here.level)?;
        Some(BoothSelection {
            id: row.id,
            tile: row.tile,
            name: None,
            action: None,
        })
    }

    pub(super) fn selected_still_present(&self, cx: &ActionContext<'_>) -> bool {
        let Some(selected) = self.selected.as_ref() else {
            return false;
        };
        let Some(rows) = cx.snapshot().locs() else {
            return false;
        };
        Self::selected_booth_still_present(
            selected,
            rows.value,
            current_tile(cx).map(|here| here.level),
        )
    }
    pub(super) fn selected_booth_still_present(
        selected: &BoothSelection,
        rows: &[LocView],
        current_level: Option<i32>,
    ) -> bool {
        if selected.name.is_none() && selected.action.is_none() {
            return rows
                .iter()
                .any(|row| row.id == selected.id && row.tile == selected.tile);
        }
        rows.iter()
            .any(|row| row_matches_selection(row, selected, current_level))
    }

    pub(super) fn live_approach(&self, cx: &ActionContext<'_>) -> Option<BoothApproach> {
        let selected = self.selected.as_ref()?;
        let snapshot = cx.snapshot();
        let locs = snapshot.locs()?;
        let loc = locs
            .value
            .iter()
            .find(|row| row.id == selected.id && row.tile == selected.tile)?;
        let target = Target::loc(loc);
        Some(booth_approach(
            target.operable(snapshot),
            target.stand(snapshot),
        ))
    }

    pub(super) fn approach_or_open(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<Option<bool>, ActionError>> {
        match self.live_approach(cx) {
            Some(BoothApproach::Operate) => match self.send_open(cx) {
                Ok(()) => Poll::Pending,
                Err(ActionError::BudgetExhausted) => Poll::Pending,
                Err(error) => Poll::Ready(Err(error)),
            },
            Some(BoothApproach::Walk(destination)) => {
                let deadline = TimeBound::new(cx, WALK_BOUND_MS);
                self.start_approach(cx, destination, deadline)
                    .map(|result| result.map(Some))
            }
            Some(BoothApproach::Unavailable) | None => Poll::Ready(Ok(Some(false))),
        }
    }

    pub(super) fn start_approach(
        &mut self,
        cx: &mut ActionContext<'_>,
        destination: WorldTile,
        deadline: TimeBound,
    ) -> Poll<Result<bool, ActionError>> {
        if self.last_approach_dest == Some(destination) {
            if let Some(walk) = self.walk.as_mut() {
                if let Err(error) = walk.resume(cx, destination, 0, access_walk_options()) {
                    if error != ActionError::BudgetExhausted {
                        return Poll::Ready(Err(error));
                    }
                }
            }
            self.phase = BoothPhase::WaitSelected { deadline };
            return Poll::Pending;
        }
        match cx.walk(walk_request(cx, destination, 0, access_walk_options())) {
            Ok(request_id) => {
                self.walk = Some(OpeningWalk::new(cx, request_id));
                self.last_approach_dest = Some(destination);
                self.phase = BoothPhase::WaitSelected { deadline };
                Poll::Pending
            }
            Err(ActionError::BudgetExhausted) => {
                self.phase = BoothPhase::WaitSelected { deadline };
                Poll::Pending
            }
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    pub(super) fn send_open(&mut self, cx: &mut ActionContext<'_>) -> Result<(), ActionError> {
        let Some(selected) = self.selected.as_ref() else {
            return Err(unavailable("bank booth selection unavailable"));
        };
        cx.emit(InteractReq::OpenBooth {
            x: selected.tile.x,
            z: selected.tile.z,
            level: selected.tile.level,
            id: selected.id,
            name: selected.name.clone(),
            action: selected.action.clone(),
        })?;
        self.open_generation = bank_state(cx).2;
        self.phase = BoothPhase::WaitFresh {
            deadline: TimeBound::new(cx, BANK_READY_MS),
        };
        Ok(())
    }
}

/// Maps an approach poll onto the phase machine: `None` continues the loop.
fn approach_flow(poll: Poll<Result<Option<bool>, ActionError>>) -> Flow {
    match poll {
        Poll::Pending => Flow::Wait,
        Poll::Ready(Err(error)) => Flow::Done(Err(error)),
        Poll::Ready(Ok(Some(value))) => Flow::Done(Ok(value)),
        Poll::Ready(Ok(None)) => Flow::Again,
    }
}

fn done_flow(poll: Poll<Result<bool, ActionError>>) -> Flow {
    match poll {
        Poll::Pending => Flow::Wait,
        Poll::Ready(result) => Flow::Done(result),
    }
}

fn row_matches_selection(
    row: &LocView,
    selected: &BoothSelection,
    current_level: Option<i32>,
) -> bool {
    row.id == selected.id
        && row.tile == selected.tile
        && row.name.as_deref() == selected.name.as_deref()
        && selected
            .action
            .as_deref()
            .is_some_and(|action| offers_ci(row, action))
        && current_level.is_none_or(|level| level == row.tile.level)
}
