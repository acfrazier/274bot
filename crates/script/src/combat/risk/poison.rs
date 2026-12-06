//! Engine queues deliver a timer's damage one tick after the fire. A hit in
//! the fire tick can refresh severity, but a hit in the delivery tick cannot
//! change the queued amount (`poison.rs2:1–30`, `Player.ts:891–961`).
use super::consts::{MAX_EVENTS, POISON_PERIOD};
use super::geometry::{projected_legs, walk_ticks, PathLeg};
use super::{
    checkpoint, KindRisk, PoisonReceipt, RiskInput, RoutePath, RoutePlan, UnknownWhy,
    MAX_DISPLAY_ROWS,
};
use crate::combat::tables::CombatTables;
use api::condition::PoisonState;
use std::cmp::Reverse;
use std::future::Future;
use std::ops::Range;

const SEVERITY_PER_PULSE: u16 = 5;
const MAX_SEVERITY: usize = u8::MAX as usize * SEVERITY_PER_PULSE as usize;
const MAX_STATES: usize = 2 * (MAX_SEVERITY + 1);
const MAX_PHASE_LEGS: usize = super::geometry::MAX_ROUTE_LEGS + 1;

// Two dense working frontiers and sparse predecessor rows. Include the old
// allocation alongside the new one during bounded vector growth.
pub(super) const SCRATCH_HEAP_BYTES: usize = 2 * MAX_STATES * size_of::<Option<Label>>()
    + 2 * MAX_EVENTS * (size_of::<Application>() + size_of::<Mark>() + size_of::<Trace>());

#[derive(Clone, Copy)]
pub(super) struct Application {
    tick: u16,
    value: u16,
    ident: i32,
}

impl Application {
    pub(super) fn hit(tick: u16, pulse: u8, ident: i32) -> Self {
        Self {
            tick,
            value: u16::from(pulse) * SEVERITY_PER_PULSE,
            ident,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Mark {
    pub tick: u16,
    pub amount: u8,
}

#[derive(Default)]
pub(super) struct Charge {
    pub marks: Vec<Mark>,
    pub residual: Option<(u16, i32)>,
    account: u8,
    first_periodic: Option<u16>,
}

impl Charge {
    pub(super) fn marks_through(&self, last: u16) -> impl Iterator<Item = Mark> + '_ {
        self.marks
            .iter()
            .copied()
            .take_while(move |mark| mark.tick <= last)
            .chain(
                self.first_periodic
                    .into_iter()
                    .flat_map(move |first| (first..=last).step_by(POISON_PERIOD as usize))
                    .map(|tick| Mark {
                        tick,
                        amount: self.account,
                    }),
            )
    }

    pub(super) fn bite_reserve(&self, tick: i32, observed_account: u8) -> i32 {
        let first = self
            .marks
            .partition_point(|mark| i32::from(mark.tick) <= tick);
        let next = self.marks[first..]
            .iter()
            .take_while(|mark| i32::from(mark.tick) <= tick + super::consts::LAG)
            .map(|mark| i32::from(mark.amount))
            .sum::<i32>();
        next.max(i32::from(observed_account))
    }
}

fn push<T>(items: &mut Vec<T>, item: T) -> Result<(), UnknownWhy> {
    if items.len() == MAX_EVENTS {
        return Err(UnknownWhy::Overflow);
    }
    if items.len() == items.capacity() {
        let extra = items.len().max(4).min(MAX_EVENTS - items.len());
        items
            .try_reserve_exact(extra)
            .map_err(|_| UnknownWhy::Overflow)?;
    }
    items.push(item);
    Ok(())
}

pub(super) fn immune_through(input: &RiskInput) -> i32 {
    if let PoisonState::Immune { until_lower } = input.poison {
        let remaining = until_lower.wrapping_sub(input.tick);
        if remaining < 0x8000 {
            return i32::from(remaining);
        }
    }
    -1
}

pub(super) fn residual_damage(value: u16) -> i32 {
    let full = i32::from(value / SEVERITY_PER_PULSE);
    let remainder = i32::from(value % SEVERITY_PER_PULSE);
    5 * full * (full + 1) / 2 + remainder * (full + 1)
}

fn pulse(value: u16) -> u8 {
    value.div_ceil(SEVERITY_PER_PULSE) as u8
}

// A single refresh at the candidate tile: every phase is dominated by
// +1,+31,... for this isolated application. Count only marks before escape.
pub(super) fn escape_damage(ticks: i32, account: u8, application: u8) -> Result<i32, UnknownWhy> {
    let count = ticks / POISON_PERIOD + i32::from(ticks % POISON_PERIOD != 0);
    let excess = u16::from(application.saturating_sub(account)) * SEVERITY_PER_PULSE;
    let after = excess.saturating_sub(u16::try_from(count).unwrap_or(u16::MAX));
    count
        .checked_mul(i32::from(account))
        .and_then(|base| base.checked_add(residual_damage(excess) - residual_damage(after)))
        .ok_or(UnknownWhy::Overflow)
}

struct HitRun {
    ticks: Range<i32>,
    rate: u8,
    pulse: u8,
    ident: i32,
}

impl HitRun {
    async fn collect<F, U>(
        self,
        out: &mut Vec<Application>,
        immune: i32,
        checkpoint_fn: &mut F,
    ) -> Result<bool, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let rate = i32::from(self.rate);
        if rate == 0 {
            return Err(UnknownWhy::MissingFacts);
        }
        let skip = (immune + 1 - self.ticks.start).max(0);
        let missed = (skip + rate - 1) / rate;
        let mut tick = self.ticks.start + missed * rate;
        let applied = tick < self.ticks.end;
        while tick < self.ticks.end {
            let at = u16::try_from(tick).map_err(|_| UnknownWhy::Overflow)?;
            push(out, Application::hit(at, self.pulse, self.ident))?;
            tick += rate;
            checkpoint(checkpoint_fn).await;
        }
        Ok(applied)
    }
}

pub(super) struct Exposure<'a> {
    path: RoutePath<'a>,
    timeline_end: i32,
    hits: Vec<Application>,
    pub crossing_pulses: [u8; MAX_DISPLAY_ROWS],
    pub receipt: PoisonReceipt,
}

impl<'a> Exposure<'a> {
    pub(super) async fn collect<F, U>(
        path: RoutePath<'a>,
        plan: &RoutePlan,
        input: &RiskInput,
        tables: &CombatTables,
        checkpoint_fn: &mut F,
    ) -> Result<Self, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let mut exposure = Self {
            path,
            timeline_end: path.ticks(),
            hits: Vec::new(),
            crossing_pulses: [0; MAX_DISPLAY_ROWS],
            receipt: PoisonReceipt::default(),
        };
        if !input.map_members() {
            return Ok(exposure);
        }
        let immune = immune_through(input);
        exposure
            .collect_poisoned_intervals(plan, immune, checkpoint_fn)
            .await?;
        exposure
            .collect_live_threats(input, tables, immune, checkpoint_fn)
            .await?;
        exposure
            .collect_unpoisoned_tail(plan, checkpoint_fn)
            .await?;
        exposure.hits.sort_unstable_by_key(|hit| hit.tick);
        exposure.receipt.first_hit = exposure.hits.first().map(|hit| hit.tick);
        Ok(exposure)
    }

    async fn collect_poisoned_intervals<F, U>(
        &mut self,
        plan: &RoutePlan,
        immune: i32,
        checkpoint_fn: &mut F,
    ) -> Result<(), UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let shown = &plan.crossings[..plan.crossings.len().min(MAX_DISPLAY_ROWS)];
        for (index, row) in plan.intervals.iter().enumerate() {
            if row.poison() != 0 {
                let (start, end) = super::replay::exposure(self.path, row)?;
                self.timeline_end = self.timeline_end.max(end);
                let run = HitRun {
                    ticks: start..end,
                    rate: row.rate,
                    pulse: row.poison(),
                    ident: row.ident(),
                };
                if run.collect(&mut self.hits, immune, checkpoint_fn).await? {
                    let c = shown.partition_point(|c| usize::from(c.intervals.1) <= index);
                    if shown
                        .get(c)
                        .is_some_and(|c| index >= usize::from(c.intervals.0))
                    {
                        self.crossing_pulses[c] = self.crossing_pulses[c].max(row.poison());
                    }
                    self.receipt.pulse = self.receipt.pulse.max(row.poison());
                }
            }
            checkpoint(checkpoint_fn).await;
        }
        Ok(())
    }

    async fn collect_live_threats<F, U>(
        &mut self,
        input: &RiskInput,
        tables: &CombatTables,
        immune: i32,
        checkpoint_fn: &mut F,
    ) -> Result<(), UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        for live in input.live_iter() {
            let npc = super::facts::effective_npc_row(live.ident, tables)
                .ok_or(UnknownWhy::AlreadyEngaged)?;
            let kind = KindRisk::from_npc(npc, tables);
            let end = super::timeline::attack_duration(&kind)?;
            self.timeline_end = self.timeline_end.max(end);
            let due = live.due().map(|tick| tick.wrapping_sub(input.tick));
            if let Some(tick) = due {
                self.timeline_end = self.timeline_end.max(i32::from(tick) + 1);
            }
            if kind.poison != 0 {
                let queued_hit = due.filter(|&tick| i32::from(tick) > immune);
                if let Some(tick) = queued_hit {
                    push(
                        &mut self.hits,
                        Application::hit(tick, kind.poison, live.ident),
                    )?;
                }
                let run = HitRun {
                    ticks: 0..end,
                    rate: live.rate,
                    pulse: kind.poison,
                    ident: live.ident,
                };
                if run.collect(&mut self.hits, immune, checkpoint_fn).await? || queued_hit.is_some()
                {
                    self.receipt.pulse = self.receipt.pulse.max(kind.poison);
                }
            }
            checkpoint(checkpoint_fn).await;
        }
        Ok(())
    }

    async fn collect_unpoisoned_tail<F, U>(
        &mut self,
        plan: &RoutePlan,
        checkpoint_fn: &mut F,
    ) -> Result<(), UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        if !self.hits.is_empty() {
            // A non-poisonous attack can still extend the interval over which
            // the account and content share their poison timer.
            for row in plan.intervals.iter().filter(|row| row.poison() == 0) {
                self.timeline_end = self.timeline_end.max(self.path.interval_end_tick(row)?);
                checkpoint(checkpoint_fn).await;
            }
        }
        Ok(())
    }

    pub(super) async fn charge<F, U>(
        &self,
        account: u8,
        first_account_mark: u16,
        checkpoint_fn: &mut F,
    ) -> Result<Charge, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        if self.hits.is_empty() {
            // Keep the existing account-only schedule, including its attack tail.
            return Ok(Charge {
                account,
                first_periodic: (account != 0).then_some(first_account_mark),
                ..Charge::default()
            });
        }
        let last = u16::try_from(self.timeline_end).map_err(|_| UnknownWhy::Overflow)?;
        let arrival = u16::try_from(self.path.ticks()).map_err(|_| UnknownWhy::Overflow)?;
        let mut ends = [0; MAX_PHASE_LEGS];
        let mut len = 0;
        let mut elapsed = 0i32;
        let mut boundary = 0;
        for leg in projected_legs(self.path.view()) {
            match leg {
                PathLeg::Walk(tiles) => elapsed += walk_ticks(tiles.len())?,
                PathLeg::Hold { ticks, .. } => {
                    elapsed += ticks;
                    if elapsed > boundary && elapsed < i32::from(last) {
                        ends[len] = elapsed as u16;
                        len += 1;
                        boundary = elapsed;
                    }
                }
            }
        }
        ends[len] = last;
        compose(
            &self.hits,
            &ends[..=len],
            arrival,
            account,
            first_account_mark == 0,
            checkpoint_fn,
        )
        .await
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Score {
    damage: u32,
    first_mark: Option<Reverse<u16>>,
}

#[derive(Clone, Copy, Default)]
struct State {
    value: u16,
    queued: u8,
    source: i32,
    score: Score,
}

impl State {
    fn apply(&mut self, hit: &Application) {
        if hit.value > self.value {
            self.value = hit.value;
            self.source = hit.ident;
        }
    }

    fn deliver(&mut self, tick: u16, amount: u8) -> Option<Mark> {
        if amount == 0 {
            return None;
        }
        self.score.damage += u32::from(amount);
        self.score.first_mark.get_or_insert(Reverse(tick));
        Some(Mark { tick, amount })
    }

    fn key(self) -> u16 {
        // A nonzero queued mark was fired on the preceding tick. Its amount
        // is max(account, ceil((v+1)/5)), including v=0 (fire at zero or one).
        2 * self.value + u16::from(self.queued != 0)
    }
}

#[derive(Clone, Copy)]
struct Leg<'a> {
    start: u16,
    end: u16,
    hits: &'a [Application],
    last: bool,
}

impl Leg<'_> {
    fn replay(
        self,
        mut state: State,
        arrival: u16,
        phase: u8,
        account: u8,
        mut emit: impl FnMut(Mark) -> Result<(), UnknownWhy>,
    ) -> Result<(State, (u16, i32)), UnknownWhy> {
        let queued = std::mem::take(&mut state.queued);
        if let Some(mark) = state.deliver(self.start, queued) {
            emit(mark)?;
        }
        let mut hits = self.hits.iter().peekable();
        let arrival = if self.last { arrival } else { self.end };
        let mut at_arrival = None;
        let first_fire = i32::from(self.start) + i32::from(phase) - 1;
        for fire in (first_fire..i32::from(self.end)).step_by(POISON_PERIOD as usize) {
            let fire = fire as u16;
            // Capture the arrival value before firing in that tick. Attacks
            // in the tail still share this leg's phase and contribute damage.
            if fire >= arrival && at_arrival.is_none() {
                apply_hits_through(&mut state, &mut hits, arrival);
                at_arrival = Some((state.value, state.source));
            }
            apply_hits_through(&mut state, &mut hits, fire);
            let amount = account.max(pulse(state.value));
            state.value = state.value.saturating_sub(1);
            let mark = fire + 1;
            if !self.last && mark == self.end {
                state.queued = amount;
            } else {
                if let Some(mark) = state.deliver(mark, amount) {
                    emit(mark)?;
                }
            }
        }
        let at_arrival = at_arrival.unwrap_or_else(|| {
            apply_hits_through(&mut state, &mut hits, arrival);
            (state.value, state.source)
        });
        Ok((state, at_arrival))
    }
}

/// Apply every hit at or before `tick`, in order, to the running state.
fn apply_hits_through(
    state: &mut State,
    hits: &mut std::iter::Peekable<std::slice::Iter<'_, Application>>,
    tick: u16,
) {
    while let Some(hit) = hits.next_if(|hit| hit.tick <= tick) {
        state.apply(hit);
    }
}

struct Legs<'a> {
    remaining: &'a [Application],
    ends: &'a [u16],
    start: u16,
    index: usize,
}

fn legs<'a>(hits: &'a [Application], ends: &'a [u16]) -> Legs<'a> {
    Legs {
        remaining: hits,
        ends,
        start: 0,
        index: 0,
    }
}

impl<'a> Iterator for Legs<'a> {
    type Item = Leg<'a>;

    fn next(&mut self) -> Option<Leg<'a>> {
        let &end = self.ends.get(self.index)?;
        let last = self.index + 1 == self.ends.len();
        let count = if last {
            self.remaining.len()
        } else {
            self.remaining.partition_point(|hit| hit.tick < end)
        };
        let (current, later) = self.remaining.split_at(count);
        self.remaining = later;
        let leg = Leg {
            start: self.start,
            end,
            hits: current,
            last,
        };
        self.start = end;
        self.index += 1;
        Some(leg)
    }
}

#[derive(Clone, Copy, Default)]
struct Via {
    parent: u16,
    phase: u8,
}

#[derive(Clone, Copy, Default)]
struct Label {
    state: State,
    via: Via,
}

struct Trace {
    key: u16,
    via: Via,
}

/// Keep the highest cumulative score for each distinct outgoing value and
/// pending mark. Backtrack the winning phases, then emit only their marks.
pub(super) async fn compose<F, U>(
    hits: &[Application],
    ends: &[u16],
    arrival: u16,
    account: u8,
    queued_account: bool,
    checkpoint_fn: &mut F,
) -> Result<Charge, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let stride = 2
        * (1 + hits
            .iter()
            .map(|hit| usize::from(hit.value))
            .max()
            .unwrap_or(0));
    let root = [Some(Label::default())];
    let mut current = Vec::<Option<Label>>::new();
    let mut next = Vec::new();
    let mut trace = Vec::new();
    let mut offsets = [0; MAX_PHASE_LEGS];
    let mut search = Compose {
        arrival,
        account,
        queued_account,
        winner: None,
        residual: (0, 0),
    };
    for (index, leg) in legs(hits, ends).enumerate() {
        let incoming = if index == 0 { &root[..] } else { &current };
        if !leg.last {
            // Allocate dense scratch only at a real transport boundary.
            next.resize(stride, None);
            next.fill(None);
        }
        search
            .relax(leg, index == 0, incoming, &mut next, checkpoint_fn)
            .await?;
        if !leg.last {
            record_layer(&mut trace, &next)?;
            offsets[index + 1] = trace.len();
            std::mem::swap(&mut current, &mut next);
        }
    }
    let winner = search.winner.ok_or(UnknownWhy::Overflow)?;
    let phases = backtrack_phases(&trace, &offsets, winner.via, ends.len());
    let marks = search
        .replay_marks(hits, ends, &phases, checkpoint_fn)
        .await?;
    Ok(Charge {
        marks,
        residual: (search.residual.0 != 0).then_some(search.residual),
        account,
        first_periodic: None,
    })
}

/// The forward search's running state: the best final-leg label and the
/// residual, plus the boundary inputs every leg replays with.
struct Compose {
    arrival: u16,
    account: u8,
    queued_account: bool,
    winner: Option<Label>,
    residual: (u16, i32),
}

impl Compose {
    /// Advance every incoming phase state through one leg. An interior leg
    /// keeps the best label per outgoing key in `next`; the final leg keeps
    /// the single winner and the residual.
    async fn relax<F, U>(
        &mut self,
        leg: Leg<'_>,
        first: bool,
        incoming: &[Option<Label>],
        next: &mut [Option<Label>],
        checkpoint_fn: &mut F,
    ) -> Result<(), UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        for (key, label) in incoming.iter().enumerate() {
            let Some(label) = label else {
                continue;
            };
            for phase in 1..=POISON_PERIOD as u8 {
                let mut state = label.state;
                // An account mark already due at capture came from a
                // preceding fire whose residue is the last one.
                if self.queued_account && first && i32::from(phase) == POISON_PERIOD {
                    state.queued = self.account;
                }
                let (state, at_arrival) =
                    leg.replay(state, self.arrival, phase, self.account, |_| Ok(()))?;
                let via = Via {
                    parent: key as u16,
                    phase,
                };
                let best = if leg.last {
                    if at_arrival.0 > self.residual.0 {
                        self.residual = at_arrival;
                    }
                    &mut self.winner
                } else {
                    &mut next[usize::from(state.key())]
                };
                if best.is_none_or(|best| state.score > best.state.score) {
                    *best = Some(Label { state, via });
                }
                checkpoint(checkpoint_fn).await;
            }
        }
        Ok(())
    }

    /// Replay the winning phases leg by leg and collect the marks they emit.
    async fn replay_marks<F, U>(
        &self,
        hits: &[Application],
        ends: &[u16],
        phases: &[u8; MAX_PHASE_LEGS],
        checkpoint_fn: &mut F,
    ) -> Result<Vec<Mark>, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let mut state = State::default();
        if self.queued_account && i32::from(phases[0]) == POISON_PERIOD {
            state.queued = self.account;
        }
        let mut marks = Vec::new();
        for (leg, phase) in legs(hits, ends).zip(phases.iter().copied()) {
            state = leg
                .replay(state, self.arrival, phase, self.account, |mark| {
                    push(&mut marks, mark)
                })?
                .0;
            checkpoint(checkpoint_fn).await;
        }
        Ok(marks)
    }
}

/// Append one interior layer's live rows to the backtracking trace.
fn record_layer(trace: &mut Vec<Trace>, layer: &[Option<Label>]) -> Result<(), UnknownWhy> {
    for (key, label) in layer.iter().enumerate() {
        if let Some(label) = label {
            push(
                trace,
                Trace {
                    key: key as u16,
                    via: label.via,
                },
            )?;
        }
    }
    Ok(())
}

/// Walk the winning predecessor chain back through every leg and return each
/// leg's phase.
fn backtrack_phases(
    trace: &[Trace],
    offsets: &[usize; MAX_PHASE_LEGS],
    winner: Via,
    leg_count: usize,
) -> [u8; MAX_PHASE_LEGS] {
    let mut via = winner;
    let mut phases = [0; MAX_PHASE_LEGS];
    for index in (0..leg_count).rev() {
        phases[index] = via.phase;
        if index > 0 {
            let layer = &trace[offsets[index - 1]..offsets[index]];
            via = layer[layer
                .binary_search_by_key(&via.parent, |step| step.key)
                .expect("winning predecessor was retained")]
            .via;
        }
    }
    phases
}
