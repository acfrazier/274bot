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
pub(super) const PREFIX_SCRATCH_HEAP_BYTES: usize = 2 * MAX_STATES * size_of::<Option<State>>()
    + 2 * MAX_STATES * size_of::<u16>()
    + (u16::MAX as usize + 1) * size_of::<u32>()
    + MAX_EVENTS * size_of::<Mark>();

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
    pub(super) fn tick(&self) -> u16 {
        self.tick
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
        let shown = &plan.crossings[..plan.crossings.len().min(MAX_DISPLAY_ROWS)];
        for (index, row) in plan.intervals.iter().enumerate() {
            if row.poison() != 0 {
                let (start, end) = super::replay::exposure(path, row)?;
                exposure.timeline_end = exposure.timeline_end.max(end);
                let run = HitRun {
                    ticks: start..end,
                    rate: row.rate,
                    pulse: row.poison(),
                    ident: row.ident(),
                };
                if run
                    .collect(&mut exposure.hits, immune, checkpoint_fn)
                    .await?
                {
                    let c = shown.partition_point(|c| usize::from(c.intervals.1) <= index);
                    if shown
                        .get(c)
                        .is_some_and(|c| index >= usize::from(c.intervals.0))
                    {
                        exposure.crossing_pulses[c] = exposure.crossing_pulses[c].max(row.poison());
                    }
                    exposure.receipt.pulse = exposure.receipt.pulse.max(row.poison());
                }
            }
            checkpoint(checkpoint_fn).await;
        }
        for live in input.live_iter() {
            let npc = super::facts::effective_npc_row(live.ident, tables)
                .ok_or(UnknownWhy::AlreadyEngaged)?;
            let kind = KindRisk::from_npc(npc, tables);
            let end = super::timeline::attack_duration(&kind)?;
            exposure.timeline_end = exposure.timeline_end.max(end);
            let due = live.due().map(|tick| tick.wrapping_sub(input.tick));
            if let Some(tick) = due {
                exposure.timeline_end = exposure.timeline_end.max(i32::from(tick) + 1);
            }
            if kind.poison != 0 {
                let queued_hit = due.filter(|&tick| i32::from(tick) > immune);
                if let Some(tick) = queued_hit {
                    push(
                        &mut exposure.hits,
                        Application::hit(tick, kind.poison, live.ident),
                    )?;
                }
                let run = HitRun {
                    ticks: 0..end,
                    rate: live.rate,
                    pulse: kind.poison,
                    ident: live.ident,
                };
                if run
                    .collect(&mut exposure.hits, immune, checkpoint_fn)
                    .await?
                    || queued_hit.is_some()
                {
                    exposure.receipt.pulse = exposure.receipt.pulse.max(kind.poison);
                }
            }
            checkpoint(checkpoint_fn).await;
        }
        if !exposure.hits.is_empty() {
            // A non-poisonous attack can still extend the interval over which
            // the account and content share their poison timer.
            for row in plan.intervals.iter().filter(|row| row.poison() == 0) {
                exposure.timeline_end = exposure.timeline_end.max(path.interval_end_tick(row)?);
                checkpoint(checkpoint_fn).await;
            }
        }
        exposure.hits.sort_unstable_by_key(|hit| hit.tick);
        exposure.receipt.first_hit = exposure.hits.first().map(|hit| hit.tick);
        Ok(exposure)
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
        let mut apply_through = |state: &mut State, tick| {
            while let Some(hit) = hits.next_if(|hit| hit.tick <= tick) {
                state.apply(hit);
            }
        };
        let arrival = if self.last { arrival } else { self.end };
        let mut at_arrival = None;
        let first_fire = i32::from(self.start) + i32::from(phase) - 1;
        for fire in (first_fire..i32::from(self.end)).step_by(POISON_PERIOD as usize) {
            let fire = fire as u16;
            // Capture the arrival value before firing in that tick. Attacks
            // in the tail still share this leg's phase and contribute damage.
            if fire >= arrival && at_arrival.is_none() {
                apply_through(&mut state, arrival);
                at_arrival = Some((state.value, state.source));
            }
            apply_through(&mut state, fire);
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
            apply_through(&mut state, arrival);
            (state.value, state.source)
        });
        Ok((state, at_arrival))
    }
    async fn replay_prefix<F, U>(
        self,
        mut state: State,
        phase: u8,
        account: u8,
        work: &mut super::fire::Work,
        checkpoint_fn: &mut F,
        mut emit: impl FnMut(Mark, u32) -> Result<(), UnknownWhy>,
    ) -> Result<State, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        prefix_visit(work, checkpoint_fn, 1).await?;
        let queued = std::mem::take(&mut state.queued);
        if let Some(mark) = state.deliver(self.start, queued) {
            emit(mark, state.score.damage)?;
        }

        let mut hit_index = 0;
        let mut fire = i32::from(self.start) + i32::from(phase) - 1;
        while fire < i32::from(self.end) {
            while hit_index < self.hits.len() && i32::from(self.hits[hit_index].tick) <= fire {
                state.apply(&self.hits[hit_index]);
                hit_index += 1;
                prefix_visit(work, checkpoint_fn, 1).await?;
            }

            let amount = account.max(pulse(state.value));
            state.value = state.value.saturating_sub(1);
            let mark = u16::try_from(fire + 1).map_err(|_| UnknownWhy::Overflow)?;
            if !self.last && mark == self.end {
                state.queued = amount;
            } else if let Some(mark) = state.deliver(mark, amount) {
                emit(mark, state.score.damage)?;
            }
            prefix_visit(work, checkpoint_fn, 1).await?;
            fire += POISON_PERIOD;
        }
        while hit_index < self.hits.len() && self.hits[hit_index].tick <= self.end {
            state.apply(&self.hits[hit_index]);
            hit_index += 1;
            prefix_visit(work, checkpoint_fn, 1).await?;
        }
        Ok(state)
    }
}

fn legs<'a>(hits: &'a [Application], ends: &'a [u16]) -> impl Iterator<Item = Leg<'a>> {
    let mut remaining = hits;
    let mut start = 0;
    ends.iter().enumerate().map(move |(index, &end)| {
        let last = index + 1 == ends.len();
        let count = if last {
            remaining.len()
        } else {
            remaining.partition_point(|hit| hit.tick < end)
        };
        let (current, later) = remaining.split_at(count);
        remaining = later;
        let leg = Leg {
            start,
            end,
            hits: current,
            last,
        };
        start = end;
        leg
    })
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
    let mut winner: Option<Label> = None;
    let mut residual = (0, 0);
    for (index, leg) in legs(hits, ends).enumerate() {
        let incoming = if index == 0 { &root[..] } else { &current };
        if !leg.last {
            // Allocate dense scratch only at a real transport boundary.
            next.resize(stride, None);
            next.fill(None);
        }
        for (key, label) in incoming
            .iter()
            .enumerate()
            .filter_map(|(i, label)| label.map(|label| (i, label)))
        {
            for phase in 1..=POISON_PERIOD as u8 {
                let mut state = label.state;
                // An account mark already due at capture came from a
                // preceding fire whose residue is the last one.
                if queued_account && index == 0 && i32::from(phase) == POISON_PERIOD {
                    state.queued = account;
                }
                let (state, at_arrival) = leg.replay(state, arrival, phase, account, |_| Ok(()))?;
                let via = Via {
                    parent: key as u16,
                    phase,
                };
                let best = if leg.last {
                    if at_arrival.0 > residual.0 {
                        residual = at_arrival;
                    }
                    &mut winner
                } else {
                    &mut next[usize::from(state.key())]
                };
                if best.is_none_or(|best| state.score > best.state.score) {
                    *best = Some(Label { state, via });
                }
                checkpoint(checkpoint_fn).await;
            }
        }
        if !leg.last {
            for (key, label) in next.iter().enumerate() {
                if let Some(label) = label {
                    push(
                        &mut trace,
                        Trace {
                            key: key as u16,
                            via: label.via,
                        },
                    )?;
                }
            }
            offsets[index + 1] = trace.len();
            std::mem::swap(&mut current, &mut next);
        }
    }
    let mut via = winner.ok_or(UnknownWhy::Overflow)?.via;
    let mut phases = [0; MAX_PHASE_LEGS];
    for index in (0..ends.len()).rev() {
        phases[index] = via.phase;
        if index > 0 {
            let layer = &trace[offsets[index - 1]..offsets[index]];
            via = layer[layer
                .binary_search_by_key(&via.parent, |step| step.key)
                .expect("winning predecessor was retained")]
            .via;
        }
    }
    let mut state = State::default();
    if queued_account && i32::from(phases[0]) == POISON_PERIOD {
        state.queued = account;
    }
    let mut marks = Vec::new();
    for (leg, phase) in legs(hits, ends).zip(phases) {
        state = leg
            .replay(state, arrival, phase, account, |mark| {
                push(&mut marks, mark)
            })?
            .0;
        checkpoint(checkpoint_fn).await;
    }
    Ok(Charge {
        marks,
        residual: (residual.0 != 0).then_some(residual),
        account,
        first_periodic: None,
    })
}

async fn prefix_visit<F, U>(
    work: &mut super::fire::Work,
    checkpoint_fn: &mut F,
    visits: usize,
) -> Result<(), UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    work.charge(visits)?;
    checkpoint(checkpoint_fn).await;
    Ok(())
}

/// The same two frontiers and output buffer serve every landing-time pass.
#[derive(Default)]
pub(super) struct PrefixScratch {
    current: Vec<Option<State>>,
    next: Vec<Option<State>>,
    current_keys: Vec<u16>,
    next_keys: Vec<u16>,
    best_at_tick: Vec<u32>,
    marks: Vec<Mark>,
}

/// Return the first differences of maximum cumulative damage at every tick.
/// The state key is exact for fixed `account`: a nonzero queued mark's amount
/// is determined by the outgoing value, while the extra bit distinguishes
/// that pending mark from no mark.
pub(super) async fn prefix_marks<'s, F, U>(
    hits: &[Application],
    ends: &[u16],
    account: u8,
    queued_account: bool,
    scratch: &'s mut PrefixScratch,
    work: &mut super::fire::Work,
    checkpoint_fn: &mut F,
) -> Result<&'s [Mark], UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let Some(&last) = ends.last() else {
        return Err(UnknownWhy::MissingFacts);
    };
    if ends.len() > MAX_PHASE_LEGS || hits.len() > MAX_EVENTS {
        return Err(UnknownWhy::Overflow);
    }
    if account == 0 && hits.is_empty() {
        return Ok(&[]);
    }

    let PrefixScratch {
        current,
        next,
        current_keys,
        next_keys,
        best_at_tick,
        marks,
    } = scratch;
    if current.is_empty() {
        work.charge(2 * MAX_STATES)?;
        current
            .try_reserve_exact(MAX_STATES)
            .map_err(|_| UnknownWhy::Overflow)?;
        current.resize(MAX_STATES, None);
        next.try_reserve_exact(MAX_STATES)
            .map_err(|_| UnknownWhy::Overflow)?;
        next.resize(MAX_STATES, None);
        current_keys
            .try_reserve_exact(MAX_STATES)
            .map_err(|_| UnknownWhy::Overflow)?;
        next_keys
            .try_reserve_exact(MAX_STATES)
            .map_err(|_| UnknownWhy::Overflow)?;
    }
    work.charge(current_keys.len() + next_keys.len())?;
    for key in current_keys.drain(..) {
        current[usize::from(key)] = None;
    }
    for key in next_keys.drain(..) {
        next[usize::from(key)] = None;
    }
    let tick_count = usize::from(last) + 1;
    let additional = tick_count.saturating_sub(best_at_tick.len());
    work.charge(additional)?;
    best_at_tick
        .try_reserve_exact(additional)
        .map_err(|_| UnknownWhy::Overflow)?;
    best_at_tick.resize(tick_count, 0);
    marks.clear();

    current[0] = Some(State::default());
    current_keys.push(0);
    let scratch_without_marks = current.capacity() * size_of::<Option<State>>()
        + next.capacity() * size_of::<Option<State>>()
        + current_keys.capacity() * size_of::<u16>()
        + next_keys.capacity() * size_of::<u16>()
        + best_at_tick.capacity() * size_of::<u32>();
    work.note_scratch(scratch_without_marks + marks.capacity() * size_of::<Mark>());

    let mut prefix_max = 0u32;
    for (index, leg) in legs(hits, ends).enumerate() {
        prefix_visit(work, checkpoint_fn, 1).await?;
        if !leg.last {
            let mut stale = 0;
            while stale < next_keys.len() {
                next[usize::from(next_keys[stale])] = None;
                stale += 1;
                prefix_visit(work, checkpoint_fn, 1).await?;
            }
            next_keys.clear();
        }

        let mut source = 0;
        while source < current_keys.len() {
            let state_index = usize::from(current_keys[source]);
            let incoming = current[state_index].ok_or(UnknownWhy::Overflow)?;
            source += 1;
            for phase in 1..=POISON_PERIOD as u8 {
                prefix_visit(work, checkpoint_fn, 1).await?;
                let mut state = incoming;
                if queued_account && index == 0 && i32::from(phase) == POISON_PERIOD {
                    state.queued = account;
                }
                state = leg
                    .replay_prefix(
                        state,
                        phase,
                        account,
                        work,
                        checkpoint_fn,
                        |mark, damage| {
                            let slot = &mut best_at_tick[usize::from(mark.tick)];
                            *slot = (*slot).max(damage);
                            Ok(())
                        },
                    )
                    .await?;

                if !leg.last {
                    let next_index = usize::from(state.key());
                    if next_index >= next.len() {
                        return Err(UnknownWhy::Overflow);
                    }
                    match next[next_index] {
                        Some(best) if best.score.damage >= state.score.damage => {}
                        Some(_) => next[next_index] = Some(state),
                        None => {
                            next[next_index] = Some(state);
                            next_keys.push(next_index as u16);
                        }
                    }
                }
            }
        }

        let mut tick = usize::from(leg.start);
        let end = usize::from(leg.end);
        while tick <= end {
            prefix_visit(work, checkpoint_fn, 1).await?;
            let attainable = best_at_tick[tick];
            if attainable > prefix_max {
                let mut increment = attainable - prefix_max;
                if marks.capacity() == 0 {
                    marks
                        .try_reserve_exact(MAX_EVENTS)
                        .map_err(|_| UnknownWhy::Overflow)?;
                    work.note_scratch(scratch_without_marks + marks.capacity() * size_of::<Mark>());
                }
                while increment != 0 {
                    prefix_visit(work, checkpoint_fn, 1).await?;
                    let amount = increment.min(u32::from(u8::MAX)) as u8;
                    push(
                        marks,
                        Mark {
                            tick: tick as u16,
                            amount,
                        },
                    )?;
                    increment -= u32::from(amount);
                }
                prefix_max = attainable;
            }
            best_at_tick[tick] = 0;
            tick += 1;
        }

        if !leg.last {
            std::mem::swap(current, next);
            std::mem::swap(current_keys, next_keys);
        }
    }
    Ok(marks)
}

#[cfg(test)]
mod prefix_tests {
    use super::*;

    fn compute(
        hits: &[Application],
        ends: &[u16],
        account: u8,
        queued_account: bool,
    ) -> Result<Vec<Mark>, UnknownWhy> {
        let mut work = super::super::fire::Work::default();
        let mut scratch = PrefixScratch::default();
        super::super::drive_synchronously(super::prefix_marks(
            hits,
            ends,
            account,
            queued_account,
            &mut scratch,
            &mut work,
            &mut || std::future::ready(()),
        ))
        .map(<[Mark]>::to_vec)
    }

    fn oracle_prefix(
        hits: &[Application],
        ends: &[u16],
        account: u8,
        phases: &[u8],
        queued_account: bool,
    ) -> Vec<u32> {
        assert_eq!(phases.len(), ends.len());
        let last = usize::from(*ends.last().unwrap());
        let mut per_tick = vec![0; last + 1];
        let mut state = State::default();
        for (index, leg) in legs(hits, ends).enumerate() {
            if index == 0 && queued_account && phases[index] == POISON_PERIOD as u8 {
                state.queued = account;
            }
            let (next, _) = leg
                .replay(state, last as u16, phases[index], account, |mark| {
                    let slot = &mut per_tick[usize::from(mark.tick)];
                    *slot += u32::from(mark.amount);
                    Ok(())
                })
                .unwrap();
            state = next;
        }
        let mut cumulative = 0;
        for amount in &mut per_tick {
            cumulative += *amount;
            *amount = cumulative;
        }
        per_tick
    }

    fn pairs(marks: &[Mark]) -> Vec<(u16, u8)> {
        marks.iter().map(|mark| (mark.tick, mark.amount)).collect()
    }

    fn first_differences(prefixes: &[u32]) -> Vec<(u16, u8)> {
        let mut out = Vec::new();
        let mut previous = 0;
        for (tick, &cumulative) in prefixes.iter().enumerate() {
            let mut difference = cumulative - previous;
            while difference != 0 {
                let amount = difference.min(u32::from(u8::MAX)) as u8;
                out.push((tick as u16, amount));
                difference -= u32::from(amount);
            }
            previous = cumulative;
        }
        out
    }

    #[test]
    fn prefix_matches_all_astra_phase_pairs_and_keeps_both_tradeoffs() {
        let hits = [Application::hit(0, 11, 191), Application::hit(160, 11, 191)];
        let ends = [170, 1_850];
        let mut tradeoffs = std::collections::BTreeSet::new();
        for phase in 1..=POISON_PERIOD as u8 {
            let leg = legs(&hits, &[170]).next().unwrap();
            let (state, residual) = leg
                .replay(State::default(), 170, phase, 0, |_| Ok(()))
                .unwrap();
            tradeoffs.insert((state.score.damage, residual.0));
        }
        assert!(tradeoffs.contains(&(66, 54)));
        assert!(tradeoffs.contains(&(65, 55)));

        let mut expected = vec![0; usize::from(*ends.last().unwrap()) + 1];
        for first in 1..=POISON_PERIOD as u8 {
            for second in 1..=POISON_PERIOD as u8 {
                let candidate = oracle_prefix(&hits, &ends, 0, &[first, second], false);
                for (best, damage) in expected.iter_mut().zip(candidate) {
                    *best = (*best).max(damage);
                }
            }
        }
        let actual = compute(&hits, &ends, 0, false).unwrap();
        assert_eq!(pairs(&actual), first_differences(&expected));
    }

    #[test]
    fn prefix_delivers_queued_mark_at_phase_boundary() {
        let hits = [Application::hit(29, 11, 191)];
        let actual = compute(&hits, &[30, 31], 0, false).unwrap();
        assert_eq!(pairs(&actual), [(30, 11), (31, 11)]);
    }

    #[test]
    fn prefix_clear_fast_path_and_event_overflow() {
        assert!(compute(&[], &[u16::MAX], 0, false).unwrap().is_empty());
        assert!(compute(&[], &[0], 0, false).unwrap().is_empty());
        assert_eq!(pairs(&compute(&[], &[0], 1, true).unwrap()), [(0, 1)]);
        assert!(matches!(
            compute(&[], &[u16::MAX], 1, false),
            Err(UnknownWhy::Overflow)
        ));
    }
}
