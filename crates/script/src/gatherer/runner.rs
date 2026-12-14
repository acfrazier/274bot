use crate::acquire::run::AcquireRun;
use crate::acquire::Need;
use crate::gatherer::area::WorkArea;
use crate::gatherer::card::Prepared;
use crate::gatherer::drop::DropBatch;
use crate::gatherer::gather::GatherRun;
use crate::gatherer::oneop::OneOp;
use crate::gatherer::select::{AvoidedTile, FishingSurvey, TargetPlan};
use crate::gatherer::settings::GathererSettings;
use crate::gatherer::widen::{TriedGroup, WidenCursor};
use crate::gatherer::GatherRetained;
use crate::native::walk::Walk;
use crate::native::{
    ActionError, ActionHandle, NativeTick, PreparedConfig, ScriptFailure, WalkAttempt,
    WalkRecovery, WalkRequest,
};
use crate::quester::prereq::walk::PrereqWalk;
use api::selected::RunKey;
use api::snapshot::{StatView, WorldTile};
use std::sync::Arc;

#[path = "park.rs"]
mod park;
#[path = "recover.rs"]
mod recover;
use park::Park;

#[path = "runner/active.rs"]
mod active;
#[path = "runner/banking.rs"]
mod banking;
#[path = "runner/gather_run.rs"]
mod gather_run;
#[path = "runner/hazard.rs"]
mod hazard;
#[path = "runner/idle.rs"]
mod idle;
#[path = "runner/report.rs"]
mod report;
#[path = "runner/script.rs"]
mod script;
#[path = "runner/survival.rs"]
mod survival;
#[path = "runner_timing.rs"]
mod timing;
#[path = "runner/trip.rs"]
mod trip;
#[path = "runner/validate.rs"]
mod validate;
#[path = "runner/walk.rs"]
mod walk;

const MAX_AVOID: usize = 8;
/// Session changes (relogs) one bank trip restarts across before it reports a
/// failure. This is a policy constant, not an engine fact. Each restart is a
/// fresh session with a fresh plan, and a bot that loses its session this many
/// times inside one trip is not in a passing state, so the run stops with the
/// last reason. It is the bound the open attempts used before the trip moved
/// into the acquisition core (`MAX_OPEN_ATTEMPTS`); a choice, not a derivation.
const MAX_TRIP_SESSION_RESTARTS: u8 = 3;
const MAX_ONEOP_RETRIES: u8 = 5;
const MAX_DROP_RETRIES: u8 = 2;
const MAX_RETURN_ARRIVAL_RETRIES: u8 = 2;
const MAX_TRANSIENT_ACTION_RETRIES: u8 = 5;
const MAX_PROVING_RUNS: u8 = 8;
const RESOURCE_WALK_ALTERNATIVES: usize = 2;
// Fishing's maximum movement timer is 529 ticks (280 + random(250)):
// skill_fishing/scripts/fishing_movement.rs2:8-12. Add a 60-tick whirlpool
// (macro events/scripts/fishing/macro_event_whirlpool.rs2:7); 800 exceeds both.
const WAIT_GAMEPLAY_TICKS: u64 = 800;
const IDLE_AVOID_TICKS: u64 = 60;
const HAZARD_RETREAT_RADIUS: i32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ToolState {
    id: i32,
    worn: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TickPacketFence {
    tick: u64,
    packets: u8,
    sealed: bool,
}

impl Default for TickPacketFence {
    fn default() -> Self {
        Self {
            tick: u64::MAX,
            packets: 0,
            sealed: false,
        }
    }
}

impl TickPacketFence {
    fn observe(&mut self, tick: u64) {
        if self.tick != tick {
            self.tick = tick;
            self.packets = 0;
            self.sealed = false;
        }
    }

    fn reserve(&mut self, packets: u8) -> bool {
        if self.sealed || self.packets.saturating_add(packets) > 5 {
            return false;
        }
        self.packets += packets;
        true
    }

    fn seal(&mut self) {
        self.sealed = true;
    }
}

#[derive(Default)]
enum Active {
    #[default]
    None,
    Gather(ActionHandle<GatherRun>),
    Drop(ActionHandle<DropBatch>),
    Walk(PrereqWalk),
    EscapeWalk(ActionHandle<Walk>),
    Tend(ActionHandle<OneOp>),
    Acquire(Box<AcquireRun>),
    ParkClose(Box<AcquireRun>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Validation {
    Ready,
    Pending,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum TripStep {
    #[default]
    Idle,
    Deposit,
    Supply {
        return_to_work: bool,
        deposit_products: bool,
    },
    Validate,
    Return,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum GatherWalkKind {
    #[default]
    Resource,
    Return,
    Hazard,
}

#[derive(Default)]
struct GatherWalk {
    retry: WalkRecovery,
    kind: GatherWalkKind,
    request: Option<WalkRequest>,
    attempt: Option<WalkAttempt>,
    prepared: Option<WalkRequest>,
    last_detail: Option<Arc<str>>,
}

/// Cold session collections share one allocation to retain the inline budget.
#[derive(Default)]
struct GatherScratch {
    fishing: FishingSurvey,
    /// Retain the admitted full-batch reserve across a hold and re-plan.
    needs: Option<Arc<[Need]>>,
    /// Last tick a catch or XP was credited; bounds fishing surveys.
    last_yield_tick: u64,
    /// Walk retry and failure bookkeeping around the shared retry core.
    walk: GatherWalk,
    /// Whether this trip found an item at Deposit that engine content forbids banking.
    /// Retained across action restarts until the next trip begins.
    kept_unbankable: bool,
    /// A non-empty supply withdrawal completed during this trip.
    withdrew_supplies: bool,
    /// Only the in-flight observation request needs its selected-goal receipt.
    observation_walk: bool,
    parked: Option<Box<Park>>,
    replan_once: bool,
    rebuild_park_request: bool,
    /// Restarts of the current bank trip after a session change.
    session_restarts: u8,
    /// The last reason the trip's acquisition recorded before its session ended;
    /// kept for the terminal message when the restarts are spent.
    trip_reason: Option<Arc<str>>,
    /// The next acquisition starts from a fresh pick: the session just changed.
    fresh_access: bool,
    /// Consecutive non-survival OneOp misses before failing `oneop-failed`.
    oneop_misses: u8,
    /// Consecutive transient `DropEnd::Blocked` retries before failing.
    drop_retries: u8,
    /// Consecutive return-walk arrival re-attempts before failing `return-failed`.
    return_arrival_retries: u8,
    /// Consecutive transient action errors (`Busy`/`Stale`/`Cancelled`/`Unavailable`).
    transient_action_retries: u8,
}

pub struct Gatherer {
    run: RunKey,
    config: Arc<PreparedConfig>,
    prepared: Arc<Prepared>,
    pending: Option<Arc<PreparedConfig>>,
    area: Option<WorkArea>,
    target: Option<TargetPlan>,
    active: Active,
    tick_policy: crate::native::tickcycle::TickPolicy,
    parked_cycle: Option<crate::native::tickcycle::TickCycle>,
    tick_applicability: Option<crate::native::tickcycle::OffReason>,
    tick_last_off: Option<crate::native::tickcycle::OffReason>,
    tick_last_sequence: u32,
    tool: ToolState,
    avoid: [AvoidedTile; MAX_AVOID],
    scratch: Box<GatherScratch>,
    wait_until: Option<u64>,
    widen: WidenCursor,
    tried_groups: [TriedGroup; 4],
    hazard_escape: Option<WorldTile>,
    trip: TripStep,
    bank_label: Arc<str>,
    trips: u16,
    last_gameplay_tick: u64,
    last_paint_tick: u64,
    fence: TickPacketFence,
    death: crate::native::death::DeathLatch,
    survival: crate::survival::SurvivalStep,
    survival_deferred: bool,
    survival_interrupting: bool,
    /// The `Active::Tend` handle is a survival click (drink, fruit, bite or
    /// the close before one), not a wear or a stray-page op.
    survival_tend: bool,
    respawn_deadline: Option<std::time::Duration>,
    respawn_settle: Option<u64>,
    proving_runs: u8,
    recovery_reprovisions: u8,
    proof_evidence: u8,
    /// One bit per content-defined unbankable type, retained across trips.
    unbankable_logged: u8,
    retained: GatherRetained,
    failure: Option<ScriptFailure>,
    paused: bool,
    needs_validate: bool,
    rebaseline_gameplay: bool,
    dirty: bool,
    yielded: u32,
    dropped: u32,
    xp: i32,
    observed_progress: Option<(u32, i32, WorldTile)>,
    method: Arc<str>,
    last_event: Arc<str>,
    absent: u16,
    zone_gated: u16,
}

impl Gatherer {
    pub fn new(
        run: RunKey,
        config: Arc<PreparedConfig>,
        prepared: Arc<Prepared>,
        retained: GatherRetained,
    ) -> Self {
        let death = crate::native::death::DeathLatch::from_watermark(retained.death_seq);
        Self {
            run,
            config,
            prepared,
            pending: None,
            area: None,
            target: None,
            active: Active::None,
            tick_policy: Default::default(),
            parked_cycle: None,
            tick_applicability: None,
            tick_last_off: None,
            tick_last_sequence: 0,
            tool: ToolState {
                id: -1,
                worn: false,
            },
            avoid: [AvoidedTile::EMPTY; MAX_AVOID],
            scratch: Box::default(),
            wait_until: None,
            widen: WidenCursor::default(),
            tried_groups: [TriedGroup::default(); 4],
            hazard_escape: None,
            trip: TripStep::Idle,
            bank_label: Arc::from("—"),
            trips: 0,
            last_gameplay_tick: 0,
            last_paint_tick: 0,
            fence: TickPacketFence::default(),
            death,
            survival: crate::survival::SurvivalStep::default(),
            survival_deferred: false,
            survival_interrupting: false,
            survival_tend: false,
            respawn_deadline: None,
            respawn_settle: None,
            proving_runs: 0,
            recovery_reprovisions: 0,
            proof_evidence: 0,
            unbankable_logged: 0,
            retained,
            failure: None,
            paused: false,
            needs_validate: true,
            rebaseline_gameplay: true,
            dirty: true,
            yielded: retained.yielded,
            dropped: retained.dropped,
            xp: 0,
            observed_progress: None,
            method: Arc::from("—"),
            last_event: Arc::from("started"),
            absent: 0,
            zone_gated: 0,
        }
    }

    fn settings(&self) -> &GathererSettings {
        &self.prepared.settings
    }

    fn advance_trip(&mut self, step: TripStep) {
        self.trip = step;
        self.dirty = true;
    }

    fn fail(&mut self, code: &'static str, message: impl Into<Arc<str>>) {
        self.scratch.parked = None;
        self.scratch.replan_once = false;
        self.scratch.rebuild_park_request = false;
        self.failure = Some(ScriptFailure {
            code: Arc::from(code),
            message: message.into(),
        });
        self.dirty = true;
    }
    pub(super) fn reset_walk_retry(&mut self) {
        self.scratch.walk = GatherWalk::default();
    }

    fn block_context(&self, here: Option<WorldTile>, reason: &str) -> String {
        use std::fmt::Write;
        let mut out = String::from(reason);
        let mut methods = self
            .prepared
            .methods
            .iter()
            .filter_map(|&index| self.prepared.catalog.methods().get(index))
            .map(|method| method.id.0.as_ref());
        if let Some(first) = methods.next() {
            let _ = write!(out, "; method={first}");
            for id in methods {
                let _ = write!(out, ",{id}");
            }
        }
        if let Some(site) = self
            .prepared
            .site()
            .map(|site| site.id.as_str())
            .filter(|id| !id.is_empty())
        {
            let _ = write!(out, "; site={site}");
        }
        match self.area {
            Some(area) => {
                let _ = write!(out, "; area={}", area.label());
            }
            None => out.push_str("; area=unresolved"),
        }
        if let Some(tile) = here {
            let _ = write!(out, "; planning={},{},{}", tile.x, tile.z, tile.level);
        }
        out
    }

    fn cancel_active(&mut self) {
        self.clear_active(false);
    }

    fn suspend_active(&mut self) {
        self.clear_active(true);
    }

    fn clear_active(&mut self, preserve_walk: bool) {
        let keep_target = preserve_walk && self.scratch.walk.request.is_some();
        if keep_target {
            self.scratch.walk.retry.suspend_follow();
        } else {
            self.reset_walk_retry();
        }
        self.capture_live_timing();
        self.parked_cycle = None;
        api::host_log!(
            api::hostlog::Category::NavTrace,
            api::hostlog::Level::Debug,
            "gather-approach clear reason=cancel-active target={:?}",
            self.target
                .as_ref()
                .map(|target| (target.entity, target.tile)),
        );
        if let Active::Walk(walk) = &mut self.active {
            walk.cancel();
        }
        self.active = Active::None;
        self.scratch.observation_walk = false;
        self.survival_deferred = false;
        self.survival_interrupting = false;
        self.survival_tend = false;
        if !keep_target {
            self.target = None;
        }
    }

    fn set_event(&mut self, event: &str) {
        if self.last_event.as_ref() != event {
            self.last_event = Arc::from(event);
            self.dirty = true;
        }
    }

    fn sync_retained(&mut self, tick: &mut NativeTick<'_>) {
        let cell = tick.cx.retained().gather();
        *cell = self.retained;
    }

    fn action_failure(&mut self, error: ActionError) {
        match error {
            ActionError::Held | ActionError::BudgetExhausted => {}
            ActionError::Busy
            | ActionError::Stale
            | ActionError::Cancelled
            | ActionError::Unavailable(_)
                if self.retry_transient_action("action-error", &error) => {}
            ActionError::BankDeposit(failure) => {
                self.fail("bank-deposit-failed", failure.message());
            }
            ActionError::WalkGoals(error) => {
                self.fail("action-error", format!("observation goals: {error}"));
            }
            error => self.fail("action-error", format!("native action failed: {error:?}")),
        }
    }

    pub(super) fn retry_transient_action(&mut self, context: &str, error: &ActionError) -> bool {
        if self.scratch.transient_action_retries >= MAX_TRANSIENT_ACTION_RETRIES {
            return false;
        }
        self.scratch.transient_action_retries =
            self.scratch.transient_action_retries.saturating_add(1);
        let attempt = self.scratch.transient_action_retries;
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Info,
            "gatherer-transient-retry context={context} attempt={attempt}/{MAX_TRANSIENT_ACTION_RETRIES} error={error:?}",
        );
        self.target = None;
        self.needs_validate = true;
        self.set_event("transient action interruption; retrying");
        true
    }

    pub(super) fn clear_transient_retries(&mut self) {
        self.scratch.oneop_misses = 0;
        self.scratch.drop_retries = 0;
        self.scratch.transient_action_retries = 0;
    }

    fn deposit_failure(&mut self, error: ActionError) {
        match error {
            ActionError::BankDeposit(failure) => {
                self.fail("bank-deposit-failed", failure.message());
            }
            error => self.fail(
                "bank-deposit-failed",
                format!("bank deposit failed: {error:?}"),
            ),
        }
    }

    fn skill_stat(&self, stats: Option<api::snapshot::Observed<&[StatView]>>) -> i32 {
        let Some(stats) = stats else {
            return -1;
        };
        stats
            .value
            .iter()
            .find(|stat| {
                stat.name
                    .eq_ignore_ascii_case(self.settings().skill_kind().stat_name())
            })
            .map_or(-1, |stat| stat.index)
    }

    fn avoid(&mut self, tile: WorldTile, until: u64) {
        let until = until.min(u64::from(u32::MAX)) as u32;
        if let Some(entry) = self.avoid.iter_mut().find(|entry| entry.tile == tile) {
            entry.until = until;
            return;
        }
        if let Some(entry) = self
            .avoid
            .iter_mut()
            .find(|entry| u64::from(entry.until) <= self.last_gameplay_tick)
        {
            *entry = AvoidedTile { tile, until };
            return;
        }
        if let Some((index, _)) = self
            .avoid
            .iter()
            .enumerate()
            .min_by_key(|(_, entry)| entry.until)
        {
            self.avoid[index] = AvoidedTile { tile, until };
        }
    }
}

impl Gatherer {
    fn active_matches_none(&self) -> bool {
        matches!(self.active, Active::None)
    }
}

#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
