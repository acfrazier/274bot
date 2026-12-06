//! The replay driver: walks the route tick by tick, applies crossing damage,
//! and admits bites through the shared picker.

use super::checked::add;
use super::crossings::{crossing_at, Ctx};
use super::damage::{hits, input_problem, origin_duration, window_damage};
use super::floor::{eat_line_cooperative, estimated_floor_cooperative};
use super::pulse::{poison_charged, poison_pulse_now};
use super::ReplayResult;
use crate::combat::frame::Frame;
use crate::combat::policy;
use crate::combat::risk::consts::{LAG, TOPUP_WINDOW};
use crate::combat::risk::poison::{Charge, Exposure};
use crate::combat::risk::*;
use crate::combat::risk::{self as risk};
use crate::combat::schedule::{InputEffect, OpKind, Schedule};
use crate::combat::tables::CombatTables;
use crate::native::WalkAllow;
use api::obj_names::ItemDefView;
use api::snapshot::{
    ActorView, CombatView, HitmarkView, ItemActionFamily, ItemContainer, ItemView, LocalPlayerView,
    PlayerView, WorldStateView,
};
use std::future::Future;

/// The independent route and combat inputs one replay borrows.
pub struct ReplayInputs<'a> {
    pub path: RoutePath<'a>,
    pub plan: &'a RoutePlan,
    pub input: &'a RiskInput,
    pub tables: &'a CombatTables,
    pub allow: WalkAllow,
    pub extra: Option<(i32, u8)>,
}

fn replay_bite(
    frame: &Frame<'_>,
    tables: &CombatTables,
    schedule: &Schedule,
    inputs: policy::EatInputs,
) -> Option<i32> {
    if schedule.locked(inputs.tick) || schedule.pending(OpKind::Eat) {
        return None;
    }
    policy::eat_choice_excluding(frame, tables, schedule, inputs, &[])
        .and_then(|choice| choice.ordinary)
}

/// The replay's mutable state between ticks.
struct Sim<'a> {
    ctx: Ctx<'a>,
    charge: &'a Charge,
    account: u8,
    inventory: [ItemView; 7],
    local: LocalPlayerView,
    world: WorldStateView,
    schedule: Schedule,
    hp: i32,
    cap: i32,
    /// The queued bite: its due tick and heal.
    pending: Option<(i32, i32)>,
    bites: u16,
    i: u16,
}

/// The starting food overlay: the input's six stacks, plus the caller's one
/// extra stack, with every non-ordinary item counted as zero.
async fn initial_inventory<F, U>(
    input: &RiskInput,
    tables: &CombatTables,
    extra: Option<(i32, u8)>,
    checkpoint: &mut F,
) -> [ItemView; 7]
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let extra_id = extra.map_or(-1, |food| food.0);
    let extra_count = extra.map_or(0, |food| i32::from(food.1));
    let mut inventory: [ItemView; 7] = std::array::from_fn(|i| ItemView {
        def: ItemDefView {
            id: if i < 6 { input.food_ids[i] } else { extra_id },
            name: None,
            stackable: false,
            members: false,
            base_value: 0,
            noted: false,
            certificate_link: -1,
            certificate_template: -1,
        },
        container: ItemContainer::Inventory,
        action_family: ItemActionFamily::Held,
        slot: i as i32,
        count: if i < 6 {
            i32::from(input.food_counts[i])
        } else {
            extra_count
        },
        actions: Vec::new(),
        component_id: 0,
    });
    for item in &mut inventory {
        if !tables
            .food(item.def.id)
            .is_some_and(|food| food.is_ordinary())
        {
            item.count = 0;
        }
        risk::checkpoint(checkpoint).await;
    }
    inventory
}

/// The stationary player the replay's eater reads: its tile is the path head.
fn local_player(input: &RiskInput) -> LocalPlayerView {
    LocalPlayerView {
        player: PlayerView {
            index: 0,
            actor: ActorView {
                name: None,
                actions: Vec::new(),
                tile: input.pos,
                distance: 0,
                animation: -1,
                animation_frame: -1,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: -1,
                health: i32::from(input.hp),
                total_health: i32::from(input.hp_max),
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat: false,
            },
            // A replayed stand is stationary: the path head is its tile.
            network: input.pos,
            combat_level: input.combat.map_or(0, i32::from),
            skill_level: 0,
            headicons: 0,
            weapon: None,
        },
        energy: 0,
        weight: 0,
        animation_update: None,
    }
}

/// The last tick the replay must walk: the route, its marks, every plan
/// interval's end, and each live attacker's origin and queued launch.
async fn run_length<F, U>(
    ctx: Ctx<'_>,
    charge: &Charge,
    checkpoint: &mut F,
) -> Result<i32, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let mut duration = ctx.path.ticks();
    if let Some(mark) = charge.marks.last() {
        duration = duration.max(add(i32::from(mark.tick), 1)?);
    }
    for row in &ctx.plan.intervals {
        duration = duration.max(ctx.path.interval_end_tick(row)?);
        risk::checkpoint(checkpoint).await;
    }
    // An endpoint does not retire an origin attacker or its queued impact.
    for live in ctx.input.live_iter() {
        duration = duration.max(origin_duration(live, ctx.tables)?);
        if let Some(due) = live.due() {
            duration = duration.max(add(i32::from(due.wrapping_sub(ctx.input.tick)), 1)?);
        }
        risk::checkpoint(checkpoint).await;
    }
    Ok(duration)
}

/// Whether the top-up window reaches a crossing from a tile outside every
/// crossing, so the eat can wait for it.
async fn top_up_due<F, U>(ctx: Ctx<'_>, i: u16, checkpoint: &mut F) -> bool
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let outside_crossing = crossing_at(ctx.plan, i, checkpoint).await.is_none();
    let mut upcoming_crossing = false;
    if outside_crossing {
        for crossing in &ctx.plan.crossings {
            let upcoming = crossing.intervals.0 != crossing.intervals.1
                && crossing.first > i
                && ctx
                    .path
                    .distance(i, crossing.first)
                    .is_ok_and(|gap| gap <= TOPUP_WINDOW);
            risk::checkpoint(checkpoint).await;
            if upcoming {
                upcoming_crossing = true;
                break;
            }
        }
    }
    upcoming_crossing
}

impl<'a> Sim<'a> {
    async fn new<F, U>(
        ctx: Ctx<'a>,
        extra: Option<(i32, u8)>,
        charge: &'a Charge,
        account: u8,
        checkpoint: &mut F,
    ) -> Sim<'a>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let inventory = initial_inventory(ctx.input, ctx.tables, extra, checkpoint).await;
        Sim {
            ctx,
            charge,
            account,
            inventory,
            local: local_player(ctx.input),
            world: WorldStateView::default(),
            schedule: Schedule::default(),
            hp: i32::from(ctx.input.hp),
            cap: i32::from(ctx.input.hp_max),
            pending: None,
            bites: 0,
            i: 0,
        }
    }

    fn result(&self, passed: bool, failed_tick: Option<i32>) -> ReplayResult {
        ReplayResult {
            passed,
            hp_after: self.hp,
            failed_tick,
            bites: self.bites,
        }
    }

    /// Moves the path cursor to the last point reached by `tick`.
    async fn advance<F, U>(&mut self, tick: i32, checkpoint: &mut F) -> Result<(), UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let path = self.ctx.path;
        while usize::from(self.i) + 1 < path.len()
            && path.point(self.i + 1).ok_or(UnknownWhy::Overflow)?.tick <= tick
        {
            self.i += 1;
            risk::checkpoint(checkpoint).await;
        }
        Ok(())
    }

    /// Whether this tick is the entry tick of a crossing at the cursor.
    async fn entry_due<F, U>(&self, tick: i32, checkpoint: &mut F) -> bool
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        let point = self.ctx.path.point(self.i);
        let mut due = false;
        for crossing in &self.ctx.plan.crossings {
            if crossing.first == self.i && point.is_some_and(|point| point.tick == tick) {
                due = true;
            }
            risk::checkpoint(checkpoint).await;
            if due {
                break;
            }
        }
        due
    }

    /// Applies a queued bite once it is due and the input is free.
    fn settle_pending(&mut self, tick: i32, input_held: bool) -> Result<(), UnknownWhy> {
        if let Some((due, heal)) = self.pending {
            if tick >= due && !input_held {
                self.hp = add(self.hp, heal)?.min(self.cap);
                self.pending = None;
                self.schedule.settle(OpKind::Eat);
            }
        }
        Ok(())
    }

    fn may_bite(&self, tick: i32, input_held: bool) -> bool {
        self.ctx.allow.food
            && !input_held
            && self.pending.is_none()
            && self.hp < self.cap
            && self.schedule.ready(OpKind::Eat, tick as u16)
    }

    /// Admits one bite at `tick` when the shared picker picks food.
    /// Returns the food id the bite took.
    async fn try_bite<F, U>(
        &mut self,
        tick: i32,
        input_held: bool,
        checkpoint: &mut F,
    ) -> Result<Option<i32>, UnknownWhy>
    where
        F: FnMut() -> U,
        U: Future<Output = ()>,
    {
        if !self.may_bite(tick, input_held) {
            return Ok(None);
        }
        let ctx = self.ctx;
        let line = eat_line_cooperative(ctx, self.i, checkpoint).await?;
        let upcoming_crossing = top_up_due(ctx, self.i, checkpoint).await;
        // The exact caller floor already includes its poison reserve.
        // Pass the pulse separately for the live danger and burst tiers.
        let (danger, burst) = window_damage(ctx, tick, checkpoint).await?;
        let account = self.account;
        let frame = Frame {
            here: ctx.input.pos,
            combat_tab: None,
            tick: tick as u16,
            stats: &[],
            inventory: &self.inventory,
            equipment: &[],
            npcs: &[],
            players: &[],
            local: &self.local,
            world: &self.world,
            projectiles: &[],
            hitmarks: [HitmarkView {
                value: 0,
                kind: 0,
                cycle: 0,
            }; 4],
            loop_cycle: 0,
            prayers: [false; 15],
            varps: &[],
            in_combat: CombatView {
                in_combat: false,
                target: None,
            },
            reach: None,
            wilderness: None,
        };
        let Some(id) = replay_bite(
            &frame,
            ctx.tables,
            &self.schedule,
            policy::EatInputs {
                danger: Some(danger),
                burst: Some(burst),
                poison_fire: self.charge.bite_reserve(tick, account),
                hp: self.hp,
                hp_max: self.cap,
                tick: tick as u16,
                eat_floor: line,
                top_up: upcoming_crossing,
            },
        ) else {
            return Ok(None);
        };
        let food = ctx.tables.food(id).ok_or(UnknownWhy::MissingFacts)?;
        let slot = self
            .inventory
            .iter()
            .position(|item| item.def.id == id && item.count > 0)
            .ok_or(UnknownWhy::MissingFacts)?;
        self.inventory[slot].count -= 1;
        self.pending = Some((add(tick, LAG)?, food.heal));
        self.schedule
            .admitted(OpKind::Eat, tick as u16, 0, false, InputEffect::Food(food));
        self.bites = self.bites.checked_add(1).ok_or(UnknownWhy::Overflow)?;
        Ok(Some(id))
    }
}

/// One tick of the replay after its advance: the entry check, the landed hits
/// and mark, the death check, the pending settlement, and the bite. `Some`
/// ends the replay with that result.
async fn play_tick<F, U>(
    ctx: Ctx<'_>,
    sim: &mut Sim<'_>,
    tick: i32,
    mark: Option<i32>,
    observe: &mut impl FnMut(i32, u16, i32, i32, Option<i32>),
    checkpoint: &mut F,
) -> Result<Option<ReplayResult>, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let point = ctx.path.point(sim.i);
    let input_held = point.is_some_and(|point| point.input_held(tick));
    // Entry is checked before its first hit, including transport-entered endpoints.
    let floor = estimated_floor_cooperative(ctx, sim.i, checkpoint).await?;
    if sim.entry_due(tick, checkpoint).await && floor.is_none_or(|floor| sim.hp <= floor) {
        return Ok(Some(sim.result(false, Some(tick))));
    }
    let mut landed = hits(ctx, tick, checkpoint).await?;
    if let Some(amount) = mark {
        landed = add(landed, amount)?;
    }
    sim.hp -= landed;
    let active_crossing = crossing_at(ctx.plan, sim.i, checkpoint).await;
    let hp = sim.hp;
    if active_crossing.is_some() && (hp <= 0 || floor.is_none_or(|floor| hp <= floor))
        || (active_crossing.is_none() && hp <= 0)
    {
        observe(tick, sim.i, hp, landed, None);
        return Ok(Some(sim.result(false, Some(tick))));
    }
    sim.settle_pending(tick, input_held)?;
    let bite = sim.try_bite(tick, input_held, checkpoint).await?;
    observe(tick, sim.i, sim.hp, landed, bite);
    risk::checkpoint(checkpoint).await;
    Ok(None)
}

pub(super) async fn replay_cooperative<F, U>(
    inputs: ReplayInputs<'_>,
    mut observe: impl FnMut(i32, u16, i32, i32, Option<i32>),
    checkpoint: &mut F,
) -> Result<ReplayResult, UnknownWhy>
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    let ctx = Ctx {
        path: inputs.path,
        plan: inputs.plan,
        input: inputs.input,
        tables: inputs.tables,
        allow: inputs.allow,
    };
    let (path, plan, input, tables) = (ctx.path, ctx.plan, ctx.input, ctx.tables);
    if let Some(why) = input_problem(input, tables) {
        return Err(why);
    }
    if plan.intervals.is_empty() && input.live_len == 0 && !poison_charged(input.poison) {
        return Ok(ReplayResult {
            passed: true,
            hp_after: i32::from(input.hp),
            failed_tick: None,
            bites: 0,
        });
    }
    let account = poison_pulse_now(input.poison, tables.unknown_poison_pulse());
    let charge = Exposure::collect(path, plan, input, tables, checkpoint)
        .await?
        .charge(account, 0, checkpoint)
        .await?;
    let mut marks = charge.marks_through(u16::MAX).peekable();
    let mut sim = Sim::new(ctx, inputs.extra, &charge, account, checkpoint).await;
    let duration = run_length(ctx, &charge, checkpoint).await?;
    for tick in 0..duration {
        sim.advance(tick, checkpoint).await?;
        let mark = marks
            .next_if(|mark| i32::from(mark.tick) == tick)
            .map(|mark| i32::from(mark.amount));
        if let Some(result) = play_tick(ctx, &mut sim, tick, mark, &mut observe, checkpoint).await?
        {
            return Ok(result);
        }
    }
    Ok(sim.result(true, None))
}
