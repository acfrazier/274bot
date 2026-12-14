//! Shared prayer toggle and observed-varp sweep core.
//!
//! Isolate and native callers share one sweep state machine while owning
//! their own capacity, clock, admission and receipt handling. Fresh
//! observations settle pending bits; candidates commit only after acceptance,
//! and batch callers commit only the accepted receipt prefix.

use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, ActionHandle, NativeMachine, NativeTick};
use api::game_data::SelectedGameData;
use api::prayer::{OnArg, PrayerObservation, PRAYER_COUNT, TOGGLE_MS};
use api::quest_progress::EvidenceStamp;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

/// Prayer toggles successfully raised by Combat and therefore eligible for
/// cancellation cleanup. Bits use selected overlay varp order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RaisedPrayers(u16);

impl RaisedPrayers {
    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn merge(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Mark an accepted raise as owned. Ownership rules live in the callers.
    pub fn accepted(&mut self, varp: i32, on: bool, displaced: u16) {
        let Some(bit) = Self::bit(varp) else {
            return;
        };
        if on {
            self.0 = (self.0 & !displaced) | bit;
        } else {
            self.0 &= !bit;
        }
    }

    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn from_test_varps(varps: &[i32]) -> Self {
        let mut raised = Self::empty();
        for &varp in varps {
            raised.accepted(varp, true, 0);
        }
        raised
    }

    pub fn contains(self, varp: i32) -> bool {
        Self::bit(varp).is_some_and(|bit| self.0 & bit != 0)
    }

    pub fn remove(&mut self, varp: i32) {
        if let Some(bit) = Self::bit(varp) {
            self.0 &= !bit;
        }
    }

    fn bit(varp: i32) -> Option<u16> {
        let index = varp.checked_sub(api::prayer::PRAYER_VARP0)?;
        if !(0..PRAYER_COUNT as i32).contains(&index) {
            return None;
        }
        Some(1_u16 << index)
    }
}

/// One prayer varp's requested state, shared by toggle and clear operations.
/// Its only caller is the `load` isolate's prayer machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrayerToggle {
    varp: i32,
    want: OnArg,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleProgress {
    Matched,
    Pending,
    TimedOut,
}

impl PrayerToggle {
    pub const fn new(varp: i32, want: OnArg) -> Self {
        Self { varp, want }
    }

    /// Apply the shared observed-varp-before-timeout rule.
    pub fn progress(self, observation: &PrayerObservation, timed_out: bool) -> ToggleProgress {
        let matched = match self.want {
            OnArg::Bool(true) => observation.is_on(self.varp),
            OnArg::Bool(false) => observation.is_off(self.varp),
            OnArg::Undefined | OnArg::Other { .. } => false,
        };
        if matched {
            ToggleProgress::Matched
        } else if timed_out {
            ToggleProgress::TimedOut
        } else {
            ToggleProgress::Pending
        }
    }
}

/// One candidate off-click. [`PrayerSweep::candidates`] only proposes it;
/// callers commit it with [`PrayerSweep::accepted`] after admission and,
/// where receipts exist, after its dispatch receipt is accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepClick {
    pub(crate) index: usize,
    pub(crate) varp: i32,
    pub(crate) button_com: i32,
}

impl SweepClick {
    pub const fn button_com(&self) -> i32 {
        self.button_com
    }
}

/// The completion counters for one observed prayer sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PrayerSweepReport {
    pub clicked: u32,
    pub timed_out: u32,
}

/// Ordered off-click sweep shared by native and isolate callers.
///
/// A candidate does not advance the cursor. `accepted` advances it and marks
/// that varp pending only after the caller knows the click was accepted. For
/// batches, callers accept only the accepted receipt prefix. Timeout masks are
/// caller-owned so each independently-dispatched row can expire on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PrayerSweep {
    cursor: u8,
    pending: u32,
    report: PrayerSweepReport,
}

impl PrayerSweep {
    pub const fn new() -> Self {
        Self {
            cursor: 0,
            pending: 0,
            report: PrayerSweepReport {
                clicked: 0,
                timed_out: 0,
            },
        }
    }

    fn bit(varp: i32) -> Option<u32> {
        let index = varp.checked_sub(api::prayer::PRAYER_VARP0)?;
        if !(0..PRAYER_COUNT as i32).contains(&index) {
            return None;
        }
        Some(1_u32 << index)
    }

    /// Settle each admitted click independently. `timed_out` and the returned
    /// mask use one bit per overlay varp offset from `PRAYER_VARP0`. A matching
    /// off observation wins; a timeout advances the best-effort sweep.
    pub fn observe(&mut self, observation: &PrayerObservation, timed_out: u32) -> u32 {
        let mut settled = 0;
        for index in 0..PRAYER_COUNT {
            let bit = 1_u32 << index;
            if self.pending & bit == 0 {
                continue;
            }
            let varp = api::prayer::PRAYER_VARP0 + index as i32;
            if observation.is_off(varp) {
                self.pending &= !bit;
                settled |= bit;
            } else if timed_out & bit != 0 {
                self.pending &= !bit;
                self.report.timed_out = self.report.timed_out.saturating_add(1);
                settled |= bit;
            }
        }
        settled
    }

    /// Active off-click candidates in selected order. The iterator is
    /// allocation-free; callers may take a capacity-limited prefix, then call
    /// `accepted` for its host/receipt-accepted prefix only.
    pub fn candidates<'a>(
        &'a self,
        data: &'a SelectedGameData,
        observation: &'a PrayerObservation,
    ) -> impl Iterator<Item = SweepClick> + 'a {
        data.prayers()
            .iter()
            .enumerate()
            .skip(usize::from(self.cursor))
            .take(PRAYER_COUNT.saturating_sub(usize::from(self.cursor)))
            .filter(move |(index, row)| {
                *index < PRAYER_COUNT
                    && matches!(Self::bit(row.varp), Some(bit) if self.pending & bit == 0)
                    && observation.is_on(row.varp)
            })
            .map(|(index, row)| SweepClick {
                index,
                varp: row.varp,
                button_com: row.button_com,
            })
    }

    /// Commit one row of an accepted prefix. False means the candidate is
    /// stale, out of order, already pending, or not an overlay varp.
    pub fn accepted(&mut self, click: SweepClick) -> bool {
        let Some(bit) = Self::bit(click.varp) else {
            return false;
        };
        if click.index < usize::from(self.cursor)
            || click.index >= PRAYER_COUNT
            || self.pending & bit != 0
        {
            return false;
        }
        self.cursor = (click.index + 1) as u8;
        self.pending |= bit;
        self.report.clicked = self.report.clicked.saturating_add(1);
        true
    }

    /// One pending bit per overlay varp offset from `PRAYER_VARP0`.
    pub const fn pending_mask(&self) -> u32 {
        self.pending
    }

    pub const fn report(&self) -> PrayerSweepReport {
        self.report
    }
}

/// Result of admitting shared prayer hygiene. Scoped callers clear only
/// accepted Combat raises; broad callers may clear all active prayers.
#[expect(
    clippy::large_enum_variant,
    reason = "Hygiene is a return value, not stored beside Combat."
)]
pub enum Hygiene {
    Clean,
    Started(ActionHandle<ClearPrayers>),
    Deferred,
    Failed(ActionError),
}

/// Filter applied by `ClearPrayers`: `None` clears every observed prayer, while
/// `Some` clears only the accepted Combat raises in that ownership mask.
pub struct ClearPrayersArgs {
    data: Arc<SelectedGameData>,
    owned: Option<RaisedPrayers>,
}

impl ClearPrayersArgs {
    pub fn broad(data: Arc<SelectedGameData>) -> Self {
        Self { data, owned: None }
    }

    pub fn owned(data: Arc<SelectedGameData>, owned: RaisedPrayers) -> Self {
        Self {
            data,
            owned: Some(owned),
        }
    }
}

/// Clear only accepted Combat raises. The machine remains scoped to this mask
/// across observations and retries; no displaced prayer is restored.
pub fn begin_clear_owned_prayers(
    selected: &Arc<SelectedGameData>,
    owned: RaisedPrayers,
    tick: &mut NativeTick<'_>,
) -> Hygiene {
    if owned.is_empty() {
        return Hygiene::Clean;
    }
    start_clear_prayers(ClearPrayersArgs::owned(Arc::clone(selected), owned), tick)
}

fn start_clear_prayers(args: ClearPrayersArgs, tick: &mut NativeTick<'_>) -> Hygiene {
    match tick.actions.begin::<ClearPrayers>(args, &mut tick.cx) {
        Ok(handle) => Hygiene::Started(handle),
        Err(
            ActionError::Busy
            | ActionError::Held
            | ActionError::Stale
            | ActionError::Cancelled
            | ActionError::BudgetExhausted,
        ) => Hygiene::Deferred,
        Err(error) => Hygiene::Failed(error),
    }
}

const MAX_SWEEP_RETRIES: u8 = 2;

/// Native observed-varp clear operation. Every emitted tick owns one compact
/// batch of up to five independent off-clicks; receipts commit only their
/// accepted prefix, and each accepted varp has its own timeout.
pub struct ClearPrayers {
    data: Arc<SelectedGameData>,
    owned: Option<RaisedPrayers>,
    sweep: PrayerSweep,
    sweep_retries: u8,
    last_observation: Option<EvidenceStamp>,
    last_emit: Option<EvidenceStamp>,
    pending_first_id: Option<u64>,
    pending_clicks: [Option<SweepClick>; 5],
    pending_len: u8,
    pending_since: Duration,
    deadlines: [Duration; PRAYER_COUNT],
}

impl ClearPrayers {
    fn commit_receipts(&mut self, cx: &ActionContext<'_>) -> Result<bool, ActionError> {
        let Some(first_id) = self.pending_first_id else {
            return Ok(true);
        };
        let len = usize::from(self.pending_len);
        let mut accepted = [false; 5];
        for (offset, slot) in accepted.iter_mut().enumerate().take(len) {
            let Some(request_id) = first_id.checked_add(offset as u64) else {
                return Err(ActionError::Stale);
            };
            let Some(receipt) = cx.interaction_receipt(request_id) else {
                return Ok(false);
            };
            *slot = receipt.accepted;
        }

        let deadline = self
            .pending_since
            .saturating_add(Duration::from_millis(TOGGLE_MS));
        self.commit_accepted(&accepted[..len], deadline)?;

        self.pending_first_id = None;
        self.pending_clicks = [None; 5];
        self.pending_len = 0;
        self.pending_since = Duration::ZERO;
        Ok(true)
    }

    /// Commit the accepted prefix of the pending batch. The first rejected
    /// receipt ends the prefix; no later receipt is committed.
    fn commit_accepted(
        &mut self,
        accepted: &[bool],
        deadline: Duration,
    ) -> Result<(), ActionError> {
        let mut prefix = true;
        for (offset, &was_accepted) in accepted.iter().enumerate() {
            if !was_accepted {
                prefix = false;
                continue;
            }
            if !prefix {
                continue;
            }
            let Some(click) = self.pending_clicks[offset] else {
                return Err(ActionError::Stale);
            };
            if !self.sweep.accepted(click) {
                return Err(ActionError::Stale);
            }
            let Some(bit) = PrayerSweep::bit(click.varp) else {
                return Err(ActionError::Stale);
            };
            self.deadlines[bit.trailing_zeros() as usize] = deadline;
        }
        Ok(())
    }

    /// The observation this poll reads, or `None` while the varp family is absent
    /// or this frame was already observed. Observation accounting commits here,
    /// whether or not the fresh frame produces an admitted operation.
    fn fresh_observation(
        &mut self,
        cx: &ActionContext<'_>,
    ) -> Option<(EvidenceStamp, PrayerObservation)> {
        let varps = cx.snapshot().varps()?;
        let stamp = varps.stamp;
        if self.last_observation == Some(stamp) {
            return None;
        }
        self.last_observation = Some(stamp);

        let mut observation = PrayerObservation::empty();
        for varp in varps.value {
            observation.set_varp(varp.index, varp.value);
        }
        Some((stamp, observation))
    }

    fn settle_observed(&mut self, observation: &PrayerObservation, now: Duration) {
        let settled = self.sweep.observe(observation, self.timed_out(now));
        for index in 0..PRAYER_COUNT {
            if settled & (1_u32 << index) != 0 {
                self.deadlines[index] = Duration::ZERO;
            }
        }
    }

    /// The off-clicks this poll stages: the first candidates the owned mask allows.
    fn next_batch(&self, observation: &PrayerObservation) -> Batch {
        let mut clicks = [None; 5];
        let mut rows = std::array::from_fn(|_| None);
        let mut len = 0;
        for click in self
            .sweep
            .candidates(&self.data, observation)
            .filter(|click| match self.owned {
                None => true,
                Some(owned) => owned.contains(click.varp),
            })
            .take(clicks.len())
        {
            clicks[len] = Some(click);
            rows[len] = Some(InteractReq::IfButton {
                component_id: click.button_com,
            });
            len += 1;
        }
        Batch { clicks, rows, len }
    }

    /// The verdict when nothing is staged: wait while work is pending, retry up
    /// to [`MAX_SWEEP_RETRIES`] passes if a click timed out, else fail.
    fn finish(
        &mut self,
        observation: &PrayerObservation,
    ) -> Poll<Result<PrayerSweepReport, ActionError>> {
        if self.sweep.pending_mask() != 0 {
            return Poll::Pending;
        }
        if let Some(owned) = self.owned {
            if self
                .data
                .prayers()
                .iter()
                .any(|row| owned.contains(row.varp) && !observation.varp_observed(row.varp))
            {
                return Poll::Pending;
            }
        }
        let report = self.sweep.report();
        if report.timed_out == 0 {
            Poll::Ready(Ok(report))
        } else if self.sweep_retries < MAX_SWEEP_RETRIES {
            self.sweep_retries = self.sweep_retries.saturating_add(1);
            self.sweep = PrayerSweep::new();
            self.deadlines = [Duration::ZERO; PRAYER_COUNT];
            api::host_log!(
                api::hostlog::Category::ScriptLifecycle,
                api::hostlog::Level::Info,
                "prayer-cleanup-retry pass={}/{} timed_out={}",
                self.sweep_retries,
                MAX_SWEEP_RETRIES,
                report.timed_out,
            );
            Poll::Pending
        } else {
            Poll::Ready(Err(ActionError::Failed(
                "prayer cleanup did not settle".into(),
            )))
        }
    }

    fn timed_out(&self, now: Duration) -> u32 {
        let pending = self.sweep.pending_mask();
        let mut timed_out = 0;
        for index in 0..PRAYER_COUNT {
            let bit = 1_u32 << index;
            if pending & bit != 0 && now >= self.deadlines[index] {
                timed_out |= bit;
            }
        }
        timed_out
    }
}

/// The off-clicks one poll stages: up to five requests, in selected order.
struct Batch {
    clicks: [Option<SweepClick>; 5],
    rows: [Option<InteractReq>; 5],
    len: usize,
}

impl NativeMachine for ClearPrayers {
    type Args = ClearPrayersArgs;
    type Output = PrayerSweepReport;

    fn begin(args: Self::Args, _cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Ok(Self {
            data: args.data,
            owned: args.owned,
            sweep: PrayerSweep::new(),
            sweep_retries: 0,
            last_observation: None,
            last_emit: None,
            pending_first_id: None,
            pending_clicks: [None; 5],
            pending_len: 0,
            pending_since: Duration::ZERO,
            deadlines: [Duration::ZERO; PRAYER_COUNT],
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        let Some((stamp, observation)) = self.fresh_observation(cx) else {
            return Poll::Pending;
        };
        let receipts_ready = match self.commit_receipts(cx) {
            Ok(ready) => ready,
            Err(error) => return Poll::Ready(Err(error)),
        };
        let now = cx.active_now();
        self.settle_observed(&observation, now);
        if !receipts_ready {
            return Poll::Pending;
        }

        let batch = self.next_batch(&observation);
        if batch.len == 0 {
            return self.finish(&observation);
        }
        if self
            .last_emit
            .is_some_and(|emitted| emitted.run == stamp.run && emitted.tick == stamp.tick)
        {
            return Poll::Pending;
        }

        match cx.emit_batch(batch.rows) {
            Ok(first_id) => {
                self.pending_first_id = Some(first_id);
                self.pending_clicks = batch.clicks;
                self.pending_len = batch.len as u8;
                self.pending_since = now;
                self.last_emit = Some(stamp);
                Poll::Pending
            }
            Err(ActionError::BudgetExhausted) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }

    fn cancel(&mut self) {}
}
