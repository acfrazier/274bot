use super::*;

/// The local player's world tile, only while the scene is built (`scene_state
/// == 2`), the same base + route head a snapshot reports.
pub(super) fn duel_scene_tile(c: &client::client::Client) -> Option<(i32, i32, i32)> {
    if !c.ingame || c.scene_state != 2 {
        return None;
    }
    c.local_player.as_ref().map(|lp| {
        (
            c.map_build_base_x + lp.route_x[0],
            c.map_build_base_z + lp.route_z[0],
            c.minusedlevel,
        )
    })
}

/// The installed duel fleet's zone-clearance record, for qualification rows.
pub(super) fn duel_gate_summary() -> Option<serde_json::Value> {
    let seeds = SEEDS.lock().expect("SEEDS mutex poisoned");
    let seed = seeds.as_ref()?.values().next()?;
    let duel = seed.lock().expect("seed mutex poisoned").duel.clone()?;
    Some(duel.gate.summary())
}

/// Step budget for a fleet's completed-duel watch, admit wait, and park
/// Repeat. Staging admits one pair at a time, so the first pair's park-Repeat
/// waits until every later pair has parked; the runner deadline is the real
/// bound.
pub(super) const DUEL_COMPLETED_DUEL_BUDGET_TICKS: u32 = 30_000;

/// Wall deadline for a serialized Duel Arena fleet. N=50 at ~90 s per staged
/// pair is longer than the ordinary 30-minute seed bound.
pub(super) const DUEL_FLEET_DEADLINE: Duration = Duration::from_secs(3600);

/// Al Kharid bank: outside the frozen `DUEL_ZONE`, so a waiting or fought slot
/// is not an `inDuelChallengeArea` candidate while another pair Starts.
pub(super) const DUEL_HOLD: WorldTile = WorldTile {
    x: 3269,
    z: 3167,
    level: 0,
};

/// Frozen `DUEL_CHALLENGE_ANCHOR` (3368, 3274): the lobby tile a pair Starts on.
pub(super) const DUEL_LOBBY: WorldTile = WorldTile {
    x: 3368,
    z: 3274,
    level: 0,
};

/// Frozen `DuelArenaLogic.ts` `DUEL_ZONE` as `(min_x, max_x, min_z, max_z)`,
/// level 0: the arena and its challenge lobby.
pub(super) const DUEL_ZONE: (i32, i32, i32, i32) = (3328, 3393, 3203, 3325);

/// Fewest steps from `(x, z)` onto any `DUEL_ZONE` tile (0 inside it): the
/// Chebyshev distance, ignoring level so the fence only gets stricter.
pub(super) const fn duel_zone_steps(x: i32, z: i32) -> i32 {
    let dx = if x < DUEL_ZONE.0 {
        DUEL_ZONE.0 - x
    } else if x > DUEL_ZONE.1 {
        x - DUEL_ZONE.1
    } else {
        0
    };
    let dz = if z < DUEL_ZONE.2 {
        DUEL_ZONE.2 - z
    } else if z > DUEL_ZONE.3 {
        z - DUEL_ZONE.3
    } else {
        0
    };
    if dx > dz {
        dx
    } else {
        dz
    }
}

/// 59: the hold is this many steps from the nearest challenge-area tile.
const DUEL_HOLD_TO_ZONE_STEPS: i32 = duel_zone_steps(DUEL_HOLD.x, DUEL_HOLD.z);

/// The zone clearance: the fewest steps from `DUEL_ZONE` at which a waiting or
/// parked slot may be seen while the fence is up. A fenced slot seen closer is
/// a named breach that refuses every further permit and fails the run.
///
/// Margin: a slot seen at the clearance is still 20 steps from the zone, at
/// least 10 game ticks from being a `challengeTargets()` candidate. The fence
/// bounds distance to the zone, not to the hold: a slot that lands far away is
/// no candidate and is re-teled by the Repeat.
pub(super) const DUEL_ZONE_CLEARANCE_STEPS: i32 = 20;

/// At least ten game ticks of running (two steps per tick) inside the fence.
const _: () = assert!(DUEL_ZONE_CLEARANCE_STEPS >= 2 * 10);
/// At least 30 steps of nominal correction excursion between hold and fence.
const _: () = assert!(DUEL_HOLD_TO_ZONE_STEPS - DUEL_ZONE_CLEARANCE_STEPS >= 30);

/// Why a duel fleet failed: the first fenced slot seen inside the zone
/// clearance, or a slot whose client thread stopped reporting while fenced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DuelFleetFailure {
    pub(super) slot: usize,
    pub(super) message: String,
}

/// Outcome of [`DuelPairGate::poll_start`] for a slot on its Start step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StartPermit {
    /// Start now: every slot outside this pair reported a clear position
    /// after this request, under the same lock.
    Granted,
    /// Not yet: a slot has not reported since the request, or an earlier
    /// request is ahead in the queue.
    Wait,
    /// Never: the fleet has failed.
    Refused(DuelFleetFailure),
}

/// The zone-clearance fence's lifecycle: it comes down only after the last pair
/// has parked and every slot has reported clear since. A slot that entered the
/// zone earlier breaches on its late report instead of being released.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DuelFence {
    Up,
    /// The last pair parked at this epoch.
    Lowering {
        since: u64,
    },
    /// Staging is over; parked slots are released to the lobby.
    Down,
}

/// One slot's standing with the admission owner.
#[derive(Default)]
struct DuelSlotState {
    holding: bool,
    parked: bool,
    /// Latest in-scene position report: `(epoch, steps to DUEL_ZONE)`.
    report: Option<(u64, i32)>,
}

/// One queued Start request: the slot and the epoch it was made at.
struct DuelStartRequest {
    slot: usize,
    epoch: u64,
}

/// Everything [`DuelPairGate`] decides on, behind its one lock. `epoch` is the
/// lock-order clock: every report and Start request takes the next value, so
/// "reported after the request" is a comparison under the same lock.
struct DuelAdmission {
    epoch: u64,
    slots: Vec<DuelSlotState>,
    admitted_pair: usize,
    /// Start requests in arrival order (owner token = slot); only the head
    /// may be granted.
    starts: VecDeque<DuelStartRequest>,
    fence: DuelFence,
    failure: Option<DuelFleetFailure>,
    granted: usize,
    /// Fewest zone steps at which a fenced slot was seen.
    closest_fenced_zone_steps: Option<i32>,
    /// Largest hold distance at which a fenced slot was seen.
    farthest_fenced_hold_distance: i32,
}

impl DuelAdmission {
    fn next_epoch(&mut self) -> u64 {
        self.epoch += 1;
        self.epoch
    }

    fn all_holding(&self) -> bool {
        self.slots.iter().all(|slot| slot.holding)
    }

    /// A slot must stay outside the zone clearance once it has reached the
    /// hold, except the admitted pair on its way to or from its duel. A parked
    /// member of that pair is fenced too, and so is every slot after the last
    /// pair has parked.
    fn fenced(&self, slot: usize) -> bool {
        let state = &self.slots[slot];
        state.holding
            && self.fence != DuelFence::Down
            && (slot / 2 != self.admitted_pair || state.parked)
    }

    /// `slot`'s latest report is clear of the zone and newer than `epoch`.
    fn clear_since(&self, slot: usize, epoch: u64) -> bool {
        self.slots[slot]
            .report
            .is_some_and(|(at, steps)| at > epoch && steps >= DUEL_ZONE_CLEARANCE_STEPS)
    }

    /// Record the fleet's first failure; later ones keep the first.
    fn fail(&mut self, slot: usize, message: String) -> DuelFleetFailure {
        self.failure
            .get_or_insert(DuelFleetFailure { slot, message })
            .clone()
    }

    fn lower_once_reported(&mut self) {
        if let DuelFence::Lowering { since } = self.fence {
            if self.failure.is_none()
                && (0..self.slots.len()).all(|slot| self.clear_since(slot, since))
            {
                self.fence = DuelFence::Down;
            }
        }
    }

    /// Slots outside the head request's pair that have not reported clear
    /// since it was made; for the summary record only.
    fn unreported_for(&self, request: &DuelStartRequest) -> Vec<usize> {
        (0..self.slots.len())
            .filter(|&other| self.unreported(other, request))
            .collect()
    }

    fn has_unreported(&self, request: &DuelStartRequest) -> bool {
        (0..self.slots.len()).any(|other| self.unreported(other, request))
    }

    fn unreported(&self, other: usize, request: &DuelStartRequest) -> bool {
        other / 2 != request.slot / 2 && !self.clear_since(other, request.epoch)
    }
}

/// Shared pair-admission owner for one duel fleet: one mutex, owner tokens, a
/// request FIFO, a grant and a retirement guard. Mint order is pairing: slots
/// `(2i, 2i+1)` are pair `i`.
///
/// The frozen card challenges every named, out-of-combat player in the lobby
/// (`DuelArena.ts`), so starting every slot at once can drop `opponent` to null
/// inside a fight pen. Every position report, admission, Start decision,
/// breach and fence transition happens under the one lock, so no decision reads
/// a half-updated fleet. A pair leaves the hold only after the previous pair
/// has parked; a grant needs every slot outside the pair to have reported clear
/// with an epoch newer than the request. A fenced slot seen inside the
/// clearance is a breach, after which no permit is granted and the run fails.
///
/// Residual: a grant proves the others were clear at a moment after the
/// request, not when the started card evaluates `challengeTargets()`; a slot
/// that walks in needs 10 game ticks and is reported on the way.
pub(super) struct DuelPairGate {
    n: usize,
    state: parking_lot::Mutex<DuelAdmission>,
}

impl DuelPairGate {
    pub(super) fn new(n: usize) -> Arc<Self> {
        Arc::new(Self {
            n,
            state: parking_lot::Mutex::new(DuelAdmission {
                epoch: 0,
                slots: (0..n).map(|_| DuelSlotState::default()).collect(),
                admitted_pair: 0,
                starts: VecDeque::new(),
                fence: DuelFence::Up,
                failure: None,
                granted: 0,
                closest_fenced_zone_steps: None,
                farthest_fenced_hold_distance: 0,
            }),
        })
    }

    pub(super) fn mark_holding(&self, slot: usize) {
        self.state.lock().slots[slot].holding = true;
    }

    /// `slot`'s pair may leave the hold for the lobby: every slot has reached
    /// it, the pair is admitted, staging is not over and the fleet has not
    /// failed. Its Start still needs a permit from [`Self::poll_start`].
    pub(super) fn admitted(&self, slot: usize) -> bool {
        let state = self.state.lock();
        state.failure.is_none()
            && state.fence == DuelFence::Up
            && state.admitted_pair == slot / 2
            && state.all_holding()
    }

    /// Enter `slot`'s Start request once (taking its epoch now) and grant it
    /// when it is the queue head and every slot outside its pair has reported
    /// clear since.
    pub(super) fn poll_start(&self, slot: usize) -> StartPermit {
        let mut state = self.state.lock();
        if let Some(failure) = &state.failure {
            return StartPermit::Refused(failure.clone());
        }
        let pair = slot / 2;
        if state.fence != DuelFence::Up || state.admitted_pair != pair || !state.all_holding() {
            let message = format!(
                "duel fleet: refusing to Start slot {slot}: its pair {pair} is not the admitted \
                 pair (admitted pair {}, fence {:?}), so no further pair may Start",
                state.admitted_pair, state.fence
            );
            return StartPermit::Refused(state.fail(slot, message));
        }
        if !state.starts.iter().any(|request| request.slot == slot) {
            let epoch = state.next_epoch();
            state.starts.push_back(DuelStartRequest { slot, epoch });
        }
        let head = state.starts.front().expect("a request was just queued");
        if head.slot != slot || state.has_unreported(head) {
            return StartPermit::Wait;
        }
        state.starts.pop_front();
        state.granted += 1;
        StartPermit::Granted
    }

    /// `slot` is at the hold after its duel. Both members parked admits the
    /// next pair; the last pair parked starts lowering the fence.
    pub(super) fn mark_parked(&self, slot: usize) {
        let mut state = self.state.lock();
        if std::mem::replace(&mut state.slots[slot].parked, true) {
            return;
        }
        let pair = slot / 2;
        if state.admitted_pair == pair
            && state.slots[2 * pair].parked
            && state.slots[2 * pair + 1].parked
        {
            state.admitted_pair += 1;
            if 2 * state.admitted_pair == self.n {
                let since = state.next_epoch();
                state.fence = DuelFence::Lowering { since };
            }
        }
    }

    /// Staging is over: parked slots may go to the lobby for observation.
    pub(super) fn released(&self) -> bool {
        self.state.lock().fence == DuelFence::Down
    }

    /// One in-scene observation of `slot`'s own tile, from its own thread.
    pub(super) fn observe(&self, slot: usize, (x, z, level): (i32, i32, i32)) {
        let mut state = self.state.lock();
        let epoch = state.next_epoch();
        let steps = duel_zone_steps(x, z);
        state.slots[slot].report = Some((epoch, steps));
        if state.fenced(slot) {
            state.closest_fenced_zone_steps = Some(
                state
                    .closest_fenced_zone_steps
                    .map_or(steps, |closest| closest.min(steps)),
            );
            let from_hold = (x - DUEL_HOLD.x).abs().max((z - DUEL_HOLD.z).abs());
            state.farthest_fenced_hold_distance =
                state.farthest_fenced_hold_distance.max(from_hold);
            if steps < DUEL_ZONE_CLEARANCE_STEPS {
                let stage = if 2 * state.admitted_pair < self.n {
                    format!("while pair {} was admitted", state.admitted_pair)
                } else {
                    "after the last pair parked, before the fence came down".to_string()
                };
                state.fail(
                    slot,
                    format!(
                        "duel fleet clearance breach: slot {slot} was seen at ({x}, {z}, level \
                         {level}), {steps} steps from the challenge area (clearance \
                         {DUEL_ZONE_CLEARANCE_STEPS}), {stage}; its keep-at-hold tele did not \
                         hold it, so no further pair may Start"
                    ),
                );
            }
        }
        state.lower_once_reported();
    }

    /// `slot`'s client thread has exited: it can no longer report, so while
    /// the fence is up the fleet fails instead of waiting on it.
    pub(super) fn retire(&self, slot: usize) {
        let mut state = self.state.lock();
        state.starts.retain(|request| request.slot != slot);
        if state.fence != DuelFence::Down {
            state.fail(
                slot,
                format!(
                    "duel fleet: slot {slot}'s client thread exited while the zone-clearance \
                     fence was up, so its position can no longer be reported; no further pair \
                     may Start"
                ),
            );
        }
    }

    pub(super) fn failure(&self) -> Option<DuelFleetFailure> {
        self.state.lock().failure.clone()
    }

    fn summary(&self) -> serde_json::Value {
        let state = self.state.lock();
        let pending_start = state.starts.front().map(|request| {
            serde_json::json!({
                "slot": request.slot,
                "awaiting_clear_reports_from": state.unreported_for(request),
            })
        });
        serde_json::json!({
            "zone_clearance_steps": DUEL_ZONE_CLEARANCE_STEPS,
            "hold_to_zone_steps": DUEL_HOLD_TO_ZONE_STEPS,
            "closest_fenced_zone_steps": state.closest_fenced_zone_steps,
            "farthest_fenced_hold_distance": state.farthest_fenced_hold_distance,
            "fence": match state.fence {
                DuelFence::Up => "up",
                DuelFence::Lowering { .. } => "lowering",
                DuelFence::Down => "down",
            },
            "start_permits_granted": state.granted,
            "pending_start": pending_start,
            "failure": state.failure.as_ref().map(|failure| failure.message.as_str()),
        })
    }
}

/// Slot-worker guard: every return and unwind retires the slot's place with the
/// duel admission owner, so a slot that can no longer report fails the fleet
/// instead of stalling a permit.
pub(crate) struct DuelReportRetirement<'a> {
    pub(crate) name: &'a str,
}

impl Drop for DuelReportRetirement<'_> {
    fn drop(&mut self) {
        let seed = SEEDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|seeds| seeds.get(self.name).cloned());
        let Some(seed) = seed else {
            return;
        };
        let duel = seed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .duel
            .clone();
        if let Some(duel) = duel {
            duel.gate.retire(duel.slot);
        }
    }
}

fn duel_near(snap: &api::snapshot::GameSnapshot, dest: WorldTile, radius: i32) -> bool {
    snap.tile().is_some_and(|(x, z, level)| {
        level == dest.level && (x - dest.x).abs().max((z - dest.z).abs()) <= radius
    })
}

fn duel_tele_step(name: &'static str, dest: WorldTile, budget_ticks: u32) -> scenario::Step {
    scenario::Step {
        name,
        kind: scenario::StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, &tele_args(dest.level, dest.x, dest.z));
                true
            }),
        },
        wait: scenario::Wait {
            arm: scenario::Proof::ArrivedNear {
                x: dest.x,
                z: dest.z,
                level: dest.level,
                radius: 8,
            },
            budget_ticks,
        },
    }
}

/// The Duel Arena card duels other players, so a fleet pairs among itself:
/// `n` slots make `n / 2` fights, and each slot must finish a duel after Start,
/// seen as a fight-pen visit followed by a return to the lobby.
///
/// Staging (for every even N): hold every slot outside the lobby, admit one
/// mint-order pair at a time, Start each member only on a permit granted once
/// every other slot has freshly reported clear, park a finished pair at the
/// hold, and admit the next pair only after both members arrive. A Repeat
/// re-teles a parked slot the card walks away; the gate's zone-clearance fence
/// fails the run if that correction does not hold (see [`DuelPairGate`]).
pub(super) fn qualify_duel_arena_fleet(
    scenario: &mut scenario::Scenario,
    n: usize,
    slot: usize,
    gate: Option<&Arc<DuelPairGate>>,
) -> Result<(), String> {
    if scenario.name != "duel_arena" {
        return Ok(());
    }
    let gate = checked_duel_gate(n, slot, gate)?;
    let start = scenario
        .steps
        .iter()
        .position(|step| matches!(step.kind, scenario::StepKind::StartScript))
        .ok_or("duel fleet qualification is missing StartScript")?;
    stage_admission(scenario, start, slot, Arc::clone(gate));
    stage_completion(scenario, start + 3, slot, Arc::clone(gate));
    Ok(())
}

/// The pair gate a duel fleet slot must share, after the fleet shape checks.
fn checked_duel_gate(
    n: usize,
    slot: usize,
    gate: Option<&Arc<DuelPairGate>>,
) -> Result<&Arc<DuelPairGate>, String> {
    if n < 2 || !n.is_multiple_of(2) {
        return Err(format!(
            "the duel_arena benchmark pairs its slots and needs an even fleet, got N={n}"
        ));
    }
    if slot >= n {
        return Err(format!(
            "duel fleet slot {slot} is outside the even fleet N={n}"
        ));
    }
    let Some(gate) = gate else {
        return Err("duel fleet staging needs a shared pair gate".into());
    };
    if gate.n != n {
        return Err(format!(
            "duel fleet gate N={} does not match fleet N={n}",
            gate.n
        ));
    }
    Ok(gate)
}

/// Hold this slot until its pair is admitted, then tele the pair into the
/// challenge area for Start.
fn stage_admission(
    scenario: &mut scenario::Scenario,
    start: usize,
    slot: usize,
    hold_gate: Arc<DuelPairGate>,
) {
    scenario.steps.insert(
        start,
        duel_tele_step(
            "hold this slot outside the challenge area until its pair is admitted",
            DUEL_HOLD,
            200,
        ),
    );
    scenario.steps.insert(
        start + 1,
        scenario::Step {
            name: "wait until this pair is admitted to the challenge area",
            kind: scenario::StepKind::Await {
                evidence: "duel_pair_admitted_to_empty_lobby",
                ready: Box::new(move |_| {
                    hold_gate.mark_holding(slot);
                    hold_gate.admitted(slot)
                }),
                summary: None,
            },
            wait: scenario::Wait {
                arm: scenario::Proof::Stat { id: 16, min: 0 },
                budget_ticks: DUEL_COMPLETED_DUEL_BUDGET_TICKS,
            },
        },
    );
    scenario.steps.insert(
        start + 2,
        duel_tele_step(
            "tele this pair into the challenge area for Start",
            DUEL_LOBBY,
            200,
        ),
    );
}

/// After the Start, let the pair fight, then park this slot out of the lobby
/// until every pair has fought.
fn stage_completion(
    scenario: &mut scenario::Scenario,
    start: usize,
    slot: usize,
    park_gate: Arc<DuelPairGate>,
) {
    debug_assert!(matches!(
        scenario.steps[start].kind,
        scenario::StepKind::StartScript
    ));
    scenario.steps.insert(
        start + 1,
        scenario::duel_arena_completed_duel_step(DUEL_COMPLETED_DUEL_BUDGET_TICKS),
    );
    // ArrivedNear lobby would hold on the completed-duel snapshot, so tele to
    // the hold first, then Repeat to re-tele a slot the frozen card walks
    // away. The correction is unacknowledged; the zone-clearance fence is the
    // guarantee.
    scenario.steps.insert(
        start + 2,
        duel_tele_step(
            "park this slot outside the challenge area after its duel",
            DUEL_HOLD,
            200,
        ),
    );
    scenario.steps.insert(
        start + 3,
        scenario::Step {
            name: "keep this slot out of the lobby until every pair has fought",
            kind: scenario::StepKind::Repeat {
                send: Box::new(move |c, snap| {
                    if park_gate.released() {
                        if !duel_near(snap, DUEL_LOBBY, 8) {
                            cheat(c, &tele_args(DUEL_LOBBY.level, DUEL_LOBBY.x, DUEL_LOBBY.z));
                        }
                    } else if duel_near(snap, DUEL_HOLD, 8) {
                        park_gate.mark_parked(slot);
                    } else {
                        cheat(c, &tele_args(DUEL_HOLD.level, DUEL_HOLD.x, DUEL_HOLD.z));
                    }
                    true
                }),
            },
            wait: scenario::Wait {
                arm: scenario::Proof::ArrivedNear {
                    x: DUEL_LOBBY.x,
                    z: DUEL_LOBBY.z,
                    level: DUEL_LOBBY.level,
                    radius: 8,
                },
                budget_ticks: DUEL_COMPLETED_DUEL_BUDGET_TICKS,
            },
        },
    );
}
