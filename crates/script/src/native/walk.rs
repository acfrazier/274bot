//! Native adapter for the shared walk correlation and arrival core.
use super::walk_wait::{HostOutcome, Observation, WalkKey, WalkSlot};
use super::{
    ActionContext, ActionError, HoldResume, NativeMachine, PrereqAllow, WalkEnd, WalkReceipt,
    WalkRequest,
};
use api::selected::QuestGate;
use api::snapshot::SnapshotView;
use nav_planner::contract::ArrivalKind;
use nav_planner::contract::{WalkDestination, WALK_DESTINATIONS};
use std::num::NonZeroU64;
use std::sync::Arc;
use std::task::Poll;

#[cfg(test)]
mod anchor_policy_tests {
    use super::*;

    #[test]
    fn gather_anchor_predicates_keep_frozen_thresholds() {
        assert!(!should_walk_home_to_gather_anchor(None, None));
        assert!(!should_walk_home_to_gather_anchor(Some(f64::NAN), None));
        assert!(!should_walk_home_to_gather_anchor(Some(8.0), None));
        assert!(should_walk_home_to_gather_anchor(Some(8.01), None));
        assert!(!should_walk_home_to_gather_anchor(Some(0.0), Some(-3.0)));
        assert!(should_walk_home_to_gather_anchor(Some(12.0), Some(11.9)));
        assert!(should_walk_home_to_gather_anchor(
            Some(12.0),
            Some(f64::INFINITY)
        ));

        assert!(!should_soft_home_from_gather_miss(None, None));
        assert!(!should_soft_home_from_gather_miss(Some(28.0), None));
        assert!(should_soft_home_from_gather_miss(Some(28.01), None));
        assert!(!should_soft_home_from_gather_miss(Some(20.0), Some(12.0)));
        assert!(should_soft_home_from_gather_miss(Some(22.01), Some(22.9)));
        assert!(!should_soft_home_from_gather_miss(Some(28.0), Some(40.0)));
        assert!(!should_soft_home_from_gather_miss(
            Some(28.0),
            Some(f64::NAN)
        ));
    }
}

/// Whether gathering should walk home after a bank or a missing target.
pub fn should_walk_home_to_gather_anchor(
    distance: Option<f64>,
    arrive_radius: Option<f64>,
) -> bool {
    let Some(distance) = distance.filter(|value| value.is_finite()) else {
        return false;
    };
    let radius = arrive_radius
        .filter(|value| value.is_finite())
        .map_or(8.0, f64::floor)
        .max(0.0);
    distance > radius
}

/// Whether a gather miss is far enough from camp to use the soft return.
pub fn should_soft_home_from_gather_miss(distance: Option<f64>, leash: Option<f64>) -> bool {
    let Some(distance) = distance.filter(|value| value.is_finite()) else {
        return false;
    };
    let leash = leash
        .filter(|value| value.is_finite())
        .unwrap_or(crate::gather_locations::DEFAULT_CAMP_RADIUS)
        .floor()
        .max(2.0);
    let threshold = 20.0_f64.max(leash.min(28.0));
    distance > threshold
}

/// Whether the tile belongs to the contract Rune Essence mine square.
pub const fn in_ess_mine(x: i32, z: i32) -> bool {
    x >> 6 == 45 && z >> 6 == 75
}

/// The selected named walk destinations in their user-visible order.
pub fn walk_destinations() -> &'static [WalkDestination] {
    WALK_DESTINATIONS
}

/// Resolve a trimmed, case-insensitive destination name.
pub fn resolve_destination(name: &str) -> Option<&'static WalkDestination> {
    let key = name.trim();
    WALK_DESTINATIONS
        .iter()
        .find(|destination| destination.name.eq_ignore_ascii_case(key))
}

/// Observed ticks that a walk request may wait for the host to take it, plan
/// its route and start following it, before the follower's first progress
/// replaces this ([`ActionContext::walk_progress`]). Measured: six native
/// walks of the `nav_arrival_live_tests` cells on Engine A (Varrock to Port
/// Sarim, yew grove, tower top and basement, Lumbridge door, Gnome maze) all
/// had their route followed one observed tick after the request
/// (`N6-1123/plan-wait/*/cell.log`, `native-walk-request` and
/// `native-walk-allowance` lines of the earlier build; maximum 1 tick). The margin is 60 ticks,
/// one hop clock of the route follower's default budget
/// (`nav-executor/src/traveller.rs:550`), for planning that is cooperative
/// host work with no tick bound (`nav_planner::router::NODE_BUDGET` counts
/// places). The measured set is small, so the margin is a policy.
pub const WALK_PLAN_WAIT_TICKS: u32 = 1 + 60;

/// No progress has been read yet. The ledger numbers its posts from 0 and
/// wraps before it reaches this value.
const NO_POST: u32 = u32::MAX;

/// The `detail` of the receipt that ends a walk at its deadline.
const DEADLINE_DETAIL: &str =
    "walk receipt deadline expired before the host reported a terminal result";

/// Whether this receipt is the one that [`Walk`] makes when it reaches its
/// deadline, not one that the host reported.
pub fn is_deadline_receipt(receipt: &WalkReceipt) -> bool {
    receipt.end == WalkEnd::Failed && receipt.detail.as_deref() == Some(DEADLINE_DETAIL)
}
/// Login's `initalltabs` opens the quest tab and calls `update_questlist`.
/// Give unresolved gates one later tick for quest-list colour updates to
/// reach the snapshot before reporting missing evidence.
const QUEST_LIST_STATUS_WAIT_TICKS: u64 = 1;

/// Clockwise adjacent tiles from east, stably ranked farthest from `away`.
pub fn step_off_candidates(from: api::WorldTile, away: (i32, i32)) -> [api::WorldTile; 8] {
    const COMPASS: [(i32, i32); 8] = [
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
    ];
    let mut candidates = COMPASS.map(|(dx, dz)| api::WorldTile {
        x: from.x + dx,
        z: from.z + dz,
        level: from.level,
    });
    let distance = |tile: api::WorldTile| tile.x.abs_diff(away.0).max(tile.z.abs_diff(away.1));
    for index in 1..candidates.len() {
        let candidate = candidates[index];
        let score = distance(candidate);
        let mut at = index;
        while at > 0 && distance(candidates[at - 1]) < score {
            candidates.swap(at - 1, at);
            at -= 1;
        }
    }
    candidates
}

pub struct Walk {
    // Retain only fields missing from the correlation core, which already
    // owns the target, radius and request ID ([`WalkSlot::request`]).
    replay: Box<WalkReplay>,
    quest_list_wait_since: Option<u64>,
    quest_list_retry_used: bool,
    /// The [`ActionContext::eligible_ticks`] count at which the walk ends: a
    /// progress watchdog. The route follower ends its own follow within
    /// `clock + 1` observed ticks of starting an enforced clock, so the
    /// deadline is the eligible count at the follower's last progress post
    /// plus the longest clock in force plus one, and each new post moves it.
    /// Before the first post it is [`WALK_PLAN_WAIT_TICKS`] from the request.
    /// A guardian hold, a pause, a not-ready frame and a Blocked interval are
    /// not eligible ticks, and a walk that is polled rarely reads the same
    /// count as one polled every tick. It never reads a clock (`AGENTS.md`
    /// content-timed waits).
    deadline: u64,
    /// The progress post that `deadline` was last set from, or [`NO_POST`].
    progress_seq: u32,
    wait: WalkSlot,
}

/// What the walk needs besides the correlation core's target, radius and
/// request ID: the loc identity, arrival mode, candidate goals and required
/// evidence it reads, and the rest of the request, to send it again if the
/// host drops it unsent in a guardian hold ([`NativeMachine::after_hold`]).
/// Boxed: one allocation per live walk, which a resend reuses.
struct WalkReplay {
    required_after: api::quest_progress::EvidenceStamp,
    loc_id: Option<i32>,
    arrival: ArrivalKind,
    candidate_goals: Option<super::WalkGoals>,
    options: super::WalkOptions,
    coin_reserve: i32,
    evidence: Option<Arc<dyn api::quest_progress::EvidenceProvider>>,
    cross: Box<[Arc<str>]>,
    avoid: Box<[Arc<str>]>,
    protect: bool,
    food_guard: bool,
    cure_guard: bool,
    allow: super::WalkAllow,
    dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
}

impl WalkReplay {
    /// Keep everything of `request` but its target and radius.
    fn of(request: &WalkRequest, coin_reserve: i32) -> Box<Self> {
        Box::new(Self {
            required_after: request.required_after,
            loc_id: request.loc_id,
            arrival: request.arrival,
            candidate_goals: request.candidate_goals.clone(),
            options: request.options,
            coin_reserve,
            evidence: request.evidence.clone(),
            cross: request.cross.clone(),
            avoid: request.avoid.clone(),
            protect: request.protect,
            food_guard: request.food_guard,
            cure_guard: request.cure_guard,
            allow: request.allow,
            dialogue_prefer: request.dialogue_prefer.clone(),
        })
    }

    /// The request again, to the correlation core's target and radius.
    fn request(
        &self,
        key: WalkKey,
        required_after: api::quest_progress::EvidenceStamp,
    ) -> WalkRequest {
        WalkRequest {
            target: key.tile,
            radius: u16::try_from(key.radius).expect("walk radius originated as u16"),
            loc_id: self.loc_id,
            arrival: self.arrival,
            required_after,
            candidate_goals: self.candidate_goals.clone(),
            options: self.options,
            evidence: self.evidence.clone(),
            cross: self.cross.clone(),
            avoid: self.avoid.clone(),
            protect: self.protect,
            food_guard: self.food_guard,
            cure_guard: self.cure_guard,
            allow: self.allow,
            dialogue_prefer: self.dialogue_prefer.clone(),
        }
    }
}

fn walk_key(request: &WalkRequest) -> WalkKey {
    WalkKey {
        tile: request.target,
        radius: i32::from(request.radius),
        allow_teleports: request.options.allow_teleports.explicit(),
    }
}

struct Frame<'a> {
    snapshot: SnapshotView<'a>,
    outcome: HostOutcome,
    loc_id: Option<i32>,
    arrival: ArrivalKind,
    candidate_goals: bool,
    goal: Option<api::WorldTile>,
}

fn quest_list_status_observed(
    gates: &[QuestGate],
    quests: Option<&api::quest_facts::QuestCatalog>,
    snapshot: SnapshotView<'_>,
) -> bool {
    let mut has_complete_gate = false;
    for gate in gates {
        if let QuestGate::Complete(quest) = gate {
            has_complete_gate = true;
            if !quests
                .and_then(|quests| {
                    api::quest_progress::quest_list_status(quests, &quest.0, snapshot)
                })
                .is_some_and(|status| status.value != api::snapshot::QuestListStatus::Unknown)
            {
                return false;
            }
        }
    }
    if has_complete_gate {
        return true;
    }
    snapshot.quest_statuses().is_some_and(|rows| {
        rows.value
            .iter()
            .any(|row| row.status() != api::snapshot::QuestListStatus::Unknown)
    })
}

impl Observation for Frame<'_> {
    fn outcome(&self) -> HostOutcome {
        self.outcome
    }

    fn cancelled(&self) -> bool {
        false // The action owner fence rejects revoked polls before entry.
    }

    fn arrived(&self, key: WalkKey) -> bool {
        let key = if self.candidate_goals {
            let Some(tile) = self.goal else {
                return false;
            };
            WalkKey {
                tile,
                radius: 0,
                ..key
            }
        } else {
            key
        };
        let Some(player) = self.snapshot.local_player() else {
            return false;
        };
        // Arrival is a server-coordinate fact, not render interpolation.
        let here = player.value.player.network;
        match (self.arrival, self.loc_id) {
            (ArrivalKind::Area, None) => {
                api::query::arrived_in_area(here, key.tile, key.radius, |tile| {
                    self.snapshot
                        .reach()
                        .is_some_and(|reach| reach.value.walkable(tile))
                })
            }
            (ArrivalKind::Area, Some(_)) => false,
            (ArrivalKind::Reach, Some(id)) => self
                .snapshot
                .walk_loc_arrived(here, key.tile, key.radius, id),
            (ArrivalKind::Reach, None) => self.snapshot.walk_arrived(here, key.tile, key.radius),
        }
    }
    fn moving(&self) -> Option<bool> {
        self.snapshot
            .local_player()
            .map(|player| player.value.player.actor.moving)
    }
}
fn deadline_failure_receipt(
    request_id: u64,
    evidence: api::quest_progress::EvidenceStamp,
) -> WalkReceipt {
    WalkReceipt {
        goal: None,
        request_id,
        evidence,
        end: WalkEnd::Failed,
        blocked: None,
        detail: Some(std::sync::Arc::from(DEADLINE_DETAIL)),
        refusal: None,
        assessment: None,
        escape: None,
        prereq_allow: None,
    }
}

impl Walk {
    /// A new host request replaces the old one: its route is not planned yet,
    /// so the walk waits [`WALK_PLAN_WAIT_TICKS`] for the follower's first
    /// progress, which then replaces this deadline.
    fn await_plan(&mut self, cx: &ActionContext<'_>) {
        self.deadline = cx
            .eligible_ticks()
            .saturating_add(u64::from(WALK_PLAN_WAIT_TICKS));
    }

    /// The current host walk request. Dropping the machine does not revoke
    /// the host follow, so an owner that abandons it passes this ID to
    /// [`ActionContext::cancel_request`] before it cancels the machine.
    pub(crate) fn request_id(&self) -> u64 {
        self.wait
            .request()
            .expect("walk correlation remains active")
            .0
    }

    /// Read the effective grants from this walk's fresh terminal receipt.
    pub(crate) fn prereq_allow(&self, cx: &ActionContext<'_>) -> Option<PrereqAllow> {
        cx.walk_receipt(self.request_id())
            .filter(|receipt| receipt.evidence.meets(self.replay.required_after))
            .and_then(|receipt| receipt.prereq_allow)
    }

    fn replan_after_quest_list_wait(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Result<(), ActionError> {
        let required_after = cx.evidence();
        let (_, key) = self
            .wait
            .request()
            .expect("walk correlation remains active");
        let request_id = cx.walk_reserving_coins(
            self.replay.request(key, required_after),
            self.replay.coin_reserve,
        )?;
        self.replay.required_after = required_after;
        self.quest_list_wait_since = None;
        self.quest_list_retry_used = true;
        self.await_plan(cx);
        self.wait.begin(
            NonZeroU64::new(request_id).expect("host request is nonzero"),
            key,
            HostOutcome::empty(),
        );
        Ok(())
    }

    pub(crate) fn begin_reserving_coins(
        request: WalkRequest,
        coin_reserve: i32,
        cx: &mut ActionContext<'_>,
    ) -> Result<Self, ActionError> {
        let key = walk_key(&request);
        let replay = WalkReplay::of(&request, coin_reserve);
        let request_id = cx.walk_reserving_coins(request, coin_reserve)?;
        let mut wait = WalkSlot::new();
        wait.begin(
            NonZeroU64::new(request_id).expect("host request is nonzero"),
            key,
            HostOutcome::empty(),
        );
        Ok(Self {
            replay,
            quest_list_wait_since: None,
            quest_list_retry_used: false,
            deadline: cx
                .eligible_ticks()
                .saturating_add(u64::from(WALK_PLAN_WAIT_TICKS)),
            progress_seq: NO_POST,
            wait,
        })
    }
}

impl NativeMachine for Walk {
    type Args = WalkRequest;
    type Output = WalkReceipt;

    fn begin(request: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Self::begin_reserving_coins(request, 0, cx)
    }

    const RESUMES_AFTER_HOLD: bool = true;

    /// The host follows an armed walk through a guardian hold: it freezes the
    /// route and carries on from where the player stands afterwards. Only a
    /// walk the host dropped unsent in the hold has no follow and no receipt
    /// to come, so this sends that one again, once, unless the player already
    /// stands at its goal.
    fn after_hold(&mut self, cx: &mut ActionContext<'_>) -> Result<HoldResume, ActionError> {
        let (request_id, key) = self
            .wait
            .request()
            .expect("walk correlation remains active");
        if cx.walk_receipt(request_id).is_some() {
            return Ok(HoldResume::Kept("the walk already has its receipt"));
        }
        if !cx.walk_unsent(request_id) {
            return Ok(HoldResume::Kept(
                "the host armed the walk and still follows it",
            ));
        }
        let frame = Frame {
            snapshot: cx.snapshot(),
            outcome: HostOutcome::empty(),
            loc_id: self.replay.loc_id,
            arrival: self.replay.arrival,
            candidate_goals: self.replay.candidate_goals.is_some(),
            goal: None,
        };
        if !frame.candidate_goals && frame.arrived(key) {
            return Ok(HoldResume::Kept("the player already stands at the goal"));
        }
        let request_id = cx.walk_reserving_coins(
            self.replay.request(key, self.replay.required_after),
            self.replay.coin_reserve,
        )?;
        self.await_plan(cx);
        self.wait.begin(
            NonZeroU64::new(request_id).expect("host request is nonzero"),
            key,
            HostOutcome::empty(),
        );
        Ok(HoldResume::Reissued("walk request"))
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        let (request_id, key) = self
            .wait
            .request()
            .expect("walk correlation remains active");
        if let Some(receipt) = cx
            .walk_receipt(request_id)
            .filter(|receipt| receipt.end == WalkEnd::UserInput)
        {
            return Poll::Ready(Ok(receipt.clone()));
        }
        // Each start of an enforced clock in the follower is a progress post
        // with the eligible count of the post itself, so a late read of the
        // post does not stretch the deadline.
        if let Some((seq, baseline, clock)) = cx.walk_progress(request_id) {
            if self.progress_seq != seq {
                self.progress_seq = seq;
                self.deadline = baseline.saturating_add(u64::from(clock)).saturating_add(1);
            }
        }
        let expired = cx.eligible_ticks() >= self.deadline;
        if !cx.evidence().meets(self.replay.required_after) {
            if expired {
                cx.cancel_request(request_id);
                return Poll::Ready(Ok(deadline_failure_receipt(request_id, cx.evidence())));
            }
            return Poll::Pending;
        }

        let needs_quest_evidence = cx.walk_receipt(request_id).is_some_and(|receipt| {
            receipt.evidence.meets(self.replay.required_after)
                && matches!(&receipt.end, WalkEnd::NeedsEvidence(_))
        });
        if needs_quest_evidence {
            if expired {
                cx.cancel_request(request_id);
                return Poll::Ready(Ok(deadline_failure_receipt(request_id, cx.evidence())));
            }
            let receipt = cx
                .walk_receipt(request_id)
                .expect("quest-evidence receipt remains correlated")
                .clone();
            if self.quest_list_retry_used {
                let mut refused = receipt;
                refused.detail = Some(Arc::from(
                    "fresh route still needs quest evidence after one quest-list-triggered retry",
                ));
                return Poll::Ready(Ok(refused));
            }
            let WalkEnd::NeedsEvidence(gates) = &receipt.end else {
                unreachable!("quest-evidence receipt was checked above");
            };
            let first_observation = self.quest_list_wait_since.is_none();
            let tick = cx.evidence().tick;
            let started = self.quest_list_wait_since.get_or_insert(tick);
            let snapshot = cx.snapshot();
            let quest_rows = snapshot.quest_statuses().map(|statuses| statuses.value);
            // The catalog is prepared off-pump. This access only borrows its
            // cached rows and uses the provider's canonical ID-to-display match.
            let data = match api::game_data::for_revision(cx.revision()) {
                Ok(data) => data,
                Err(error) => {
                    return Poll::Ready(Err(ActionError::Unavailable(Arc::from(
                        error.to_string(),
                    ))));
                }
            };
            let quests = data.try_quests();
            let gate_status_observed =
                quest_list_status_observed(gates, quests.as_deref(), snapshot);
            if first_observation || tick != *started {
                api::host_log!(
                    api::hostlog::Category::NavTrace,
                    api::hostlog::Level::Debug,
                    "walk-quest-list-observation request={} tick={} gates={gates:?} gate_status_observed={} rows={quest_rows:?}",
                    request_id,
                    tick,
                    gate_status_observed,
                );
            }
            if gate_status_observed {
                if let Err(error) = self.replan_after_quest_list_wait(cx) {
                    return Poll::Ready(Err(error));
                }
                return Poll::Pending;
            }
            if tick.saturating_sub(*started) < QUEST_LIST_STATUS_WAIT_TICKS {
                return Poll::Pending;
            }
            let mut refused = receipt;
            refused.detail = Some(Arc::from(
                "no usable quest-list status was observed after one game tick",
            ));
            return Poll::Ready(Ok(refused));
        }
        let receipt = cx
            .walk_receipt(request_id)
            .filter(|receipt| receipt.evidence.meets(self.replay.required_after));
        let outcome = receipt.map_or_else(HostOutcome::empty, |receipt| HostOutcome {
            seq: receipt.evidence.sequence,
            generation: receipt.evidence.run.run,
            request_id: receipt.request_id,
            failed: !matches!(
                receipt.end,
                WalkEnd::Arrived | WalkEnd::RouteEnded | WalkEnd::Blocked
            ),
            blocked: receipt.end == WalkEnd::Blocked,
            no_path: receipt.end == WalkEnd::NoPath,
            key,
        });
        let frame = Frame {
            snapshot: cx.snapshot(),
            outcome,
            loc_id: self.replay.loc_id,
            arrival: self.replay.arrival,
            candidate_goals: self.replay.candidate_goals.is_some(),
            goal: receipt.and_then(|receipt| receipt.goal),
        };
        if !self.wait.poll(request_id, &frame) {
            if expired {
                cx.cancel_request(request_id);
                return Poll::Ready(Ok(deadline_failure_receipt(request_id, cx.evidence())));
            }
            return Poll::Pending;
        }
        if let Some(receipt) = receipt {
            if !matches!(receipt.end, WalkEnd::Arrived | WalkEnd::RouteEnded) {
                return Poll::Ready(Ok(receipt.clone()));
            }
        }
        // An arrival on a new level or in a rebuilt build area is reported on
        // the next tick: this tick's locs can still be the old ones, and the
        // owner's next click would choose from them.
        if cx.entered_scene() {
            if expired {
                cx.cancel_request(request_id);
                return Poll::Ready(Ok(deadline_failure_receipt(request_id, cx.evidence())));
            }
            return Poll::Pending;
        }

        if frame.arrived(key) {
            let detail = receipt.and_then(|receipt| receipt.detail.clone());
            return Poll::Ready(Ok(WalkReceipt {
                goal: frame.goal,
                request_id,
                evidence: cx.evidence(),
                end: WalkEnd::Arrived,
                blocked: None,
                detail,
                refusal: None,
                assessment: None,
                escape: None,
                prereq_allow: receipt.and_then(|receipt| receipt.prereq_allow),
            }));
        }
        match receipt {
            Some(receipt) => Poll::Ready(Ok(receipt.clone())),
            None if expired => {
                cx.cancel_request(request_id);
                Poll::Ready(Ok(deadline_failure_receipt(request_id, cx.evidence())))
            }
            None => Poll::Pending,
        }
    }

    fn cancel(&mut self) {
        self.wait.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quester::families::tests::{local_player, post_user_input_walk_receipt, with_tick};
    use api::quest_progress::EvidenceStamp;
    use api::selected::RunKey;
    use api::snapshot::{GameSnapshot, WorldTile};

    /// Poll the walk on observed `tick` with `eligible` eligible ticks
    /// counted so far ([`ActionContext::eligible_ticks`]).
    fn poll_at(
        snapshot: &GameSnapshot,
        ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
        handle: &crate::native::ActionHandle<Walk>,
        tick: u64,
        eligible: u64,
    ) -> Poll<Result<WalkReceipt, ActionError>> {
        with_tick(snapshot, ledger, tick, |native| {
            native.cx.eligible_ticks = eligible;
            native.actions.poll(handle, &mut native.cx)
        })
    }

    /// The observed tick at which a walk begun on tick 1 reaches its deadline
    /// when every tick is eligible.
    const AT_DEADLINE: u64 = 1 + WALK_PLAN_WAIT_TICKS as u64;

    /// The retained per-walk state: 80 B inline, including the quest-list
    /// wait state and the observed-tick deadline (8 B less than the clock
    /// deadline), and one 136 B boxed replay: the incoming avoid list adds
    /// 16 B and crossing preferences add 8 B.
    /// The correlation core keeps the target, radius and request id. A walk the
    /// host dropped unsent in a guardian hold is sent again from the replay,
    /// field for field.
    #[test]
    fn a_walk_keeps_one_boxed_replay_and_resends_the_same_request_from_it() {
        if !api::test_support::game_data_available() {
            return;
        }
        use crate::native::ledger::TickBudget;
        use crate::native::HostEffect;
        use crate::quester::families::tests::{host_drops_queued_work, with_tick_budget};
        use std::sync::Arc;
        println!(
            "Walk={} WalkReplay={} retained_bytes={}",
            std::mem::size_of::<Walk>(),
            std::mem::size_of::<WalkReplay>(),
            std::mem::size_of::<Walk>() + std::mem::size_of::<WalkReplay>(),
        );
        assert_eq!(std::mem::size_of::<Walk>(), 80);
        assert_eq!(std::mem::size_of::<WalkReplay>(), 136);

        for cure_only in [false, true] {
            let target = WorldTile {
                x: 3220,
                z: 3200,
                level: 0,
            };
            let mut snapshot = GameSnapshot::new();
            snapshot.seed_ingame(2);
            snapshot.seed_local_player(local_player(WorldTile { x: 3200, ..target }));
            let (mut ledger, mut budget) = (None, TickBudget::default());
            let handle = with_tick_budget(&snapshot, &mut ledger, &mut budget, 1, |tick| {
                let mut request = crate::quester::families::reach::walk_request(
                    target,
                    3,
                    None,
                    tick.cx.evidence(),
                );
                request.loc_id = Some(1530);
                request.options.allow_wilderness = super::super::WalkBit::Allow;
                request.cross = Box::from([Arc::from("test-zone")]);
                request.avoid = Box::from([Arc::from("avoided-zone")]);
                request.protect = !cure_only;
                request.food_guard = !cure_only;
                request.cure_guard = cure_only;
                request.allow.food = false;
                tick.actions.begin::<Walk>(request, &mut tick.cx).unwrap()
            });
            let first = ledger.as_ref().unwrap().outbox[0].request_id.get();
            budget.hold_begin();
            assert_eq!(host_drops_queued_work(&mut ledger), 1);
            budget.hold_end();
            for tick in [9, 10] {
                assert!(
                    with_tick_budget(&snapshot, &mut ledger, &mut budget, tick, |tick| {
                        tick.actions.poll(&handle, &mut tick.cx)
                    })
                    .is_pending()
                );
            }
            let outbox = &ledger.as_ref().unwrap().outbox;
            assert_eq!(outbox.len(), 1, "one walk is sent again");
            assert_ne!(outbox[0].request_id.get(), first);
            assert_eq!(
                handle.inspect(Walk::request_id),
                Some(outbox[0].request_id.get()),
                "a nested owner cancels the resumed request, not the original"
            );
            let HostEffect::Walk(request) = &outbox[0].effect else {
                panic!("the resend is a walk");
            };
            assert_eq!((request.target, request.radius), (target, 3));
            assert_eq!(request.loc_id, Some(1530));
            assert_eq!(
                request.required_after.tick, 1,
                "the original evidence bound"
            );
            assert_eq!(
                request.options.allow_wilderness,
                super::super::WalkBit::Allow
            );
            assert_eq!(request.cross.as_ref(), [Arc::<str>::from("test-zone")]);
            assert_eq!(request.avoid.as_ref(), [Arc::<str>::from("avoided-zone")]);
            assert_eq!(request.protect, !cure_only);
            assert_eq!(request.food_guard, !cure_only);
            assert_eq!(request.allow.food, !cure_only);
            assert_eq!(request.cure_guard, cure_only);
        }
    }

    #[test]
    fn moving_radius_network_coords_use_the_path_head_and_reject_stale_flood() {
        let logical = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        let rendered = WorldTile { x: 3201, ..logical };
        let target = WorldTile { x: 3202, ..logical };
        let mut player = local_player(rendered);
        player.player.network = logical;
        player.player.actor.moving = true;
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(player);
        snapshot.seed_tile(logical);
        let stamp = EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        };
        let mut reach = api::query::ReachQueryView::unavailable();
        reach.available = true;
        reach.base_x = logical.x;
        reach.base_z = logical.z;
        reach.level = logical.level;
        reach.width = 3;
        reach.height = 1;
        reach.walkable = vec![7];
        reach.reachable = vec![7];
        reach.reachable_adj = vec![7];
        reach.exact_rank = vec![0, 1, 2];
        reach.adjacent_rank = vec![0, 0, 1];
        let key = WalkKey {
            tile: target,
            radius: 2,
            allow_teleports: Some(false),
        };
        let arrived = |snapshot: &GameSnapshot, reach: &api::query::ReachQueryView, key| {
            let view = SnapshotView::new(Some(snapshot), stamp).with_reach(Some(reach));
            assert_eq!(view.here().map(|here| here.value), Some(logical));
            Frame {
                snapshot: view,
                outcome: HostOutcome::empty(),
                loc_id: None,
                arrival: ArrivalKind::Reach,
                candidate_goals: false,
                goal: None,
            }
            .arrived(key)
        };
        assert!(arrived(&snapshot, &reach, key));
        assert!(!arrived(
            &snapshot,
            &reach,
            WalkKey {
                tile: WorldTile { level: 1, ..target },
                ..key
            }
        ));
        reach.exact_rank[0] = 1;
        assert!(
            !arrived(&snapshot, &reach, key),
            "another flood origin cannot prove arrival"
        );
        reach.exact_rank[0] = 0;
        reach.available = false;
        assert!(!arrived(&snapshot, &reach, key));
    }

    #[test]
    fn area_arrival_uses_loaded_standability_without_reaching_the_centre() {
        let here = WorldTile {
            x: 2840,
            z: 3436,
            level: 0,
        };
        let centre = WorldTile {
            x: 2848,
            z: 3426,
            level: 0,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_local_player(local_player(here));
        let mut reach = api::query::ReachQueryView::unavailable();
        reach.available = true;
        reach.base_x = here.x;
        reach.base_z = here.z;
        reach.level = here.level;
        reach.width = 1;
        reach.height = 1;
        reach.walkable = vec![1];
        let stamp = EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        };
        let key = WalkKey {
            tile: centre,
            radius: 40,
            allow_teleports: Some(false),
        };
        let arrived = |arrival, loc_id, view: &api::query::ReachQueryView| {
            Frame {
                snapshot: SnapshotView::new(Some(&snapshot), stamp).with_reach(Some(view)),
                outcome: HostOutcome::empty(),
                loc_id,
                candidate_goals: false,
                goal: None,
                arrival,
            }
            .arrived(key)
        };
        assert!(arrived(ArrivalKind::Area, None, &reach));
        assert!(!arrived(ArrivalKind::Reach, None, &reach));
        assert!(!arrived(ArrivalKind::Area, Some(1), &reach));
        reach.walkable[0] = 0;
        assert!(!arrived(ArrivalKind::Area, None, &reach));
        reach.walkable[0] = 1;
        reach.available = false;
        assert!(!arrived(ArrivalKind::Area, None, &reach));
    }
    #[test]
    fn user_input_receipt_precedes_arrival_deadline_and_required_evidence() {
        if !api::test_support::game_data_available() {
            return;
        }
        let run = RunKey {
            slot: 1,
            run: 1,
            session: 1,
        };
        let target = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        let mut initial = GameSnapshot::new();
        initial.seed_ingame(2);
        let mut at_target = GameSnapshot::new();
        at_target.seed_ingame(2);
        at_target.seed_local_player(local_player(target));

        let mut ledger = None;
        let handle = with_tick(&initial, &mut ledger, 1, |tick| {
            tick.actions
                .begin::<Walk>(
                    crate::quester::families::reach::walk_request(
                        target,
                        1,
                        None,
                        EvidenceStamp {
                            run,
                            tick: 1002,
                            sequence: 1002,
                        },
                    ),
                    &mut tick.cx,
                )
                .unwrap()
        });
        let request_id = post_user_input_walk_receipt(&mut ledger, 1001);
        let result = with_tick(&at_target, &mut ledger, 1001, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        });

        let Poll::Ready(Ok(receipt)) = result else {
            panic!("correlated user input must finish the walk: {result:?}");
        };
        assert_eq!(receipt.request_id, request_id);
        assert_eq!(receipt.end, WalkEnd::UserInput);
        assert!(receipt.blocked.is_none());
        assert!(receipt.detail.is_none());
    }
    #[test]
    fn aborted_receipt_cannot_become_arrived_at_the_requested_destination() {
        if !api::test_support::game_data_available() {
            return;
        }
        let run = RunKey {
            slot: 1,
            run: 1,
            session: 1,
        };
        let target = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        let mut initial = GameSnapshot::new();
        initial.seed_ingame(2);
        let mut at_target = GameSnapshot::new();
        at_target.seed_ingame(2);
        at_target.seed_local_player(local_player(target));
        let required_after = EvidenceStamp {
            run,
            tick: 2,
            sequence: 2,
        };

        let mut ledger = None;
        let handle = with_tick(&initial, &mut ledger, 1, |tick| {
            tick.actions
                .begin::<Walk>(
                    crate::quester::families::reach::walk_request(target, 1, None, required_after),
                    &mut tick.cx,
                )
                .unwrap()
        });
        let request_id = post_user_input_walk_receipt(&mut ledger, 2);
        let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
        receipt.end = WalkEnd::Aborted;
        receipt.detail = Some(std::sync::Arc::from("no way out"));

        let result = with_tick(&at_target, &mut ledger, 2, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        });
        let Poll::Ready(Ok(receipt)) = result else {
            panic!("the escape receipt must finish the walk: {result:?}");
        };
        assert_eq!(receipt.request_id, request_id);
        assert_eq!(receipt.end, WalkEnd::Aborted);
        assert_eq!(receipt.failure_detail().as_deref(), Some("no way out"));
        assert!(matches!(
            receipt.into_arrival(),
            Err(ActionError::Blocked(detail)) if detail.as_ref() == "no way out"
        ));
    }
    fn complete_gate(quest: &str) -> api::selected::QuestGate {
        api::selected::QuestGate::Complete(api::selected::FactKey::new(quest))
    }

    fn post_needs_evidence_receipt(
        ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
        tick: u64,
        quest: &str,
    ) -> u64 {
        let request_id = post_user_input_walk_receipt(ledger, tick);
        let receipt = ledger
            .as_mut()
            .expect("ledger remains present")
            .walk
            .as_mut()
            .expect("walk receipt exists");
        receipt.end = WalkEnd::NeedsEvidence(std::sync::Arc::from([complete_gate(quest)]));
        request_id
    }

    #[test]
    fn observed_not_started_quest_replans_to_an_arriving_route() {
        if !api::test_support::game_data_available() {
            return;
        }
        assert_observed_quest_replans("biohazard", "Biohazard");
    }

    #[test]
    fn observed_quest_display_name_replans_when_it_differs_from_the_id() {
        if !api::test_support::game_data_available() {
            return;
        }
        assert_observed_quest_replans("priestperil", "Priest in Peril");
    }

    #[test]
    #[ignore = "requires NAV_PACK naming a real quest-gated pack"]
    fn pack_completion_gates_resolve_observed_catalog_rows() {
        let path = std::env::var_os("NAV_PACK").expect("explicit real quest-gated pack");
        let world = nav_planner::world::NavWorld::load_pack(std::path::Path::new(&path))
            .expect("load real quest-gated pack");
        let quests = prepared_quests();
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        snapshot.seed_quest_statuses(
            quests
                .iter()
                .map(|facts| api::snapshot::QuestStatusView {
                    component_id: 0,
                    name: facts.display.to_string(),
                    colour: 0xF80000,
                })
                .collect(),
            true,
        );
        let stamp = EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        };
        let view = SnapshotView::new(Some(&snapshot), stamp);
        let ids: std::collections::BTreeSet<_> = world
            .graph
            .edges
            .iter()
            .filter_map(|edge| edge.quest_gates.as_ref())
            .flat_map(|gates| gates.gates())
            .filter_map(|gate| match gate {
                QuestGate::Complete(quest) => Some(&quest.0),
                QuestGate::Window(_) | QuestGate::WindowOrComplete(_) => None,
            })
            .collect();
        assert!(!ids.is_empty(), "the pack must contain completion gates");
        for id in &ids {
            let gate = complete_gate(id);
            let facts = quests.quest(id).expect("gate has a catalog identity");
            assert!(
                quest_list_status_observed(&[gate], Some(&quests), view),
                "completion gate {id} must resolve its catalog row"
            );
            println!("QUEST_ROW\t{id}\t{}\tobserved", facts.display);
        }
        println!("QUEST_ROW_COUNT={}", ids.len());
    }

    fn assert_observed_quest_replans(quest: &str, display: &str) {
        let _quests = prepared_quests();
        println!(
            "Walk={} WalkReplay={} retained_bytes={}",
            std::mem::size_of::<Walk>(),
            std::mem::size_of::<WalkReplay>(),
            std::mem::size_of::<Walk>() + std::mem::size_of::<WalkReplay>(),
        );
        let run = RunKey {
            slot: 1,
            run: 1,
            session: 1,
        };
        let target = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        let mut initial = GameSnapshot::new();
        initial.seed_ingame(2);
        let mut observed = GameSnapshot::new();
        observed.seed_ingame(2);
        observed.seed_quest_statuses(
            vec![api::snapshot::QuestStatusView {
                component_id: 42,
                name: display.to_owned(),
                colour: 0xF80000,
            }],
            true,
        );
        observed.seed_local_player(local_player(target));
        let mut ledger = None;
        let handle = with_tick(&initial, &mut ledger, 1, |tick| {
            let mut request = crate::quester::families::reach::walk_request(
                target,
                1,
                None,
                EvidenceStamp {
                    run,
                    tick: 1,
                    sequence: 1,
                },
            );
            request.options.allow_wilderness = super::super::WalkBit::Allow;
            request.cross = Box::from([Arc::from("test-zone")]);
            request.avoid = Box::from([Arc::from("avoided-zone")]);
            request.protect = true;
            request.allow.food = false;
            request.allow.escape = false;
            tick.actions.begin::<Walk>(request, &mut tick.cx).unwrap()
        });
        let original = post_needs_evidence_receipt(&mut ledger, 1, quest);

        assert!(matches!(
            with_tick(&initial, &mut ledger, 1, |tick| tick
                .actions
                .poll(&handle, &mut tick.cx)),
            Poll::Pending
        ));

        assert!(matches!(
            with_tick(&observed, &mut ledger, 2, |tick| tick
                .actions
                .poll(&handle, &mut tick.cx)),
            Poll::Pending
        ));

        let retried_request_id = {
            let queued = ledger
                .as_ref()
                .expect("ledger remains present")
                .outbox
                .last()
                .expect("fresh route is queued");
            assert_ne!(queued.request_id.get(), original);
            let crate::native::HostEffect::Walk(request) = &queued.effect else {
                panic!("fresh route must retain the walk request");
            };
            assert_eq!(request.required_after.tick, 2);
            assert_eq!(request.target, target);
            assert_eq!(request.radius, 1);
            assert_eq!(
                request.options.allow_wilderness,
                super::super::WalkBit::Allow
            );
            assert_eq!(request.cross.as_ref(), [Arc::<str>::from("test-zone")]);
            assert_eq!(request.avoid.as_ref(), [Arc::<str>::from("avoided-zone")]);
            assert!(request.protect);
            assert!(request.food_guard, "named consent retains its food guard");
            assert!(request.allow.food);
            assert!(!request.allow.escape);
            queued.request_id.get()
        };
        assert_eq!(handle.inspect(Walk::request_id), Some(retried_request_id));
        let retried = post_user_input_walk_receipt(&mut ledger, 2);
        assert_eq!(retried, retried_request_id);
        ledger
            .as_mut()
            .expect("ledger remains present")
            .walk
            .as_mut()
            .expect("fresh route receipt exists")
            .end = WalkEnd::Arrived;
        let Poll::Ready(Ok(receipt)) = with_tick(&observed, &mut ledger, 3, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        }) else {
            panic!("an observed not-started quest permits the refreshed route");
        };
        assert_eq!(receipt.request_id, retried);
        assert!(matches!(receipt.end, WalkEnd::Arrived));
        assert_eq!(
            ledger
                .as_ref()
                .unwrap()
                .outbox
                .iter()
                .filter(|entry| matches!(&entry.effect, crate::native::HostEffect::Walk(_)))
                .count(),
            2,
            "only one fresh route is queued for the observed status"
        );
    }

    fn prepared_quests() -> Arc<api::quest_facts::QuestCatalog> {
        api::selected::FamilyPreparation::run(|worker| {
            api::game_data::for_revision(api::selected::ClientRevision::R289)
                .unwrap()
                .prepare_quests(worker)
                .unwrap()
        })
        .unwrap()
        .join()
        .unwrap()
    }

    #[test]
    fn no_path_receipt_finishes_on_the_next_observation_with_host_detail() {
        if !api::test_support::game_data_available() {
            return;
        }
        let run = RunKey {
            slot: 1,
            run: 1,
            session: 1,
        };
        let target = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        let required_after = EvidenceStamp {
            run,
            tick: 1,
            sequence: 1,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);

        let mut ledger = None;
        let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.actions
                .begin::<Walk>(
                    crate::quester::families::reach::walk_request(target, 1, None, required_after),
                    &mut tick.cx,
                )
                .unwrap()
        });
        let request_id = post_user_input_walk_receipt(&mut ledger, 2);
        let detail = "target is unreachable from this scene";
        {
            let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
            receipt.end = WalkEnd::NoPath;
            receipt.detail = Some(std::sync::Arc::from(detail));
        }

        let result = with_tick(&snapshot, &mut ledger, 2, |tick| {
            tick.actions.poll(&handle, &mut tick.cx)
        });
        let Poll::Ready(Ok(receipt)) = result else {
            panic!("the next observation must deliver the no-path receipt: {result:?}");
        };
        assert_eq!(receipt.request_id, request_id);
        assert_eq!(receipt.end, WalkEnd::NoPath);
        assert_eq!(receipt.failure_detail().as_deref(), Some(detail));
        assert!(matches!(
            receipt.into_arrival(),
            Err(ActionError::Blocked(reason)) if reason.as_ref() == detail
        ));
    }

    #[test]
    fn host_no_path_receipt_takes_priority_over_the_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let run = RunKey {
            slot: 1,
            run: 1,
            session: 1,
        };
        let target = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        let required_after = EvidenceStamp {
            run,
            tick: 1,
            sequence: 1,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);

        let mut ledger = None;
        let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.actions
                .begin::<Walk>(
                    crate::quester::families::reach::walk_request(target, 1, None, required_after),
                    &mut tick.cx,
                )
                .unwrap()
        });
        assert!(poll_at(
            &snapshot,
            &mut ledger,
            &handle,
            AT_DEADLINE - 1,
            AT_DEADLINE - 1
        )
        .is_pending());
        let request_id = post_user_input_walk_receipt(&mut ledger, AT_DEADLINE);
        let detail = "host proved that no route exists";
        {
            let receipt = ledger.as_mut().unwrap().walk.as_mut().unwrap();
            receipt.end = WalkEnd::NoPath;
            receipt.detail = Some(std::sync::Arc::from(detail));
        }

        let result = poll_at(&snapshot, &mut ledger, &handle, AT_DEADLINE, AT_DEADLINE);
        let Poll::Ready(Ok(receipt)) = result else {
            panic!("a host terminal receipt must take priority at the deadline: {result:?}");
        };
        assert_eq!(receipt.request_id, request_id);
        assert_eq!(receipt.end, WalkEnd::NoPath);
        assert_eq!(receipt.failure_detail().as_deref(), Some(detail));
    }

    #[test]
    fn settled_wait_without_a_receipt_still_obeys_the_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let required_after = EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        };
        let target = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.actions
                .begin::<Walk>(
                    crate::quester::families::reach::walk_request(target, 1, None, required_after),
                    &mut tick.cx,
                )
                .unwrap()
        });
        let mut arrived = GameSnapshot::new();
        arrived.seed_ingame(2);
        arrived.seed_local_player(local_player(target));
        {
            let mut retained = handle.machine.borrow_mut();
            let machine = retained.as_mut().expect("the walk is active");
            assert!(machine.wait.poll(
                machine.request_id(),
                &Frame {
                    snapshot: SnapshotView::new(Some(&arrived), required_after),
                    outcome: HostOutcome::empty(),
                    loc_id: None,
                    arrival: ArrivalKind::Reach,
                    candidate_goals: false,
                    goal: None,
                },
            ));
        }
        assert!(poll_at(&snapshot, &mut ledger, &handle, 2, 2).is_pending());
        let result = poll_at(&snapshot, &mut ledger, &handle, AT_DEADLINE, AT_DEADLINE);
        let Poll::Ready(Ok(receipt)) = result else {
            panic!("a settled wait without its receipt must expire: {result:?}");
        };
        assert_eq!(receipt.end, WalkEnd::Failed);
        assert_eq!(
            receipt.failure_detail().as_deref(),
            Some("walk receipt deadline expired before the host reported a terminal result")
        );
    }

    #[test]
    fn deadline_failure_reports_why_the_host_receipt_is_missing() {
        if !api::test_support::game_data_available() {
            return;
        }
        let run = RunKey {
            slot: 1,
            run: 1,
            session: 1,
        };
        let target = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        let required_after = EvidenceStamp {
            run,
            tick: 1,
            sequence: 1,
        };
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);

        let mut ledger = None;
        let handle = with_tick(&snapshot, &mut ledger, 1, |tick| {
            tick.actions
                .begin::<Walk>(
                    crate::quester::families::reach::walk_request(target, 1, None, required_after),
                    &mut tick.cx,
                )
                .unwrap()
        });

        let result = poll_at(&snapshot, &mut ledger, &handle, AT_DEADLINE, AT_DEADLINE);
        let Poll::Ready(Ok(receipt)) = result else {
            panic!("the deadline must end a walk without a host receipt: {result:?}");
        };
        assert_eq!(receipt.end, WalkEnd::Failed);
        assert_eq!(
            receipt.failure_detail().as_deref(),
            Some("walk receipt deadline expired before the host reported a terminal result")
        );
        assert!(is_deadline_receipt(&receipt));
    }

    /// Open a walk to a far tile that no receipt ever answers, on tick 1.
    fn silent_walk(
        snapshot: &GameSnapshot,
        ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
    ) -> crate::native::ActionHandle<Walk> {
        let required_after = EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        };
        let target = WorldTile {
            x: 3200,
            z: 3200,
            level: 0,
        };
        with_tick(snapshot, ledger, 1, |tick| {
            tick.actions
                .begin::<Walk>(
                    crate::quester::families::reach::walk_request(target, 1, None, required_after),
                    &mut tick.cx,
                )
                .unwrap()
        })
    }

    #[test]
    fn the_deadline_counts_eligible_ticks_at_the_boundary_whatever_the_poll_rate() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let handle = silent_walk(&snapshot, &mut ledger);
        // Many polls in one tick, with a clock far past ten minutes, spend
        // nothing.
        for _ in 0..500 {
            assert!(with_tick(&snapshot, &mut ledger, 2, |tick| {
                tick.cx.active_now = std::time::Duration::from_secs(100_000);
                tick.actions.poll(&handle, &mut tick.cx)
            })
            .is_pending());
        }
        // Sparse polling: the eligible ticks between two polls are spent
        // although the walk was polled on none of them.
        assert!(poll_at(
            &snapshot,
            &mut ledger,
            &handle,
            AT_DEADLINE - 1,
            AT_DEADLINE - 1
        )
        .is_pending());
        let result = poll_at(&snapshot, &mut ledger, &handle, AT_DEADLINE, AT_DEADLINE);
        let Poll::Ready(Ok(receipt)) = result else {
            panic!("the first poll at the deadline must end the walk: {result:?}");
        };
        assert!(is_deadline_receipt(&receipt));
    }

    #[test]
    fn a_suspended_gap_does_not_spend_the_deadline_but_an_eligible_gap_does() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        for (suspended, ends) in [(true, false), (false, true)] {
            let mut ledger = None;
            let handle = silent_walk(&snapshot, &mut ledger);
            // The next poll is 20,000 observed ticks later. Suspended: the
            // run was not eligible for them, so only one tick is counted.
            // Eligible: all of them are.
            let tick = 20_001;
            let eligible = if suspended { 2 } else { tick };
            let result = poll_at(&snapshot, &mut ledger, &handle, tick, eligible);
            assert_eq!(result.is_ready(), ends, "suspended gap: {suspended}");
        }
    }

    /// The route follower started a clock of `clock` ticks while the owner's
    /// eligible count was `baseline`: post it for the live walk request.
    fn post_progress(
        ledger: &mut Option<Box<crate::native::ledger::Ledger>>,
        baseline: u64,
        clock: u32,
    ) {
        let ledger = ledger.as_mut().unwrap();
        let authority = ledger.outbox.last().unwrap().authority();
        assert!(ledger.post_walk_progress(&authority, baseline, clock));
    }

    #[test]
    fn a_follower_that_keeps_starting_clocks_never_trips_the_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let handle = silent_walk(&snapshot, &mut ledger);
        // A hop clock of 75 ticks starts every 70 ticks, 200 times: 14,000
        // eligible ticks, far past the plan wait and any single clock.
        let mut tick = 1;
        for _ in 0..200 {
            tick += 70;
            post_progress(&mut ledger, tick, 75);
            assert!(poll_at(&snapshot, &mut ledger, &handle, tick, tick).is_pending());
            assert!(
                poll_at(&snapshot, &mut ledger, &handle, tick + 69, tick + 69).is_pending(),
                "before the next clock starts, at {tick}"
            );
        }
    }

    #[test]
    fn a_follower_that_stops_posting_trips_at_exactly_baseline_plus_clock_plus_one() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let handle = silent_walk(&snapshot, &mut ledger);
        post_progress(&mut ledger, 500, 75);
        assert!(poll_at(&snapshot, &mut ledger, &handle, 500, 500).is_pending());
        // The follower's own clock of 75 ticks lapses on the 76th tick.
        assert!(poll_at(&snapshot, &mut ledger, &handle, 575, 575).is_pending());
        let result = poll_at(&snapshot, &mut ledger, &handle, 576, 576);
        let Poll::Ready(Ok(receipt)) = result else {
            panic!("baseline + clock + 1 must end the walk: {result:?}");
        };
        assert!(is_deadline_receipt(&receipt));
    }

    #[test]
    fn a_late_read_of_a_post_does_not_stretch_the_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        // Initial post: made at eligible 2 with a clock of 50, first read at
        // eligible 100 (the machine was not polled in between). The deadline
        // is 53, so the walk ends on that read, not at 151.
        let mut ledger = None;
        let handle = silent_walk(&snapshot, &mut ledger);
        post_progress(&mut ledger, 2, 50);
        assert!(poll_at(&snapshot, &mut ledger, &handle, 100, 100).is_ready());
        // Refresh: the first post is read on time, the second (baseline 10,
        // clock 20) is first read at eligible 80.
        let mut ledger = None;
        let handle = silent_walk(&snapshot, &mut ledger);
        post_progress(&mut ledger, 2, 100);
        assert!(poll_at(&snapshot, &mut ledger, &handle, 2, 2).is_pending());
        post_progress(&mut ledger, 10, 20);
        assert!(poll_at(&snapshot, &mut ledger, &handle, 80, 80).is_ready());
    }

    #[test]
    fn a_replan_refreshes_the_deadline_from_its_own_progress() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let handle = silent_walk(&snapshot, &mut ledger);
        post_progress(&mut ledger, 2, 60);
        assert!(poll_at(&snapshot, &mut ledger, &handle, 2, 2).is_pending());
        // The follower replans on tick 50 and starts a hop clock of 125: the
        // old deadline at 63 no longer applies; the new one is 176.
        post_progress(&mut ledger, 50, 125);
        assert!(poll_at(&snapshot, &mut ledger, &handle, 50, 50).is_pending());
        assert!(poll_at(&snapshot, &mut ledger, &handle, 63, 63).is_pending());
        assert!(poll_at(&snapshot, &mut ledger, &handle, 175, 175).is_pending());
        assert!(poll_at(&snapshot, &mut ledger, &handle, 176, 176).is_ready());
        // A replan with a shorter clock shortens it.
        let mut ledger = None;
        let handle = silent_walk(&snapshot, &mut ledger);
        post_progress(&mut ledger, 2, 125);
        assert!(poll_at(&snapshot, &mut ledger, &handle, 2, 2).is_pending());
        post_progress(&mut ledger, 10, 20);
        assert!(poll_at(&snapshot, &mut ledger, &handle, 30, 30).is_pending());
        assert!(poll_at(&snapshot, &mut ledger, &handle, 31, 31).is_ready());
    }

    #[test]
    fn progress_for_another_request_does_not_move_the_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let handle = silent_walk(&snapshot, &mut ledger);
        post_progress(&mut ledger, 2, 5_000);
        // The walk sent another request: the old request's progress is not
        // read, and the plan wait applies again.
        ledger
            .as_mut()
            .unwrap()
            .walk_progress
            .as_mut()
            .unwrap()
            .request = std::num::NonZeroU64::new(u64::MAX).unwrap();
        assert!(poll_at(
            &snapshot,
            &mut ledger,
            &handle,
            AT_DEADLINE - 1,
            AT_DEADLINE - 1
        )
        .is_pending());
        assert!(poll_at(&snapshot, &mut ledger, &handle, AT_DEADLINE, AT_DEADLINE).is_ready());
    }

    #[test]
    fn a_guardian_hold_does_not_spend_the_deadline() {
        if !api::test_support::game_data_available() {
            return;
        }
        use crate::native::ledger::TickBudget;
        use crate::quester::families::tests::{host_drops_queued_work, with_tick_budget};
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let (mut ledger, mut budget) = (None, TickBudget::default());
        let handle = with_tick_budget(&snapshot, &mut ledger, &mut budget, 1, |tick| {
            let required_after = tick.cx.evidence();
            tick.actions
                .begin::<Walk>(
                    crate::quester::families::reach::walk_request(
                        WorldTile {
                            x: 3200,
                            z: 3200,
                            level: 0,
                        },
                        1,
                        None,
                        required_after,
                    ),
                    &mut tick.cx,
                )
                .unwrap()
        });
        macro_rules! poll {
            ($tick:expr, $eligible:expr) => {
                with_tick_budget(&snapshot, &mut ledger, &mut budget, $tick, |native| {
                    native.cx.eligible_ticks = $eligible;
                    native.actions.poll(&handle, &mut native.cx)
                })
            };
        }
        // The follower starts a clock of 75 at eligible tick 400: the
        // deadline is 476.
        post_progress(&mut ledger, 400, 75);
        assert!(poll!(400, 400).is_pending());
        // A random-event hold takes 1,300 observed ticks: no frame of it is
        // eligible, so the count stays at 400, and the host drops the queued
        // walk unsent.
        budget.hold_begin();
        assert_eq!(host_drops_queued_work(&mut ledger), 1);
        budget.hold_end();
        assert!(poll!(1701, 401).is_pending());
        assert!(poll!(1702, 402).is_pending());
        // The walk sent its request again after the hold: the follower starts
        // a clock for it on tick 1703 (eligible tick 403): deadline 479.
        post_progress(&mut ledger, 403, 75);
        assert!(poll!(1703, 403).is_pending());
        assert!(poll!(1704, 478).is_pending());
        let ended = poll!(1705, 479);
        let Poll::Ready(Ok(receipt)) = ended else {
            panic!("the eligible count must end the walk: {ended:?}");
        };
        assert!(is_deadline_receipt(&receipt));
    }

    #[test]
    fn a_pending_walk_poll_allocates_nothing() {
        if !api::test_support::game_data_available() {
            return;
        }
        let mut snapshot = GameSnapshot::new();
        snapshot.seed_ingame(2);
        let mut ledger = None;
        let handle = silent_walk(&snapshot, &mut ledger);
        // Warm the path once; then measure each new observed tick.
        assert!(poll_at(&snapshot, &mut ledger, &handle, 2, 2).is_pending());
        let mut eligible = crate::native::ledger::EligibleTicks::default();
        for tick in 3..40 {
            // The follower starts a clock on every tick: the post, the
            // eligible-tick accounting and the poll that adopts it allocate
            // nothing.
            let authority = ledger.as_ref().unwrap().outbox.last().unwrap().authority();
            let mut posted = false;
            let allocations = allocation_counter::measure(|| {
                eligible.set_open(true);
                eligible.observe(tick);
                let baseline = eligible.count_through(tick);
                posted = ledger
                    .as_mut()
                    .unwrap()
                    .post_walk_progress(&authority, baseline, 75);
            });
            assert!(posted);
            assert_eq!(allocations.count_total, 0, "post on tick {tick}");
            with_tick(&snapshot, &mut ledger, tick, |native| {
                let mut polled = None;
                let allocations = allocation_counter::measure(|| {
                    polled = Some(native.actions.poll(&handle, &mut native.cx));
                });
                assert!(polled.unwrap().is_pending());
                assert_eq!(allocations.count_total, 0, "tick {tick}");
            });
        }
    }
}
