//! Comparison bound for armed walks. This never grants movement authority.
use super::consts::{DEATH_BOUND, LAG, MAX_EVENTS, PACE_AHEAD, PROJ_LAG};
use super::geometry::MAX_ROUTE_LEGS;
use super::odds::{Event, EventBuf, EventKind, HitChance, CELLS};
use super::poison::{self, Application};
use super::walk_net::{self, NetRoute};
use super::{Estimate, RouteAssessment, RoutePath, UnknownWhy, Verdict};
use crate::combat::threats::THREAT_TTL;
use api::condition::PoisonState;
use nav_planner::contract::{LegView, RouteView, TransportKind};
use std::future::Future;

/// Upper bound on the visits performed by one comparison or armed assessment.
pub const FIRE_WORK_BUDGET: usize = 2_000_000;
const CLOCK_CELLS: usize = u16::MAX as usize + 1;
pub(super) const SCRATCH_HEAP_BYTES: usize = CLOCK_CELLS
    * (size_of::<Window>() + size_of::<Floor>() + size_of::<u32>())
    + MAX_ROUTE_LEGS * (size_of::<Hold>() + size_of::<Window>() + 2 * size_of::<u16>())
    + size_of::<u16>()
    + MAX_EVENTS * (size_of::<Event>() + size_of::<Window>() + size_of::<Application>())
    + poison::PREFIX_SCRATCH_HEAP_BYTES;
const CHAIN_BYTES: usize = size_of::<Chain>();

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FireBounds {
    pub fire: f64,
    pub death_before_fire: f64,
    /// Upward-rounded sum, not an exact union. The two terms may overlap.
    pub sum: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FireCandidate {
    pub verdict: Verdict,
    pub bounds: Option<FireBounds>,
    /// Charged geometry, phase, and arithmetic visits (not elapsed ticks).
    pub visits: usize,
    /// Upper estimate of live scratch bytes, including the two HP rows.
    pub scratch_peak_bytes: usize,
}

impl FireCandidate {
    pub fn unavailable(why: UnknownWhy) -> Self {
        Self {
            verdict: Verdict::Unknown(why),
            bounds: None,
            visits: 0,
            scratch_peak_bytes: 0,
        }
    }
}

pub(super) struct Work {
    limit: usize,
    remaining: usize,
    scratch_base: usize,
    scratch_peak: usize,
}

impl Default for Work {
    fn default() -> Self {
        Self::new(FIRE_WORK_BUDGET)
    }
}

impl Work {
    pub(super) const fn new(limit: usize) -> Self {
        Self {
            limit,
            remaining: limit,
            scratch_base: 0,
            scratch_peak: 0,
        }
    }

    pub(super) fn charge(&mut self, visits: usize) -> Result<(), UnknownWhy> {
        if let Some(left) = self.remaining.checked_sub(visits) {
            self.remaining = left;
            Ok(())
        } else {
            self.remaining = 0;
            Err(UnknownWhy::Overflow)
        }
    }

    pub(super) const fn remaining(&self) -> usize {
        self.remaining
    }

    pub(super) fn note_scratch(&mut self, bytes: usize) {
        self.scratch_peak = self.scratch_peak.max(self.scratch_base + bytes);
    }

    fn set_base(&mut self, bytes: usize) {
        self.scratch_base = bytes;
        self.note_scratch(0);
    }
}

/// Dormancy is not a zero floor: a dormant observation must not absorb a
/// lethal shadow. An unbounded candidate absorbs every uncharged path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Floor {
    Dormant,
    At(u8),
    Unbounded,
}

pub(super) fn paced_floor(positions: impl Iterator<Item = Floor>) -> Floor {
    positions
        .take(usize::from(PACE_AHEAD) + 1)
        .max()
        .unwrap_or(Floor::Unbounded)
}

// All arithmetic below is on nonnegative quantities. Each rounded operation
// takes its next representable value (unless it is exact with a zero operand).
// No subtraction of accumulated mass and no display-rounding in the verdict.
fn plus(left: f64, right: f64) -> f64 {
    if left == 0.0 || right == 0.0 {
        left + right
    } else {
        (left + right).next_up()
    }
}

struct Chain {
    rows: [[f64; CELLS]; 2],
    hp: usize,
    active: usize,
    fire: f64,
}

impl Chain {
    fn new(hp: u8) -> Result<Self, UnknownWhy> {
        let hp = usize::from(hp);
        if hp >= CELLS {
            return Err(UnknownWhy::Overflow);
        }
        if hp == 0 {
            return Err(UnknownWhy::MissingFacts);
        }
        let mut rows = [[0.0; CELLS]; 2];
        rows[0][hp] = 1.0;
        Ok(Self {
            rows,
            hp,
            active: 0,
            fire: 0.0,
        })
    }

    fn reset(&mut self) {
        self.rows[self.active][..self.hp].fill(0.0);
        self.rows[self.active][self.hp] = 1.0;
        self.fire = 0.0;
    }

    fn apply(&mut self, event: Event, work: &mut Work) -> Result<(), UnknownWhy> {
        work.charge(1)?;
        let amount = usize::from(event.amount);
        let hit = event.hit.get();
        if amount == 0 || (event.kind == EventKind::Attack && hit == 0.0) {
            return Ok(());
        }
        let [first, second] = &mut self.rows;
        let (from, to) = if self.active == 0 {
            (first, second)
        } else {
            (second, first)
        };
        work.charge((self.hp + 1) * 2)?;
        to[..=self.hp].fill(0.0);
        to[0] = from[0]; // Preserve lethal shadow even if it cannot deal more damage.
        if event.kind == EventKind::Attack {
            if !(0.0..=1.0).contains(&hit) {
                return Err(UnknownWhy::MissingFacts);
            }
            let positive = (hit / (amount + 1) as f64).next_up();
            let zero = plus((1.0 - hit).next_up(), positive).min(1.0);
            for (hp, &mass) in from.iter().enumerate().take(self.hp + 1).skip(1) {
                if mass == 0.0 {
                    continue;
                }
                let positive_hp = hp.saturating_sub(1).min(amount);
                work.charge(positive_hp + 2)?;
                to[hp] = plus(to[hp], (mass * zero).next_up());
                for damage in 1..=positive_hp {
                    let cell = &mut to[hp - damage];
                    *cell = plus(*cell, (mass * positive).next_up());
                }
                if amount >= hp {
                    let lethal = (positive * (amount - hp + 1) as f64).next_up();
                    to[0] = plus(to[0], (mass * lethal).next_up());
                }
            }
        } else {
            for (hp, &mass) in from.iter().enumerate().take(self.hp + 1).skip(1) {
                let cell = &mut to[hp.saturating_sub(amount)];
                *cell = plus(*cell, mass);
            }
        }
        self.active ^= 1;
        Ok(())
    }

    fn test(&mut self, floor: Floor, work: &mut Work) -> Result<(), UnknownWhy> {
        let last = match floor {
            Floor::Dormant => return Ok(()),
            Floor::At(value) => usize::from(value).min(self.hp),
            Floor::Unbounded => self.hp,
        };
        work.charge(last + 1)?;
        for mass in &mut self.rows[self.active][..=last] {
            self.fire = plus(self.fire, std::mem::take(mass)).min(1.0);
        }
        if last == self.hp {
            // A full-floor test covers every original path, including ones
            // already absorbed. Express this exactly, not as rounded dust.
            self.fire = 1.0;
        }
        Ok(())
    }

    fn death(&self) -> f64 {
        self.rows[self.active][0].min(1.0)
    }
}

#[derive(Clone, Copy)]
struct Window {
    first: u16,
    last: u16,
}

impl Window {
    fn new(first: i32, last: i32) -> Result<Self, UnknownWhy> {
        let tick = |value| u16::try_from(value).map_err(|_| UnknownWhy::Overflow);
        Ok(Self {
            first: tick(first)?,
            last: tick(last)?,
        })
    }

    fn cells(self) -> std::ops::RangeInclusive<usize> {
        usize::from(self.first)..=usize::from(self.last)
    }

    fn raise(self, floors: &mut [Floor], floor: Floor, work: &mut Work) -> Result<(), UnknownWhy> {
        if floor != Floor::Dormant {
            work.charge(usize::from(self.last - self.first) + 1)?;
            for covered in &mut floors[self.cells()] {
                *covered = (*covered).max(floor);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Hold {
    at: u16,
    wait: Window,
}

struct Clock {
    points: Vec<Window>,
    holds: Vec<Hold>,
    end: u16,
}

impl Clock {
    async fn route<F, U>(
        path: RoutePath<'_>,
        hop_wait: u32,
        work: &mut Work,
        checkpoint: &mut F,
    ) -> Result<Self, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let view = path.view();
        let mut points = Vec::with_capacity(path.len());
        let mut holds = Vec::new();
        let mut early = 0i32;
        let mut late = 0i32;
        // V21 bounds each clock, not the sum of the clocks. Budget the first
        // target wait and its three scene-settle retries, another target
        // wait after approach, the approach and its one stun reissue, and
        // the interaction plus one open-loc reissue. Also cover the scene
        // settle and stun holds themselves. See traveller.rs (scene settle,
        // stun recovery) and traveller/transport_hop.rs (per-phase clocks).
        let wait = i32::try_from(hop_wait)
            .ok()
            .and_then(|n| n.checked_add(1))
            .and_then(|n| n.checked_mul(9))
            .and_then(|n| n.checked_add(3 * (2 + 1) + 11))
            .ok_or(UnknownWhy::Overflow)?;
        for (row, projected) in view.legs().zip(super::geometry::projected_legs(view)) {
            match projected {
                super::geometry::PathLeg::Walk(tiles) => {
                    work.charge(tiles.len())?;
                    for i in 0..tiles.len() {
                        // Anchor at the entry observation, before the first
                        // move. Both intermediate vertices of a run are in
                        // the windows, even if only the last is seen by the client.
                        points.push(Window::new(
                            early + i.div_ceil(2) as i32,
                            late + super::walk_ticks(i + 1)?,
                        )?);
                    }
                    late = late
                        .checked_add(super::walk_ticks(tiles.len())?)
                        .ok_or(UnknownWhy::Overflow)?;
                    early += tiles.len().saturating_sub(1).div_ceil(2) as i32;
                }
                super::geometry::PathLeg::Hold {
                    ticks, attached, ..
                } => {
                    work.charge(1)?;
                    // The V21 web retry can start a fresh clock on each failed
                    // cut. The closed web id is named in TransportEdge's
                    // slashable-web predicate. A risky walk needs a bound, not
                    // the packed nominal cost of that loop.
                    if let LegView::Transport(hop) = row {
                        if hop.kind() == TransportKind::Door && hop.loc_id() == 733 {
                            return Err(UnknownWhy::InputLock);
                        }
                    }
                    late = late
                        .checked_add(wait.max(ticks))
                        .ok_or(UnknownWhy::Overflow)?;
                    let span = Window::new(early, late)?;
                    let at = if attached {
                        let point = points.last_mut().ok_or(UnknownWhy::Overflow)?;
                        point.last = span.last;
                        points.len() - 1
                    } else {
                        points.push(span);
                        points.len() - 1
                    };
                    holds.push(Hold {
                        at: at as u16,
                        wait: span,
                    });
                }
            }
            super::checkpoint(checkpoint).await;
            work.note_scratch(
                points.capacity() * size_of::<Window>() + holds.capacity() * size_of::<Hold>(),
            );
        }
        Ok(Self {
            points,
            holds,
            end: Window::new(early, late)?.last,
        })
    }

    fn exposure(&self, row: super::ZoneInterval) -> Result<Window, UnknownWhy> {
        let start = self
            .points
            .get(usize::from(row.a))
            .ok_or(UnknownWhy::Overflow)?
            .first;
        let end = self
            .points
            .get(usize::from(row.b))
            .ok_or(UnknownWhy::Overflow)?
            .last;
        Window::new(
            i32::from(start),
            i32::from(end) + if row.ap() { PROJ_LAG } else { 0 },
        )
    }

    fn bytes(&self) -> usize {
        self.points.capacity() * size_of::<Window>() + self.holds.capacity() * size_of::<Hold>()
    }
}

struct Schedule {
    events: EventBuf,
    pursuit: Vec<Window>,
    hits: Vec<Application>,
    last: u16,
    peak_pulse: u8,
}

impl Schedule {
    fn new(last: u16) -> Self {
        Self {
            events: EventBuf::new(),
            pursuit: Vec::new(),
            hits: Vec::new(),
            last,
            peak_pulse: 0,
        }
    }

    fn event(
        &mut self,
        kind: EventKind,
        hit: HitChance,
        amount: u8,
        tick: u16,
        work: &mut Work,
    ) -> Result<(), UnknownWhy> {
        work.charge(1)?;
        if amount != 0 {
            self.events.push(Event {
                tick,
                kind,
                amount,
                hit,
            })?;
        }
        Ok(())
    }

    fn opportunities(
        &mut self,
        window: Window,
        event: Event,
        rate: u8,
        work: &mut Work,
    ) -> Result<(), UnknownWhy> {
        if rate == 0 {
            return Err(UnknownWhy::MissingFacts);
        }
        self.last = self.last.max(window.last);
        for tick in (window.first..=window.last).step_by(usize::from(rate)) {
            self.event(event.kind, event.hit, event.amount, tick, work)?;
        }
        Ok(())
    }

    fn pursue(&mut self, window: Window, work: &mut Work) -> Result<(), UnknownWhy> {
        let grew = self.pursuit.len() == self.pursuit.capacity();
        bounded_push(&mut self.pursuit, window)?;
        if grew {
            work.note_scratch(self.bytes());
        }
        Ok(())
    }

    fn applications(
        &mut self,
        window: Window,
        pulse: u8,
        ident: i32,
        immune: i32,
        work: &mut Work,
    ) -> Result<(), UnknownWhy> {
        if pulse == 0 {
            return Ok(());
        }
        // An opportunity can be placed early for damage coupling. For poison
        // a late application can leave a higher residual. Refresh on every
        // possible application tick, not just on the earliest opportunities.
        for tick in window.first..=window.last {
            work.charge(1)?;
            if i32::from(tick) > immune {
                let grew = self.hits.len() == self.hits.capacity();
                bounded_push(&mut self.hits, Application::hit(tick, pulse, ident))?;
                if grew {
                    work.note_scratch(self.bytes());
                }
                self.peak_pulse = self.peak_pulse.max(pulse);
            }
        }
        Ok(())
    }

    fn bytes(&self) -> usize {
        MAX_EVENTS * size_of::<Event>()
            + self.pursuit.capacity() * size_of::<Window>()
            + self.hits.capacity() * size_of::<Application>()
    }
}

fn bounded_push<T>(buf: &mut Vec<T>, value: T) -> Result<(), UnknownWhy> {
    if buf.len() == MAX_EVENTS {
        return Err(UnknownWhy::Overflow);
    }
    if buf.len() == buf.capacity() {
        buf.try_reserve_exact(buf.len().clamp(4, MAX_EVENTS - buf.len()))
            .map_err(|_| UnknownWhy::Overflow)?;
    }
    buf.push(value);
    Ok(())
}

async fn schedule<F, U>(
    clock: &Clock,
    context: &Estimate<'_>,
    route: NetRoute<'_>,
    work: &mut Work,
    checkpoint: &mut F,
) -> Result<Schedule, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let input = &route.assessment.input;
    let mut model = Schedule::new(clock.end);
    work.note_scratch(model.bytes());
    let immune = poison::immune_through(input);
    let zero = HitChance::ceil_from(0.0);
    for &row in &route.assessment.plan.intervals {
        work.charge(1)?;
        let window = clock.exposure(row)?;
        if row.hazard() {
            model.event(EventKind::Certain, zero, row.max_hit, window.first, work)?;
        } else {
            let (kind, hit, rate) =
                super::timeline::kind_attack(&row, input, context.risks, context.combat)?;
            // The static mask is not an observed release of the actor.
            // Retain a pursuit tail like a threat already engaged on entry,
            // then retain its observation until the live record can expire.
            // A future retained target has no guaranteed observed footprint
            // or retired impact debt. A static spawn mask cannot certify that
            // state as a finite live corridor.
            let attack_end = i32::from(window.last) + i32::from(row.r) * 2 + LAG;
            let damage_window = Window::new(i32::from(window.first), attack_end)?;
            model.opportunities(
                damage_window,
                Event {
                    tick: 0,
                    amount: row.max_hit,
                    kind,
                    hit: hit.guard_analytic(),
                },
                rate,
                work,
            )?;
            let pursuit = Window::new(i32::from(window.first), attack_end + i32::from(THREAT_TTL))?;
            model.last = model.last.max(pursuit.last);
            model.pursue(pursuit, work)?;
            if input.map_members() {
                model.applications(damage_window, row.poison(), row.ident(), immune, work)?;
            }
        }
        super::checkpoint(checkpoint).await;
    }
    for live in input.live_iter() {
        work.charge(1)?;
        let info = context
            .risks
            .npc(live.ident)
            .ok_or(UnknownWhy::AlreadyEngaged)?;
        let last = super::timeline::attack_duration(info)?;
        let window = Window::new(0, last - 1)?;
        let (kind, hit) = if info.shared_attack() {
            (
                EventKind::Attack,
                super::timeline::npc_hit(live.ident, info.attack_roll, input, context.combat)?,
            )
        } else {
            (EventKind::Certain, zero)
        };
        let maximum = live.max_hit.max(info.max_hit);
        model.opportunities(
            window,
            Event {
                tick: 0,
                amount: maximum,
                kind,
                hit: hit.guard_analytic(),
            },
            live.rate.min(info.rate),
            work,
        )?;
        let due = live.due().map(|tick| tick.wrapping_sub(input.tick));
        if let Some(due) = due {
            model.event(EventKind::Certain, zero, maximum, due, work)?;
            if input.map_members() {
                model.applications(
                    Window {
                        first: due,
                        last: due,
                    },
                    info.poison,
                    live.ident,
                    immune,
                    work,
                )?;
            }
        }
        let last = i32::from(due.unwrap_or(0)).max(last) + LAG + i32::from(THREAT_TTL);
        let pursuit = Window::new(0, last)?;
        model.pursue(pursuit, work)?;
        model.last = model.last.max(pursuit.last);
        if input.map_members() {
            model.applications(window, info.poison, live.ident, immune, work)?;
        }
        super::checkpoint(checkpoint).await;
    }
    Ok(model)
}

async fn prefix_poison<F, U>(
    model: &mut Schedule,
    clock: &Clock,
    account: u8,
    work: &mut Work,
    checkpoint: &mut F,
) -> Result<(), UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    if account == 0 && model.hits.is_empty() {
        return Ok(());
    }
    charge_sort(model.hits.len(), work)?;
    model.hits.sort_unstable_by_key(Application::tick);
    let start = if account != 0 {
        0
    } else {
        model.hits[0].tick()
    };
    let last = model.last;
    let mut possible_lands = Vec::new();
    for hold in &clock.holds {
        work.charge(1)?;
        if hold.wait.last >= start && hold.wait.first < last {
            // Rephasing before the first dose selects an arbitrary initial
            // phase, with no accumulated damage or delayed mark to carry.
            let first = hold.wait.first.max(start.saturating_sub(1));
            possible_lands.push(Window {
                first,
                last: hold.wait.last.min(last),
            });
        }
    }
    let mut scratch = poison::PrefixScratch::default();
    let mut ends = Vec::with_capacity(possible_lands.len() + 1);
    let fixed_scratch = clock.bytes()
        + model.bytes()
        + possible_lands.capacity() * size_of::<Window>()
        + ends.capacity() * size_of::<u16>();
    if possible_lands.is_empty() {
        work.set_base(fixed_scratch);
        let marks = poison::prefix_marks(
            &model.hits,
            &[last],
            account,
            account != 0,
            &mut scratch,
            work,
            checkpoint,
        )
        .await?;
        for mark in marks {
            model.event(
                EventKind::Poison,
                HitChance::ceil_from(0.0),
                mark.amount,
                mark.tick,
                work,
            )?;
        }
        return Ok(());
    }

    // One phase reset per observed transport landing. Walk timing leaves the
    // edge uncertain; enumerate the monotone boundary choices instead of
    // permitting a new residue on every tick of one transport.
    let mut landing: Vec<_> = possible_lands.iter().map(|window| window.first).collect();
    let cells = usize::from(last - start) + 1;
    work.charge(cells)?;
    let mut worst = vec![0u32; cells];
    work.set_base(fixed_scratch + landing.capacity() * size_of::<u16>() + cells * size_of::<u32>());
    loop {
        work.charge(landing.len() + 1)?;
        ends.clear();
        ends.extend(landing.iter().copied());
        ends.dedup();
        if ends.last() != Some(&last) {
            ends.push(last);
        }
        let marks = poison::prefix_marks(
            &model.hits,
            &ends,
            account,
            account != 0,
            &mut scratch,
            work,
            checkpoint,
        )
        .await?;
        let mut marks = marks.iter().peekable();
        let mut total = 0u32;
        work.charge(cells)?;
        for (tick, greatest) in (start..=last).zip(&mut worst) {
            while let Some(mark) = marks.next_if(|mark| mark.tick <= tick) {
                work.charge(1)?;
                total += u32::from(mark.amount);
            }
            *greatest = (*greatest).max(total);
        }
        super::checkpoint(checkpoint).await;
        work.charge(landing.len())?;
        let Some(change) = landing
            .iter()
            .zip(&possible_lands)
            .rposition(|(&tick, window)| tick < window.last)
        else {
            break;
        };
        landing[change] += 1;
        let mut prior = landing[change];
        for (tick, window) in landing[change + 1..]
            .iter_mut()
            .zip(&possible_lands[change + 1..])
        {
            *tick = prior.max(window.first);
            prior = *tick;
        }
    }
    work.charge(cells)?;
    let mut previous = 0;
    for (tick, damage) in (start..=last).zip(worst) {
        let mut delta = damage - previous;
        while delta != 0 {
            let pulse = delta.min(u32::from(u8::MAX)) as u8;
            model.event(
                EventKind::Poison,
                HitChance::ceil_from(0.0),
                pulse,
                tick,
                work,
            )?;
            delta -= u32::from(pulse);
        }
        previous = damage;
    }
    Ok(())
}

fn charge_sort(len: usize, work: &mut Work) -> Result<(), UnknownWhy> {
    work.charge(len * (usize::BITS - len.leading_zeros()) as usize * 4)
}

async fn ceiling<F, U>(
    route: NetRoute<'_>,
    path: RoutePath<'_>,
    clock: &Clock,
    model: &Schedule,
    account: u8,
    work: &mut Work,
    checkpoint: &mut F,
) -> Result<Vec<Floor>, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let last = usize::from(model.last);
    work.charge(last + 1)?;
    let mut floors = vec![Floor::Dormant; last + 1];
    work.set_base(clock.bytes() + model.bytes() + floors.capacity() * size_of::<Floor>());
    for &pursuit in &model.pursuit {
        pursuit.raise(&mut floors, Floor::Unbounded, work)?;
        super::checkpoint(checkpoint).await;
    }
    let poison_start = model.hits.first().map(Application::tick);
    let pulse_at = |tick| {
        if poison_start.is_some_and(|first| first <= tick) {
            account.max(model.peak_pulse)
        } else {
            account
        }
    };
    let mut first = 0;
    let mut holds = clock.holds.iter();
    for (leg, (row, projected)) in path
        .view()
        .legs()
        .zip(super::geometry::projected_legs(path.view()))
        .enumerate()
    {
        match projected {
            super::geometry::PathLeg::Walk(tiles) => {
                for index in first..first + tiles.len() {
                    work.charge(1)?;
                    let window = clock.points[index];
                    work.charge(usize::from(window.last - window.first) + 1)?;
                    if floors[window.cells()]
                        .iter()
                        .any(|floor| *floor != Floor::Unbounded)
                    {
                        let floor = walk_net::planned_floor(
                            route,
                            leg as u8,
                            tiles,
                            first,
                            index as u16,
                            pulse_at(window.last),
                            work,
                        )?;
                        window.raise(&mut floors, floor, work)?;
                    }
                    super::checkpoint(checkpoint).await;
                }
                first += tiles.len();
            }
            super::geometry::PathLeg::Hold {
                stand, attached, ..
            } => {
                let hold = holds.next().ok_or(UnknownWhy::Overflow)?;
                work.charge(route.assessment.plan.intervals.len())?;
                if !attached {
                    first += 1;
                }
                let extra_exposure = match row {
                    LegView::Transport(hop) => {
                        walk_net::continues_exposure(route, hop.effective_takeoff(), work)?
                            || walk_net::continues_exposure(route, hop.landing(), work)?
                    }
                    LegView::Operate(_) | LegView::Walk(_) => {
                        walk_net::continues_exposure(route, stand, work)?
                    }
                };
                let risky = pulse_at(hold.wait.last) != 0
                    || route
                        .assessment
                        .plan
                        .intervals
                        .iter()
                        .any(|row| row.a <= hold.at && hold.at <= row.b)
                    || extra_exposure;
                if risky {
                    hold.wait.raise(&mut floors, Floor::Unbounded, work)?;
                }
            }
        }
        super::checkpoint(checkpoint).await;
    }
    if model.last > clock.end && pulse_at(model.last) != 0 {
        (Window {
            first: clock.end,
            last: model.last,
        })
        .raise(&mut floors, Floor::Unbounded, work)?;
    }
    Ok(floors)
}

async fn solve<F, U>(
    events: &[Event],
    floors: &[Floor],
    hp: u8,
    work: &mut Work,
    checkpoint: &mut F,
) -> Result<FireBounds, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut chain = Chain::new(hp)?;
    for &event in events {
        chain.apply(event, work)?;
        super::checkpoint(checkpoint).await;
    }
    let death_before_fire = chain.death();
    chain.reset(); // Reuse the two rows, without retaining an alternate HP history.
    let mut events = events.iter().peekable();
    for (tick, &floor) in floors.iter().enumerate() {
        work.charge(1)?;
        while let Some(event) = events.next_if(|event| usize::from(event.tick) <= tick) {
            chain.apply(*event, work)?;
            super::checkpoint(checkpoint).await;
        }
        chain.test(floor, work)?;
        if chain.fire == 1.0 {
            break;
        }
        if tick % 64 == 0 {
            super::checkpoint(checkpoint).await;
        }
    }
    let fire = chain.fire;
    Ok(FireBounds {
        fire,
        death_before_fire,
        sum: plus(fire, death_before_fire),
    })
}

async fn compute<F, U>(
    view: RouteView<'_>,
    context: &Estimate<'_>,
    assessment: &RouteAssessment,
    hop_wait: u32,
    work: &mut Work,
    checkpoint: &mut F,
) -> Result<FireBounds, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let input = &assessment.input;
    if let Some(why) = super::replay::input_problem(input, context.combat) {
        return Err(why);
    }
    if usize::from(input.hp_max.max(input.hp)) >= CELLS {
        return Err(UnknownWhy::Overflow);
    }
    let zones = context.zones.ok_or(UnknownWhy::NoZoneTable)?;
    let plan = &assessment.plan;
    if !plan.complete {
        return Err(match assessment.verdict {
            Verdict::Unknown(why) => why,
            _ => UnknownWhy::MissingFacts,
        });
    }
    if plan.pack != Some(view.pack()) || zones.pack() != view.pack() {
        return Err(UnknownWhy::NavIdentity);
    }
    if let Verdict::Unknown(why) = assessment.verdict {
        match why {
            // Different model; neither carried food nor guesses about an
            // unobserved account poison dose are inputs to this estimate.
            UnknownWhy::MixedFood | UnknownWhy::UnsupportedFood => {}
            UnknownWhy::Poison if matches!(input.poison, PoisonState::Unknown { .. }) => {}
            _ => return Err(why),
        }
    }
    let route = NetRoute {
        path: view,
        assessment,
        zones,
        wilderness: context.wilderness,
    };
    let path = RoutePath::new(view)?;
    let origin = path.point(0).map_or(view.destination(), |point| point.tile);
    if origin != input.pos {
        return Err(UnknownWhy::NavIdentity);
    }
    let account = super::timeline::known_poison_charge(
        input.poison,
        input.tick,
        context.risks.poison_unknown_v,
    )?
    .account_pulse();
    if plan.intervals.is_empty() && input.live_len == 0 && account == 0 {
        for row in view.legs() {
            work.charge(1)?;
            match row {
                LegView::Transport(hop) => {
                    if walk_net::continues_exposure(route, hop.effective_takeoff(), work)?
                        || walk_net::continues_exposure(route, hop.landing(), work)?
                    {
                        return Err(UnknownWhy::MissingFacts);
                    }
                }
                LegView::Operate(op) => {
                    if walk_net::continues_exposure(route, op.stand(), work)? {
                        return Err(UnknownWhy::MissingFacts);
                    }
                }
                LegView::Walk(_) => {}
            }
        }
        return Ok(FireBounds {
            fire: 0.0,
            death_before_fire: 0.0,
            sum: 0.0,
        });
    }
    let clock = Clock::route(path, hop_wait, work, checkpoint).await?;
    work.set_base(clock.bytes());
    let mut model = schedule(&clock, context, route, work, checkpoint).await?;
    prefix_poison(&mut model, &clock, account, work, checkpoint).await?;
    let floors = ceiling(route, path, &clock, &model, account, work, checkpoint).await?;
    charge_sort(model.events.events().len(), work)?;
    model.events.sort_by_tick();
    drop(clock);
    work.set_base(model.bytes() + floors.capacity() * size_of::<Floor>() + CHAIN_BYTES);
    solve(model.events.events(), &floors, input.hp, work, checkpoint).await
}

/// Conditional on the retained pack, foot path, captured loadout, known
/// attacks and bounded follower execution. Unknown account poison contributes
/// zero; a known content dose is always charged. No food or prayer credit.
pub fn fire_candidate(
    view: RouteView<'_>,
    context: &Estimate<'_>,
    assessment: &RouteAssessment,
    hop_wait: u32,
) -> FireCandidate {
    super::drive_synchronously(fire_candidate_cooperative(
        view,
        context,
        assessment,
        hop_wait,
        &mut || std::future::ready(()),
    ))
}

pub async fn fire_candidate_cooperative<F, U>(
    view: RouteView<'_>,
    context: &Estimate<'_>,
    assessment: &RouteAssessment,
    hop_wait: u32,
    checkpoint: &mut F,
) -> FireCandidate
where
    F: FnMut() -> U + Send,
    U: Future<Output = ()> + Send,
{
    let mut work = Work::default();
    let result = compute(view, context, assessment, hop_wait, &mut work, checkpoint).await;
    let (bounds, verdict) = match result {
        Ok(bounds) if bounds.sum <= DEATH_BOUND => (Some(bounds), Verdict::Survivable),
        Ok(bounds) => (Some(bounds), Verdict::Unsurvivable),
        Err(why) => (None, Verdict::Unknown(why)),
    };
    FireCandidate {
        bounds,
        verdict,
        visits: work.limit - work.remaining,
        scratch_peak_bytes: work.scratch_peak,
    }
}

#[cfg(test)]
#[path = "fire_tests.rs"]
mod tests;
