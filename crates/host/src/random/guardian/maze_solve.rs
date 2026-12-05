//! The Maze visit: route selection, the rs2b0t `solveMaze` phase machine
/// (door opens, resyncs, shrine touch passes) and its give-up budget.
use super::*;

use api::hostlog::{Category, Level};

/// The Maze visit's bounded solver state. It ends with its episode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MazeVisit {
    /// The active solve, `None` while trapped without a route.
    solve: Option<maze::MazeSolve>,
    /// Solver ticks spent on this visit ([`maze::SOLVE_TICKS`] cap).
    ticks: u32,
    /// The solver gave this visit up with the player still on the square: no
    /// act, no hold and no `ours` until the player leaves it, so the slot's
    /// native run sees the trap and blocks instead of staying frozen.
    pub(super) stalled: bool,
}

impl Guardian {
    pub(super) fn maze_mut(&mut self) -> &mut MazeVisit {
        let family = &mut self.active_mut().family;
        if !matches!(family, Family::Maze(_)) {
            *family = Family::Maze(MazeVisit::default());
        }
        let Family::Maze(visit) = family else {
            unreachable!("the family was just made a maze visit")
        };
        visit
    }

    /// Walk the Maze out: select the route once, drain any mesbox chat, then
    /// step the phase machine. A pass that gives up restarts the route; the
    /// solver tick budget releases the slot when the player is still inside.
    pub(super) fn step_maze<D: Driver>(&mut self, driver: &mut D, snap: &GameSnapshot) {
        if !self.on_maze_square(snap) {
            self.end_solver();
            return;
        }
        let (px, pz, _) = snap.tile().expect("checked above");
        let visit = self.maze_mut();
        visit.ticks += 1;
        if visit.ticks > maze::SOLVE_TICKS {
            api::host_log!(
                Category::RandomEvent,
                Level::Warn,
                "maze: still inside after {} solver ticks at ({px},{pz}); giving the Maze up and releasing the slot",
                maze::SOLVE_TICKS
            );
            visit.solve = None;
            visit.stalled = true;
            self.end_solver();
            return;
        }
        if visit.solve.is_none() {
            self.select_maze_route((px, pz));
            return;
        }
        if chat_is_open(snap) {
            drain_maze_chat(visit.solve.as_mut().expect("checked above"), driver, snap);
            return;
        }
        visit.solve.as_mut().expect("checked above").continues = 0;
        let keep = step_maze_phase(
            visit.solve.as_mut().expect("checked above"),
            driver,
            snap,
            (px, pz),
        );
        if !keep {
            api::host_log!(
                Category::RandomEvent,
                Level::Warn,
                "maze: pass gave up; restarting the route from ({px},{pz})"
            );
            self.maze_mut().solve = None;
        }
    }

    /// The player stands on a tile the selected content traps as a Maze.
    fn on_maze_square(&self, snap: &GameSnapshot) -> bool {
        let Some((px, pz, level)) = snap.tile() else {
            return false;
        };
        api::random::trapped_area(px, pz, level) == Some(RandomKind::Maze)
    }

    /// Pick the door route from the current tile, logging the spawn and the
    /// unreachable-layout cases.
    fn select_maze_route(&mut self, me: (i32, i32)) {
        let (px, pz) = me;
        match maze::select_route(maze::graph(), me) {
            Some(doors) => {
                api::host_log!(
                    Category::RandomEvent,
                    Level::Info,
                    "maze: spawn ({px},{pz}) -> {} doors, first ({},{})",
                    doors.len(),
                    doors[0].0,
                    doors[0].1
                );
                self.maze_mut().solve = Some(maze::MazeSolve::new(doors));
            }
            None => {
                api::host_log!(
                    Category::RandomEvent,
                    Level::Warn,
                    "maze: no route solvable from ({px},{pz}); the layout does not reach the shrine from here"
                );
            }
        }
    }
}

/// A mesbox/briefing chat is drained first; while it is up nothing else
/// happens. A chat during an in-flight open is the wrong-door refusal
/// mesbox (rs2b0t clears it, then continues the route).
fn drain_maze_chat<D: Driver>(st: &mut maze::MazeSolve, driver: &mut D, snap: &GameSnapshot) {
    if matches!(
        st.phase,
        maze::MazePhase::OpenDoor { .. }
            | maze::MazePhase::OpenResync { .. }
            | maze::MazePhase::OpenShrine { .. }
    ) {
        st.refused = true;
    }
    if st.continues < maze::MESBOX_LIMIT {
        st.continues += 1;
        let mut ix = Interactions::new(snap, driver);
        let _ = ix.continue_dialog(None);
    }
}

/// One maze phase step (rs2b0t `solveMaze` loop body). Returns false when
/// the pass gives up and the route restarts.
fn step_maze_phase<D: Driver>(
    st: &mut maze::MazeSolve,
    driver: &mut D,
    _snap: &GameSnapshot,
    me: (i32, i32),
) -> bool {
    match st.phase {
        maze::MazePhase::WalkDoor => maze_walk_door_phase(st, driver, me),
        maze::MazePhase::OpenDoor { from } => maze_open_door_phase(st, me, from),
        maze::MazePhase::Resync => maze_resync_phase(st, driver, me),
        maze::MazePhase::OpenResync { from } => maze_open_resync_phase(st, me, from),
        maze::MazePhase::ShrineDoor => maze_shrine_door_phase(st, driver, me),
        maze::MazePhase::OpenShrine { from } => maze_open_shrine_phase(st, me, from),
        maze::MazePhase::Touch { pass } => maze_touch_phase(st, driver, me, pass),
        maze::MazePhase::TouchWait => maze_touch_wait_phase(st),
    }
}

fn maze_walk_door_phase<D: Driver>(
    st: &mut maze::MazeSolve,
    driver: &mut D,
    me: (i32, i32),
) -> bool {
    let Some(door) = st.target() else {
        st.phase = if st.doors.last() == Some(&maze::MAZE_SHRINE_DOOR) {
            maze::MazePhase::Touch { pass: 0 }
        } else {
            maze::MazePhase::ShrineDoor
        };
        st.touch_pass = 0;
        return true;
    };
    if cheb(me, door) <= 1 {
        maze_send_open(driver, door);
        st.phase = maze::MazePhase::OpenDoor { from: me };
        return true;
    }
    if !maze_walk_step(st, driver, me, door) {
        if st.next == 0 || st.resyncs >= maze::MAX_RESYNCS {
            return false;
        }
        st.resyncs += 1;
        st.walk_from = None;
        st.walk_sends = 0;
        st.wait_ticks = 0;
        st.phase = maze::MazePhase::Resync;
    }
    true
}

fn maze_open_door_phase(st: &mut maze::MazeSolve, me: (i32, i32), from: (i32, i32)) -> bool {
    if cheb(me, from) >= 2 || st.refused || st.wait_ticks >= maze::OPEN_WAIT {
        st.refused = false;
        st.next += 1;
        st.phase = maze::MazePhase::WalkDoor;
        st.walk_from = None;
        st.walk_sends = 0;
        st.wait_ticks = 0;
        return true;
    }
    st.wait_ticks += 1;
    true
}

fn maze_resync_phase<D: Driver>(st: &mut maze::MazeSolve, driver: &mut D, me: (i32, i32)) -> bool {
    let Some(prev_door) = st.target() else {
        return false;
    };
    if cheb(me, prev_door) <= 1 {
        maze_send_open(driver, prev_door);
        st.phase = maze::MazePhase::OpenResync { from: me };
        return true;
    }
    if !maze_walk_step(st, driver, me, prev_door) {
        st.phase = maze::MazePhase::WalkDoor;
        st.walk_from = None;
        st.walk_sends = 0;
        st.wait_ticks = 0;
    }
    true
}

fn maze_open_resync_phase(st: &mut maze::MazeSolve, me: (i32, i32), from: (i32, i32)) -> bool {
    if cheb(me, from) >= 2 || st.refused || st.wait_ticks >= maze::OPEN_WAIT {
        st.refused = false;
        st.phase = maze::MazePhase::WalkDoor;
        st.walk_from = None;
        st.walk_sends = 0;
        st.wait_ticks = 0;
        return true;
    }
    st.wait_ticks += 1;
    true
}

fn maze_shrine_door_phase<D: Driver>(
    st: &mut maze::MazeSolve,
    driver: &mut D,
    me: (i32, i32),
) -> bool {
    if cheb(me, maze::MAZE_SHRINE_DOOR) <= 1 {
        maze_send_open(driver, maze::MAZE_SHRINE_DOOR);
        st.phase = maze::MazePhase::OpenShrine { from: me };
        return true;
    }
    if !maze_walk_step(st, driver, me, maze::MAZE_SHRINE_DOOR) {
        return false;
    }
    true
}

fn maze_open_shrine_phase(st: &mut maze::MazeSolve, me: (i32, i32), from: (i32, i32)) -> bool {
    if cheb(me, from) >= 2 || st.refused || st.wait_ticks >= maze::OPEN_WAIT {
        st.refused = false;
        st.phase = maze::MazePhase::Touch {
            pass: st.touch_pass,
        };
        st.walk_from = None;
        st.walk_sends = 0;
        st.wait_ticks = 0;
        return true;
    }
    st.wait_ticks += 1;
    true
}

fn maze_touch_phase<D: Driver>(
    st: &mut maze::MazeSolve,
    driver: &mut D,
    me: (i32, i32),
    pass: u32,
) -> bool {
    if pass >= maze::TOUCH_LIMIT {
        return false;
    }
    if pass == 0 && cheb(me, maze::MAZE_SHRINE) <= 2 {
        maze_send_touch(st, driver, pass);
        return true;
    }
    let stand = maze::TOUCH_STANDS[pass as usize % maze::TOUCH_STANDS.len()];
    let onto = pass.is_multiple_of(2);
    let reached = if onto {
        me == stand
    } else {
        cheb(me, stand) <= 1
    };
    if reached {
        maze_send_touch(st, driver, pass);
        return true;
    }
    if !maze_walk_step(st, driver, me, stand) {
        st.phase = maze::MazePhase::Touch { pass: pass + 1 };
        st.walk_from = None;
        st.walk_sends = 0;
        st.wait_ticks = 0;
    }
    true
}

fn maze_touch_wait_phase(st: &mut maze::MazeSolve) -> bool {
    st.wait_ticks += 1;
    if st.wait_ticks >= maze::TOUCH_WAIT {
        st.wait_ticks = 0;
        let pass = st.touch_pass;
        st.touch_pass = pass + 1;
        if pass % 2 == 1 {
            st.phase = maze::MazePhase::ShrineDoor;
        } else {
            st.phase = maze::MazePhase::Touch { pass: pass + 1 };
        }
    }
    true
}

/// One `try_move` toward `target`; false when the walk is stuck
/// ([`maze::WALK_LIMIT`] sends without a tile change — the door is walled
/// off).
fn maze_walk_step<D: Driver>(
    st: &mut maze::MazeSolve,
    driver: &mut D,
    me: (i32, i32),
    target: (i32, i32),
) -> bool {
    if st.walk_from != Some(me) {
        st.walk_from = Some(me);
        st.walk_sends = 0;
    }
    st.walk_sends += 1;
    if st.walk_sends > maze::WALK_LIMIT {
        return false;
    }
    walk_nearest(driver, target.0, target.1);
    true
}

/// `oploc` Open on a route door (ids 3628–3632 at that tile).
fn maze_send_open<D: Driver>(driver: &mut D, tile: (i32, i32)) {
    let loc_id = maze::graph()
        .door_id
        .get(&tile)
        .copied()
        .unwrap_or(maze::MAZE_DOOR_IDS[0]);
    op_loc(driver, tile.0, tile.1, loc_id);
}

/// `oploc` Touch on the shrine (loc 3634) and wait to leave the square.
fn maze_send_touch<D: Driver>(st: &mut maze::MazeSolve, driver: &mut D, pass: u32) {
    op_loc(
        driver,
        maze::MAZE_SHRINE.0,
        maze::MAZE_SHRINE.1,
        maze::MAZE_SHRINE_LOC,
    );
    st.phase = maze::MazePhase::TouchWait;
    st.touch_pass = pass;
    st.wait_ticks = 0;
}
