use super::*;

/// Clear a closed barrier, or walk through an already-open passage.
pub(super) struct Clear {
    toward: Tile,
    cant_reach: bool,
    phase: ClearPhase,
}

/// How one [`Clear::advance`] ended.
pub(super) enum Cleared {
    Walking,
    Through,
    Unreachable,
    Skipped,
}

enum ClearPhase {
    Start,
    PassageWalk { walk: Box<Resilient> },
    DoorWalk { door: Tile, walk: Box<Resilient> },
    DoorOpen { door: Tile },
    DoorWait { door: Tile },
}

/// One phase's outcome: keep looping, or return the step's answer.
enum Flow {
    Again,
    Done(Option<bool>),
}

impl Clear {
    pub(super) fn new(toward: Tile, cant_reach: bool) -> Self {
        Self {
            toward,
            cant_reach,
            phase: ClearPhase::Start,
        }
    }

    /// Step the clear; `what` names the target in the unreachable log.
    pub(super) fn advance(
        &mut self,
        cx: &mut Cx<'_>,
        says: &mut VecDeque<String>,
        what: &str,
    ) -> Cleared {
        match self.step(cx, says) {
            None => Cleared::Walking,
            Some(true) => Cleared::Through,
            Some(false) if self.cant_reach => {
                says.push_back(unreachable_line(what, Some(self.toward)));
                Cleared::Unreachable
            }
            Some(false) => Cleared::Skipped,
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>, says: &mut VecDeque<String>) -> Option<bool> {
        loop {
            let phase = std::mem::replace(&mut self.phase, ClearPhase::Start);
            if let Flow::Done(out) = self.run_phase(phase, cx, says) {
                return out;
            }
        }
    }

    fn run_phase(
        &mut self,
        phase: ClearPhase,
        cx: &mut Cx<'_>,
        says: &mut VecDeque<String>,
    ) -> Flow {
        match phase {
            ClearPhase::Start => match self.find_door(cx) {
                Some(done) => Flow::Done(done),
                None => Flow::Again,
            },
            ClearPhase::PassageWalk { mut walk } => match step_walk(&mut walk, cx, says) {
                None => {
                    self.phase = ClearPhase::PassageWalk { walk };
                    Flow::Done(None)
                }
                done => Flow::Done(done),
            },
            ClearPhase::DoorWalk { door, walk } => self.door_walk_step(door, walk, cx, says),
            ClearPhase::DoorOpen { door } => self.open_door(door, cx, says),
            ClearPhase::DoorWait { door } => self.wait_door(door, cx),
        }
    }

    fn door_walk_step(
        &mut self,
        door: Tile,
        mut walk: Box<Resilient>,
        cx: &mut Cx<'_>,
        says: &mut VecDeque<String>,
    ) -> Flow {
        match step_walk(&mut walk, cx, says) {
            None => {
                self.phase = ClearPhase::DoorWalk { door, walk };
                Flow::Done(None)
            }
            Some(true) => {
                self.phase = ClearPhase::DoorOpen { door };
                Flow::Again
            }
            Some(false) => Flow::Done(Some(false)),
        }
    }

    fn open_door(&mut self, door: Tile, cx: &mut Cx<'_>, says: &mut VecDeque<String>) -> Flow {
        let Some(shut) = shut_at(door) else {
            return Flow::Done(Some(true));
        };
        if door_walk(&shut).is_some() {
            return Flow::Done(Some(false));
        }
        let Some(op) = op_starting(&shut, "open") else {
            return Flow::Done(Some(false));
        };
        says.push_back(format!(
            "reach: opening blocking '{}' at ({},{})",
            shut.name_or_empty(),
            door.x,
            door.z
        ));
        if !interact(&shut, &op, cx) {
            return Flow::Done(Some(false));
        }
        cx.clock().arm(DOOR_WAIT_MS);
        self.phase = ClearPhase::DoorWait { door };
        Flow::Done(None)
    }

    fn wait_door(&mut self, door: Tile, cx: &mut Cx<'_>) -> Flow {
        if shut_at(door).is_none() {
            return Flow::Done(Some(true));
        }
        if cx.clock().bound_reached() {
            return Flow::Done(Some(false));
        }
        self.phase = ClearPhase::DoorWait { door };
        Flow::Done(None)
    }

    /// The door-approach walk this clear has armed ([`Resilient::release`]).
    pub(super) fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            ClearPhase::DoorWalk { walk, .. } | ClearPhase::PassageWalk { walk } => walk.release(),
            _ => None,
        }
    }

    /// Frozen `openBlockingDoor` up to its walk. `Some` is the step's
    /// answer (no door: `Some(Some(false))`; walking: `Some(None)`); `None`
    /// goes straight on to the open click.
    fn find_door(&mut self, cx: &mut Cx<'_>) -> Option<Option<bool>> {
        let Some(here) = here() else {
            return Some(Some(false));
        };
        let toward = self.toward;
        let Some(door) = nearest(|loc| {
            openable_barrier(loc)
                && loc.distance <= 6
                && toward_dest(loc_tile(loc), here, toward)
                && door_approachable(loc)
        }) else {
            return self.passage_walk(here, toward, cx);
        };
        self.approach_door(door, cx)
    }

    /// No door to open: walk the open passage toward `toward`, or stop
    /// (`Some(Some(false))`) when no open leaf lies that way.
    fn passage_walk(&mut self, here: Tile, toward: Tile, cx: &mut Cx<'_>) -> Option<Option<bool>> {
        if nearest(|loc| {
            open_leaf(loc) && loc.distance <= 6 && toward_dest(loc_tile(loc), here, toward)
        })
        .is_none()
        {
            return Some(Some(false));
        }
        match door_ladder(toward.world(), 1, cx) {
            Ok(walk) => {
                self.phase = ClearPhase::PassageWalk {
                    walk: Box::new(walk),
                };
                Some(None)
            }
            Err(_) => Some(Some(false)),
        }
    }

    /// The shared capability's approach: its tile and radius, and no walk
    /// when the player already operates the door from where it stands.
    fn approach_door(&mut self, door: SceneRow, cx: &mut Cx<'_>) -> Option<Option<bool>> {
        let walk_goal = door_walk(&door);
        let door = loc_tile(&door);
        let Some((stand, radius)) = walk_goal else {
            self.phase = ClearPhase::DoorOpen { door };
            return None;
        };
        match door_ladder(stand, radius, cx) {
            Ok(walk) => {
                self.phase = ClearPhase::DoorWalk {
                    door,
                    walk: Box::new(walk),
                };
                Some(None)
            }
            Err(false) => Some(Some(false)),
            Err(true) => {
                self.phase = ClearPhase::DoorOpen { door };
                None
            }
        }
    }
}

fn door_ladder(goal: WorldTile, radius: i32, cx: &mut Cx<'_>) -> Result<Resilient, bool> {
    Resilient::new(goal, radius, DOOR_WALK_MS, Some(DOOR_WALK_ATTEMPTS), false).start(cx)
}

/// The shut barrier on `door`'s x/z (frozen compares x and z only).
fn shut_at(door: Tile) -> Option<SceneRow> {
    nearest(|loc| loc.x == door.x && loc.z == door.z && openable_barrier(loc))
}
