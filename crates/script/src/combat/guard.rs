//! Protection, food and poison upkeep for a followed walk. The guard never
//! attacks, flicks, or dispatches movement.
use super::arbiter;
use super::frame::Frame;
use super::policy;
use super::prayer::RaisedPrayers;
use super::risk::{projected_legs, PathLeg, RouteAssessment, Style};
use super::schedule::{
    elapsed, reached, InputEffect, OpKind, Schedule, EAT_OBSERVATION_WINDOW_TICKS,
};
use super::select;
use super::tables::{CombatTables, PotionKind, PrayerRole};
use super::threats::ThreatSet;
use crate::native::WalkRequest;
use crate::survival::cure::{self, CureDecision, CureInputs, CurePoison};
use crate::survival::eat;
use api::condition::BotCondition;
use api::game_data::PrayerFact;
use api::selected::ClientRevision;
use api::snapshot::SnapshotView;
use api::WorldTile;
use nav_planner::contract::RouteView;
use std::sync::{Arc, LazyLock};

pub const MIN_PROTECT_PRAYER_LEVEL: i32 = 37;
const PRAYER_STAT: i32 = 5;
const HITPOINTS_STAT: i32 = 3;

/// Prayer scheduling window, shared with host walk-end debt settlement.
pub const GUARD_PRAYER_WINDOW_TICKS: u16 = 3;
/// Protection prayer the driver wanted but could not raise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardProtect {
    Magic,
    Missiles,
    Melee,
}

/// Why the wanted protect could not be raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardFailure {
    PrayerLevel,
    NoPrayerPoints,
}

/// One host-executed upkeep decision. A walk hop plus one of these is two user
/// events, never an exclusive combat batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardOp {
    IfButton {
        component: i32,
    },
    Drink {
        name: Arc<str>,
        kind: PotionKind,
    },
    Eat {
        name: Arc<str>,
    },
    Locked {
        until: u16,
    },
    Unprotectable {
        protect: GuardProtect,
        reason: GuardFailure,
    },
}

/// Why [`WalkGuard::begin`] refused before the route was armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardRefusal {
    PrayerTooLow,
    PrayerDisallowed,
    Snapshot,
    Tables,
}

/// The slot can observe even when another owner holds input. Off debt only
/// bars a new protect, not food or cure.
#[derive(Clone, Copy)]
pub enum WalkInput {
    ObserveOnly,
    Upkeep { raise_prayer: bool },
}

/// A proposal based on one observed player edge.
pub struct WalkObservation {
    pub hp: i32,
    pub poison_pulse: i32,
    pub op: GuardOp,
}

/// The assessed plan and the exact retained route it describes.
#[derive(Clone, Copy)]
pub struct GuardRoute<'a> {
    pub path: RouteView<'a>,
    pub assessment: &'a RouteAssessment,
}

#[derive(Default)]
struct Approach {
    top_up: bool,
    protect: Option<Style>,
}

impl GuardRoute<'_> {
    fn approach(self, here: WorldTile) -> Approach {
        use super::risk::consts::{PACE_AHEAD, TOPUP_WINDOW};

        let plan = &self.assessment.plan;
        if !plan.complete || plan.pack != Some(self.path.pack()) || plan.crossings.is_empty() {
            return Approach::default();
        }
        // The R289 walk can land up to four tiles from the retained leg.
        // A nearby match only guides upkeep; it does not authorize movement.
        const MAX_DRIFT: u32 = 4;
        let mut closest: Option<((u32, u32), usize, usize)> = None;
        let mut ambiguous = false;
        let mut start = 0;
        for (leg, row) in projected_legs(self.path).enumerate() {
            let tiles = match row {
                PathLeg::Walk(tiles) => tiles,
                PathLeg::Hold { attached, .. } => {
                    start += usize::from(!attached);
                    continue;
                }
            };
            for (local, tile) in tiles
                .iter()
                .enumerate()
                .filter(|(_, tile)| tile.level == here.level)
            {
                let dx = tile.x.abs_diff(here.x);
                let dz = tile.z.abs_diff(here.z);
                let distance = dx.max(dz);
                if distance > MAX_DRIFT {
                    continue;
                }
                let score = (distance, dx * dx + dz * dz);
                let index = start + local;
                if let Some((old_score, old_leg, old_index)) = closest {
                    if score >= old_score {
                        ambiguous |= score == old_score
                            && (distance == 0
                                || leg != old_leg
                                || index - old_index > usize::from(PACE_AHEAD));
                        continue;
                    }
                }
                closest = Some((score, leg, index));
                ambiguous = false;
            }
            start += tiles.len();
        }
        let Some((_, leg, index)) = closest.filter(|_| !ambiguous) else {
            return Approach::default();
        };
        let mut approach = Approach::default();
        for crossing in &plan.crossings {
            let first = usize::from(crossing.first);
            if first > index + TOPUP_WINDOW as usize {
                break;
            }
            if usize::from(crossing.leg) == leg && index <= usize::from(crossing.last) {
                approach.top_up |= index < first;
                approach.protect = approach.protect.or(crossing.pre_raise);
            }
        }
        approach
    }
}

struct Upkeep<'a> {
    condition: Option<&'a BotCondition>,
    cure_policy: CurePoison,
    approach: Approach,
    poison_fire: i32,
    pending_damage: Option<i32>,
    raise_prayer: bool,
}

struct WalkStats {
    hp: i32,
    hp_max: i32,
    prayer: i32,
    prayer_base: i32,
}

/// A bite a fight admitted and had not seen settle when it handed over to the
/// upkeep guard: the item, the tick of its admission and the Hitpoints before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingBite {
    pub id: i32,
    pub tick: u16,
    pub hp: i16,
}

/// Per-followed-route protection and eat driver. Threats plus a few clocks;
/// tables live behind an `Arc`.
pub struct WalkGuard {
    threats: ThreatSet,
    tables: Arc<CombatTables>,
    protected_items: Option<Arc<[super::FoodReserve]>>,
    schedule: Schedule,
    last_tick: u16,
    follow_until: u16,
    drop_component: i32,
    pending_com: i32,
    raised_prayers: RaisedPrayers,
    prayer_admission_tick: u16,
    unprotectable: u8,
    flags: u8,
    /// Lock-producing upkeep this guard admitted: a Guardian Fight's walk out
    /// allows one before its first click.
    lock_ops: u8,
    drink_points: u8,
    drink_count: u8,
    drink_kind: PotionKind,
    eat_id: i32,
    eat_count: u16,
    eat_hp: i16,
    eat_basis: eat::Basis,
    eat_admission_tick: u16,
}

const FLAG_FOLLOW: u8 = 1;
const FLAG_SEEN: u8 = 2;
const FLAG_FOOD_ALLOWED: u8 = 4;
const FLAG_NO_POINTS_REPORTED: u8 = 8;
const FLAG_FOOD_ONLY: u8 = 16;
const FLAG_CURE_FRUIT: u8 = 32;
const FLAG_DEFER_LOCKS: u8 = 64;

// The 64-bit baseline measured 264 bytes; Path food reserves add a 16-byte
// Arc slice handle, and a 344-byte cap preserves at least 64 bytes of headroom.
const _: () = assert!(std::mem::size_of::<WalkGuard>() <= 344);

fn build_tables(revision: ClientRevision) -> Option<Arc<CombatTables>> {
    api::game_data::for_revision(revision)
        .ok()
        .and_then(|data| CombatTables::build(data).ok())
}

static TABLES_274: LazyLock<Option<Arc<CombatTables>>> =
    LazyLock::new(|| build_tables(ClientRevision::R274));
static TABLES_289: LazyLock<Option<Arc<CombatTables>>> =
    LazyLock::new(|| build_tables(ClientRevision::R289));
static TABLES_377: LazyLock<Option<Arc<CombatTables>>> =
    LazyLock::new(|| build_tables(ClientRevision::R377));

fn cached_tables(revision: ClientRevision) -> Option<&'static Arc<CombatTables>> {
    match revision {
        ClientRevision::R274 => TABLES_274.as_ref(),
        ClientRevision::R289 => TABLES_289.as_ref(),
        ClientRevision::R377 => TABLES_377.as_ref(),
    }
}

/// Shared by the guard and passive admission facts; never builds a second table.
pub fn shared_tables() -> Result<Arc<CombatTables>, GuardRefusal> {
    cached_tables(ClientRevision::R289)
        .cloned()
        .ok_or(GuardRefusal::Tables)
}

/// Borrow the existing table for per-tick consumers without changing its
/// reference count or constructing another selected-data owner.
pub(crate) fn shared_tables_ref() -> Option<&'static CombatTables> {
    shared_tables_ref_for(ClientRevision::R289)
}

/// Borrow the cached table for the active revision without a per-tick `Arc` clone.
pub(crate) fn shared_tables_ref_for(revision: ClientRevision) -> Option<&'static CombatTables> {
    cached_tables(revision).map(Arc::as_ref)
}

fn prayer_base(snapshot: &SnapshotView<'_>) -> Option<i32> {
    snapshot
        .stats()?
        .value
        .iter()
        .find(|row| row.index == PRAYER_STAT)
        .map(|row| row.base)
}

fn food_count(frame: &Frame<'_>, id: i32) -> u16 {
    frame
        .inventory
        .iter()
        .filter(|row| row.def.id == id)
        .fold(0u16, |total, row| {
            total.saturating_add(u16::try_from(row.count.max(0)).unwrap_or(u16::MAX))
        })
}

fn protect_kind(tables: &CombatTables, fact: &PrayerFact) -> Option<GuardProtect> {
    (0..3).find_map(|tier| {
        tables
            .prayer(PrayerRole::Protect, tier)
            .filter(|row| row.varp == fact.varp)
            .map(|_| match tier {
                0 => GuardProtect::Magic,
                1 => GuardProtect::Missiles,
                _ => GuardProtect::Melee,
            })
    })
}

fn kind_bit(kind: GuardProtect) -> u8 {
    match kind {
        GuardProtect::Magic => 1,
        GuardProtect::Missiles => 2,
        GuardProtect::Melee => 4,
    }
}

impl WalkGuard {
    /// Documented begin. Refuses before the route is armed when no protect
    /// is reachable at all.
    pub fn begin(request: &WalkRequest, snapshot: &SnapshotView<'_>) -> Result<Self, GuardRefusal> {
        Self::begin_with(request, snapshot, shared_tables()?)
    }

    /// Host/tests supply the pin's tables explicitly.
    pub fn begin_with(
        request: &WalkRequest,
        snapshot: &SnapshotView<'_>,
        tables: Arc<CombatTables>,
    ) -> Result<Self, GuardRefusal> {
        Self::begin_with_protected(request, snapshot, tables, None)
    }

    /// Begin a protected route, sharing its Path food reserves with the guard.
    pub fn begin_with_protected(
        request: &WalkRequest,
        snapshot: &SnapshotView<'_>,
        tables: Arc<CombatTables>,
        protected_items: Option<Arc<[super::FoodReserve]>>,
    ) -> Result<Self, GuardRefusal> {
        if !request.allow.prayer {
            return Err(GuardRefusal::PrayerDisallowed);
        }
        let base = prayer_base(snapshot).ok_or(GuardRefusal::Snapshot)?;
        if base < MIN_PROTECT_PRAYER_LEVEL {
            return Err(GuardRefusal::PrayerTooLow);
        }
        Ok(Self::new(
            tables,
            request.allow.food,
            false,
            protected_items,
        ))
    }

    /// Begin food-only upkeep for a route when protection is not allowed.
    pub fn begin_food_only(
        request: &WalkRequest,
        snapshot: &SnapshotView<'_>,
    ) -> Result<Self, GuardRefusal> {
        Self::begin_food_only_with(request, snapshot, shared_tables()?)
    }

    /// Host/tests supply the pin's tables explicitly.
    pub fn begin_food_only_with(
        request: &WalkRequest,
        snapshot: &SnapshotView<'_>,
        tables: Arc<CombatTables>,
    ) -> Result<Self, GuardRefusal> {
        Self::begin_food_only_with_protected(request, snapshot, tables, None)
    }

    /// Begin food-only upkeep while preserving the Path's required food counts.
    pub fn begin_food_only_with_protected(
        request: &WalkRequest,
        _snapshot: &SnapshotView<'_>,
        tables: Arc<CombatTables>,
        protected_items: Option<Arc<[super::FoodReserve]>>,
    ) -> Result<Self, GuardRefusal> {
        Ok(Self::new(tables, request.allow.food, true, protected_items))
    }

    /// Construct a slot observer with the upkeep authority of the owning walk.
    /// Unlike explicit script protect, observation does not require the account
    /// to be able to raise a protection prayer.
    pub fn observer(
        tables: Arc<CombatTables>,
        may_eat: bool,
        may_protect: bool,
        protected_items: Option<Arc<[super::FoodReserve]>>,
    ) -> Self {
        Self::new(tables, may_eat, !may_protect, protected_items)
    }

    /// Whether any recognized, unreserved food remains in the observed inventory.
    /// Missing inventory is unknown, not exhausted.
    pub fn has_food(&self, snapshot: &SnapshotView<'_>) -> Option<bool> {
        if self.flags & FLAG_FOOD_ALLOWED == 0 {
            return Some(false);
        }
        let inventory = snapshot.inventory()?;
        let protected_items = self.protected_items.as_deref().unwrap_or(&[]);
        Some(inventory.value.iter().any(|row| {
            self.tables.food(row.def.id).is_some()
                && super::FoodReserve::spendable(
                    protected_items,
                    row.def.id,
                    crate::bank::ops::count_id(inventory.value, row.def.id),
                ) > 0
        }))
    }

    /// Prayers this guard has observed being raised by its admitted click.
    pub fn prayer_cleanup(&self) -> RaisedPrayers {
        self.raised_prayers
    }

    /// Continue a fight's upkeep: start from the clocks the fight admitted and
    /// from the bite it had not seen settle, so the walk out neither forgets
    /// an admitted input lock nor eats again for a bite already sent.
    pub fn continue_from(
        &mut self,
        schedule: Schedule,
        bite: Option<PendingBite>,
        snapshot: &SnapshotView<'_>,
    ) {
        self.schedule = schedule;
        match bite {
            Some(bite) if self.schedule.pending(OpKind::Eat) => {
                self.eat_id = bite.id;
                self.eat_hp = bite.hp;
                self.eat_admission_tick = bite.tick;
                self.eat_count =
                    Frame::borrow(*snapshot).map_or(0, |frame| food_count(&frame, bite.id));
            }
            _ => self.schedule.settle(OpKind::Eat),
        }
    }

    /// The game tick (wrap-aware) from which this guard stops blocking clicks:
    /// the admitted input lock, or the click an admitted prayer still owes.
    /// `None` when `tick` is not blocked.
    pub fn lock_end(&self, tick: u16) -> Option<u16> {
        let lock = self
            .schedule
            .locked(tick)
            .then_some(self.schedule.input_lock);
        let follow = (self.flags & FLAG_FOLLOW != 0 && !reached(tick, self.follow_until))
            .then_some(self.follow_until);
        match (lock, follow) {
            (Some(lock), Some(follow)) => Some(if reached(lock, follow) { lock } else { follow }),
            (lock, follow) => lock.or(follow),
        }
    }

    /// Hold back every proposal that would lock input while `defer` is on: a
    /// Guardian Fight's walk out sets it once the allowance after its first
    /// click is spent, so no bite goes out ahead of the next click (design
    /// V11D 6.2). Food without an input lock is unaffected.
    pub fn defer_lock_upkeep(&mut self, defer: bool) {
        if defer {
            self.flags |= FLAG_DEFER_LOCKS;
        } else {
            self.flags &= !FLAG_DEFER_LOCKS;
        }
    }

    /// The lock-producing upkeep this guard admitted so far.
    pub fn lock_ops(&self) -> u8 {
        self.lock_ops
    }

    /// Whether admitting `op` locks input: every drink, the cure fruit, and
    /// the food that carries a message delay (the karambwan).
    fn locks_input(&self, op: &GuardOp, snapshot: &SnapshotView<'_>) -> bool {
        match op {
            GuardOp::Drink { .. } => true,
            GuardOp::Eat { name } => {
                let Some(frame) = Frame::borrow(*snapshot) else {
                    return false;
                };
                let Some(row) = frame.inventory.iter().find(|row| {
                    row.def
                        .name
                        .as_deref()
                        .is_some_and(|got| got.eq_ignore_ascii_case(name.as_ref()))
                }) else {
                    return false;
                };
                match self.tables.food(row.def.id) {
                    Some(food) => food.message_delay.is_some(),
                    // Not food of the table: the cure fruit, which locks as a
                    // drink does.
                    None => true,
                }
            }
            _ => false,
        }
    }

    fn new(
        tables: Arc<CombatTables>,
        food_allowed: bool,
        food_only: bool,
        protected_items: Option<Arc<[super::FoodReserve]>>,
    ) -> Self {
        Self {
            threats: ThreatSet::default(),
            tables,
            protected_items,
            schedule: Schedule::default(),
            last_tick: 0,
            follow_until: 0,
            drop_component: 0,
            pending_com: 0,
            raised_prayers: RaisedPrayers::default(),
            prayer_admission_tick: 0,
            unprotectable: 0,
            flags: if food_allowed { FLAG_FOOD_ALLOWED } else { 0 }
                | if food_only { FLAG_FOOD_ONLY } else { 0 },
            lock_ops: 0,
            drink_points: 0,
            drink_count: 0,
            drink_kind: PotionKind::Prayer,
            eat_id: 0,
            eat_count: 0,
            eat_hp: 0,
            eat_basis: eat::Basis::default(),
            eat_admission_tick: 0,
        }
    }

    /// Previous drink lock or protect click still covers `tick`: the route
    /// owner issues no follow click.
    pub fn blocks_follow(&self, tick: u16) -> bool {
        (self.flags & FLAG_FOLLOW != 0 && !reached(tick, self.follow_until))
            || self.schedule.locked(tick)
    }

    /// Refresh observed-on state and settle a pending click only after its
    /// requested protection is observed.
    pub fn observe_prayer(&mut self, snapshot: &SnapshotView<'_>) {
        let Some(frame) = Frame::borrow(*snapshot) else {
            return;
        };
        self.observe_protect(&frame);
    }

    fn observe_protect(&mut self, frame: &Frame<'_>) {
        // A late on observation may belong to a user, not the admitted click.
        // Expire even without a wanted threat, before adopting any protect.
        if self
            .pending_protect_tick()
            .is_some_and(|tick| elapsed(frame.tick, tick) > GUARD_PRAYER_WINDOW_TICKS)
        {
            self.schedule.timeout(OpKind::Prayer);
        }
        if let Some(fact) = select::active_protect(frame, &self.tables)
            .and_then(|style| select::protect_fact(&self.tables, style))
        {
            if self.pending_protect() == Some(fact.button_com) {
                self.schedule.settle(OpKind::Prayer);
                self.drop_component = fact.button_com;
                self.raised_prayers = RaisedPrayers::default();
                self.raised_prayers.accepted(fact.varp, true, 0);
            } else if !self.raised_prayers.contains(fact.varp) {
                self.drop_component = 0;
                self.raised_prayers = RaisedPrayers::default();
            }
        } else {
            self.drop_component = 0;
            self.raised_prayers = RaisedPrayers::default();
        }
    }

    /// Successfully sent protection click that has not yet been observed on.
    pub fn pending_protect(&self) -> Option<i32> {
        (self.schedule.pending(OpKind::Prayer) && self.pending_com > 0).then_some(self.pending_com)
    }
    /// Schedule tick of the admitted protect while it is awaiting observation.
    pub fn pending_protect_tick(&self) -> Option<u16> {
        self.pending_protect().map(|_| self.prayer_admission_tick)
    }
    /// Current admitted cure or food action.
    pub fn survival_report(&self) -> Option<crate::survival::SurvivalReport> {
        let decision = if self.schedule.pending(OpKind::Drink) && self.flags & FLAG_CURE_FRUIT != 0
        {
            crate::survival::Decision::Eating
        } else if self.schedule.pending(OpKind::Drink)
            && matches!(
                self.drink_kind,
                PotionKind::Antipoison | PotionKind::SuperAntipoison
            )
        {
            crate::survival::Decision::Drinking
        } else if self.schedule.pending(OpKind::Eat) {
            crate::survival::Decision::Eating
        } else {
            return None;
        };
        Some(crate::survival::SurvivalReport {
            decision,
            owner: crate::survival::Owner::Guard,
            ..crate::survival::SurvivalReport::default()
        })
    }

    /// Commit a proposal only after its host interaction was successfully sent.
    pub fn admitted(&mut self, op: &GuardOp, snapshot: &SnapshotView<'_>) {
        let Some(frame) = Frame::borrow(*snapshot) else {
            return;
        };
        let tick = frame.tick;
        if self.locks_input(op, snapshot) {
            self.lock_ops = self.lock_ops.saturating_add(1);
        }
        match op {
            GuardOp::IfButton { component }
                if *component > 0
                    && (0..3).any(|tier| {
                        self.tables
                            .prayer(PrayerRole::Protect, tier)
                            .is_some_and(|fact| fact.button_com == *component)
                    }) =>
            {
                self.schedule
                    .admitted(OpKind::Prayer, tick, 0, false, InputEffect::PrayerOn);
                self.pending_com = *component;
                self.prayer_admission_tick = tick;
                self.follow_until = tick.wrapping_add(1);
                self.flags |= FLAG_FOLLOW;
            }
            GuardOp::Drink { kind, .. } => {
                let (points, _) = arbiter::stat(&frame, PRAYER_STAT);
                self.drink_points =
                    u8::try_from(points.clamp(0, i32::from(u8::MAX))).unwrap_or(u8::MAX);
                self.drink_count = u8::try_from(
                    arbiter::doses(&frame, &self.tables, *kind).clamp(0, i16::from(u8::MAX)),
                )
                .unwrap_or(u8::MAX);
                self.drink_kind = *kind;
                self.flags &= !FLAG_CURE_FRUIT;
                self.schedule
                    .admitted(OpKind::Drink, tick, 0, false, InputEffect::Standard);
            }
            GuardOp::Eat { name } => {
                let Some(row) = frame.inventory.iter().find(|row| {
                    row.def
                        .name
                        .as_deref()
                        .is_some_and(|got| got.eq_ignore_ascii_case(name.as_ref()))
                }) else {
                    return;
                };
                let id = row.def.id;
                if let Some(food) = self.tables.food(id) {
                    let (hp, _) = arbiter::stat(&frame, HITPOINTS_STAT);
                    self.schedule
                        .admitted(OpKind::Eat, tick, 0, false, InputEffect::Food(food));
                    self.eat_admission_tick = tick;
                    self.eat_id = id;
                    self.eat_count = food_count(&frame, id);
                    self.eat_hp = hp.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                } else if self
                    .tables
                    .selected()
                    .item_by_alias("macro_triffidfruit")
                    .is_some_and(|fruit| fruit.id == id)
                {
                    self.schedule
                        .admitted(OpKind::Drink, tick, 0, false, InputEffect::CureFruit);
                    self.flags |= FLAG_CURE_FRUIT;
                    self.drink_count = u8::try_from(food_count(&frame, id)).unwrap_or(u8::MAX);
                }
            }
            _ => {}
        }
    }

    /// Standalone upkeep, including a combat child's walk out.
    pub fn tick(
        &mut self,
        snapshot: &SnapshotView<'_>,
        condition: Option<&BotCondition>,
        cure_policy: CurePoison,
    ) -> Option<GuardOp> {
        let frame = Frame::borrow(*snapshot)?;
        let stats = self.observe(&frame)?;
        let upkeep = Upkeep {
            condition,
            cure_policy,
            approach: Approach::default(),
            poison_fire: crate::survival::math::poison_fire(
                condition,
                &self.threats,
                &self.tables,
                frame.tick,
            ),
            pending_damage: Some(0),
            raise_prayer: true,
        };
        self.propose_upkeep(snapshot, &frame, stats, upkeep)
    }

    /// Settle prior upkeep on every new player edge. Another input owner can
    /// suppress new proposals without hiding the observations.
    pub fn tick_walk(
        &mut self,
        snapshot: &SnapshotView<'_>,
        condition: Option<&BotCondition>,
        cure_policy: CurePoison,
        route: Option<GuardRoute<'_>>,
        input: WalkInput,
    ) -> Option<WalkObservation> {
        let frame = Frame::borrow(*snapshot)?;
        let stats = self.observe(&frame)?;
        let WalkInput::Upkeep { raise_prayer } = input else {
            return None;
        };
        if stats.hp <= 0 {
            return None;
        }
        let hp = stats.hp;
        let poison_pulse =
            crate::survival::math::poison_fire(condition, &self.threats, &self.tables, frame.tick);
        let upkeep = Upkeep {
            condition,
            cure_policy,
            approach: route.map_or_else(Approach::default, |route| route.approach(frame.here)),
            poison_fire: poison_pulse,
            pending_damage: self.threats.pending_raw_damage(frame.tick),
            raise_prayer,
        };
        let op = self.propose_upkeep(snapshot, &frame, stats, upkeep)?;
        Some(WalkObservation {
            hp,
            poison_pulse,
            op,
        })
    }

    fn observe(&mut self, frame: &Frame<'_>) -> Option<WalkStats> {
        let tick = frame.tick;
        if self.flags & FLAG_SEEN != 0 && tick == self.last_tick {
            return None;
        }
        self.flags |= FLAG_SEEN;
        self.last_tick = tick;
        self.threats.observe(frame, &self.tables, tick);
        let (hp, hp_max) = arbiter::stat(frame, HITPOINTS_STAT);
        self.settle_eat(frame, tick, hp, hp_max);
        let (prayer, prayer_base) = arbiter::stat(frame, PRAYER_STAT);
        if self.flags & FLAG_FOOD_ONLY == 0 {
            self.observe_protect(frame);
        }
        self.settle_drink(frame, tick, prayer);
        Some(WalkStats {
            hp,
            hp_max,
            prayer,
            prayer_base,
        })
    }

    fn propose_upkeep(
        &mut self,
        snapshot: &SnapshotView<'_>,
        frame: &Frame<'_>,
        stats: WalkStats,
        upkeep: Upkeep<'_>,
    ) -> Option<GuardOp> {
        let op = self.propose(frame, stats, upkeep)?;
        if self.flags & FLAG_DEFER_LOCKS != 0 && self.locks_input(&op, snapshot) {
            return None;
        }
        Some(op)
    }

    fn choose_eat(
        &mut self,
        frame: &Frame<'_>,
        inputs: policy::EatInputs,
    ) -> Option<policy::EatChoice> {
        if self.flags & FLAG_FOOD_ALLOWED == 0 || self.blocks_follow(inputs.tick) {
            return None;
        }
        if inputs.tier() == policy::BiteTier::Critical {
            self.release_stale_bite(frame, inputs.tick, inputs.hp, inputs.hp_max);
        }
        if self.schedule.pending(OpKind::Eat) || self.schedule.unsettled[OpKind::Eat.index()] >= 3 {
            return None;
        }
        policy::eat_choice_excluding(
            frame,
            &self.tables,
            &self.schedule,
            inputs,
            self.protected_items.as_deref().unwrap_or(&[]),
        )
    }

    fn propose(
        &mut self,
        frame: &Frame<'_>,
        stats: WalkStats,
        upkeep: Upkeep<'_>,
    ) -> Option<GuardOp> {
        let WalkStats {
            hp,
            hp_max,
            prayer: points,
            prayer_base: base,
        } = stats;
        let tick = frame.tick;
        if self.blocks_follow(tick) {
            return Some(GuardOp::Locked {
                until: self.lock_end(tick)?,
            });
        }
        let raw_impact = |live: Option<i32>| {
            live.zip(upkeep.pending_damage)
                .map(|(live, raw)| live.saturating_add(raw))
        };
        let danger = raw_impact(self.threats.danger(frame, &self.tables, tick, false, false));
        if let Some(op) = self.cure_op(frame, upkeep.condition, upkeep.cure_policy, danger, tick) {
            return Some(op);
        }
        let burst = raw_impact(self.threats.burst(frame, &self.tables, tick, false, false));
        let poison_fire = upkeep.poison_fire;
        let eat_choice = self.choose_eat(
            frame,
            policy::EatInputs {
                danger,
                burst,
                poison_fire,
                hp,
                hp_max,
                tick,
                eat_floor: 0,
                top_up: upkeep.approach.top_up,
            },
        );
        if let Some(choice) = &eat_choice {
            self.eat_basis = choice.basis;
        }
        // Emergency: the old one-volley line, or the bite's critical floor
        // when the damage that can land before it takes effect is more.
        let lines = select::lines(danger, hp_max).with_poison(poison_fire);
        if (danger != Some(0) || poison_fire > 0)
            && hp
                <= lines
                    .emergency
                    .max(policy::critical_floor(danger, burst, hp_max, poison_fire))
        {
            if let Some(eat) = self.eat_op(frame, eat_choice) {
                return Some(eat);
            }
        }
        if self.flags & FLAG_FOOD_ONLY != 0 {
            return self.eat_op(frame, eat_choice);
        }
        let wanted = policy::wanted_protect(&self.threats, frame, &self.tables, tick, false, false)
            .or_else(|| {
                let style = upkeep.approach.protect?;
                select::protect_fact(&self.tables, style.into())
            });
        let Some(wanted) = wanted else {
            return self.eat_op(frame, eat_choice);
        };
        let Some(kind) = protect_kind(&self.tables, wanted) else {
            return self.eat_op(frame, eat_choice);
        };
        let on = select::prayer_on(frame, wanted.varp);
        if !on && !upkeep.raise_prayer {
            return self.eat_op(frame, eat_choice);
        }
        if points == 0
            && !self.schedule.pending(OpKind::Drink)
            && arbiter::potion_id(frame, &self.tables, PotionKind::Prayer).is_none()
            && self.flags & FLAG_NO_POINTS_REPORTED == 0
        {
            self.flags |= FLAG_NO_POINTS_REPORTED;
            return Some(GuardOp::Unprotectable {
                protect: kind,
                reason: GuardFailure::NoPrayerPoints,
            });
        }
        if base < wanted.level {
            let bit = kind_bit(kind);
            if self.unprotectable & bit != 0 {
                return self.eat_op(frame, eat_choice);
            }
            self.unprotectable |= bit;
            return Some(GuardOp::Unprotectable {
                protect: kind,
                reason: GuardFailure::PrayerLevel,
            });
        }
        if on {
            return self
                .maybe_floor_sip(frame, tick, points, base, hp, hp_max)
                .or_else(|| self.eat_op(frame, eat_choice));
        }
        let same_toggle = self.pending_com == wanted.button_com;
        if self.schedule.pending(OpKind::Prayer) && same_toggle {
            if !self.schedule.ready(OpKind::Prayer, tick) {
                return self.eat_op(frame, eat_choice);
            }
            self.schedule.timeout(OpKind::Prayer);
        }
        if !self.schedule.ready(OpKind::Prayer, tick) && same_toggle {
            return self.eat_op(frame, eat_choice);
        }
        if points == 0 {
            return self
                .drink(frame, tick, hp, hp_max, true)
                .or_else(|| self.eat_op(frame, eat_choice));
        }
        Some(GuardOp::IfButton {
            component: wanted.button_com,
        })
    }
    fn cure_op(
        &self,
        frame: &Frame<'_>,
        condition: Option<&BotCondition>,
        policy: CurePoison,
        danger: Option<i32>,
        tick: u16,
    ) -> Option<GuardOp> {
        let decision = cure::cure_choice(
            &CureInputs {
                cond: condition,
                danger,
                exposure: crate::survival::math::exposure(&self.threats, &self.tables, tick),
                policy,
                route_refused_for_poison: false,
                inventory: frame.inventory,
                tables: &self.tables,
                schedule: &self.schedule,
                clue_reserve: false,
                tick,
                q_unknown: self.tables.unknown_poison_pulse(),
                eat_floor: 0,
            },
            self.protected_items.as_deref().unwrap_or(&[]),
        );
        match decision {
            CureDecision::Drink { item, kind, .. } => {
                let name = item_name(frame, item)?;
                Some(GuardOp::Drink { name, kind })
            }
            CureDecision::EatFruit { item, .. } => {
                let name = item_name(frame, item)?;
                Some(GuardOp::Eat { name })
            }
            CureDecision::None | CureDecision::Needed { .. } => None,
        }
    }
    /// Whether the current observed HP exceeds the guard's food line for its
    /// current live danger estimate. Unknown danger is never considered safe.
    pub fn safe_to_stop(&self, snapshot: &SnapshotView<'_>) -> bool {
        let Some(frame) = Frame::borrow(*snapshot) else {
            return false;
        };
        let (hp, hp_max) = arbiter::stat(&frame, HITPOINTS_STAT);
        self.threats
            .danger(&frame, &self.tables, frame.tick, false, false)
            .is_some_and(|danger| hp > select::lines(Some(danger), hp_max).eat)
    }

    /// Retire the admitted protect and, while a switch is pending, the distinct
    /// prior style this guard already owned. The host settles both by observation.
    pub fn end(self) -> (GuardOp, Option<i32>) {
        let pending = self.pending_protect();
        let owned = (!self.raised_prayers.is_empty() && self.drop_component > 0)
            .then_some(self.drop_component);
        let component = pending.or(owned).unwrap_or(0);
        let fallback = pending.and_then(|pending| owned.filter(|owned| *owned != pending));
        (GuardOp::IfButton { component }, fallback)
    }

    fn maybe_floor_sip(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
        points: i32,
        base: i32,
        hp: i32,
        hp_max: i32,
    ) -> Option<GuardOp> {
        if !policy::prayer_sip_due(points, base) {
            return None;
        }
        self.drink(frame, tick, hp, hp_max, true)
    }

    fn drink(
        &mut self,
        frame: &Frame<'_>,
        tick: u16,
        hp: i32,
        hp_max: i32,
        gated: bool,
    ) -> Option<GuardOp> {
        if self.schedule.pending(OpKind::Drink) || !self.schedule.ready(OpKind::Drink, tick) {
            return None;
        }
        if gated {
            let danger = self.threats.danger(frame, &self.tables, tick, false, false);
            if hp <= select::lines(danger, hp_max).drink_gate {
                return None;
            }
        }
        let id = arbiter::potion_id(frame, &self.tables, PotionKind::Prayer)?;
        let name = frame
            .inventory
            .iter()
            .find(|row| row.def.id == id)
            .and_then(|row| row.def.name.as_deref())
            .map(Arc::<str>::from)?;
        Some(GuardOp::Drink {
            name,
            kind: PotionKind::Prayer,
        })
    }

    fn eat_op(&self, frame: &Frame<'_>, choice: Option<policy::EatChoice>) -> Option<GuardOp> {
        let choice = choice?;
        let id = choice.ordinary.or(choice.combo)?;
        let name = frame
            .inventory
            .iter()
            .find(|row| row.def.id == id)
            .and_then(|row| row.def.name.as_deref())
            .map(Arc::<str>::from)?;
        Some(GuardOp::Eat { name })
    }

    /// Settle an admitted bite on what the next frames show. Hitpoints rising
    /// is the heal; the count drop is the second witness that the server ran
    /// the bite, and it settles the bite only once the heal is seen, a hit
    /// lands first, or the food's own delay passes
    /// ([`crate::survival::eat::heal`]). The bite's one log line goes out here.
    fn settle_eat(&mut self, frame: &Frame<'_>, tick: u16, hp: i32, hp_max: i32) {
        if !self.schedule.pending(OpKind::Eat) {
            return;
        }
        let since = elapsed(tick, self.eat_admission_tick);
        let outcome = if hp.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16 > self.eat_hp {
            Some(eat::Outcome::Healed)
        } else if food_count(frame, self.eat_id) < self.eat_count {
            match self.tables.food(self.eat_id) {
                Some(food) => match eat::heal(
                    self.eat_hp,
                    hp,
                    // The server runs the click in the tick after its send.
                    since.saturating_sub(1),
                    food,
                ) {
                    eat::Heal::Pending => None,
                    eat::Heal::Rose => Some(eat::Outcome::Healed),
                    eat::Heal::Fell => Some(eat::Outcome::Fell),
                    eat::Heal::Unseen => Some(eat::Outcome::NoHeal),
                },
                None => Some(eat::Outcome::NoHeal),
            }
        } else if since >= u16::from(EAT_OBSERVATION_WINDOW_TICKS) {
            Some(eat::Outcome::NotRun)
        } else {
            None
        };
        if let Some(outcome) = outcome {
            self.conclude_eat(outcome, hp, hp_max);
        }
    }

    /// The critical tier never waits for a heal: when the pending bite already
    /// ran (its count dropped) and only the stale-HP rule holds it open, and
    /// the next-food clock allows another bite, the old bite ends as
    /// `no-heal-seen` so the next one can be chosen.
    fn release_stale_bite(&mut self, frame: &Frame<'_>, tick: u16, hp: i32, hp_max: i32) {
        if self.schedule.pending(OpKind::Eat)
            && food_count(frame, self.eat_id) < self.eat_count
            && self.schedule.ready(OpKind::Eat, tick)
        {
            self.conclude_eat(eat::Outcome::NoHeal, hp, hp_max);
        }
    }

    /// End the pending bite: its one log line, then its schedule row.
    fn conclude_eat(&mut self, outcome: eat::Outcome, hp: i32, hp_max: i32) {
        if let Some(food) = self.tables.food(self.eat_id) {
            eat::Bite {
                eater: eat::Eater::Guard,
                outcome,
                food_id: food.item_id,
                heal: food.heal,
                hp_before: i32::from(self.eat_hp),
                hp_max,
                basis: self.eat_basis,
                hp_after: hp,
            }
            .log();
        }
        if outcome == eat::Outcome::NotRun {
            self.schedule.timeout(OpKind::Eat);
        } else {
            self.schedule.settle(OpKind::Eat);
        }
        self.eat_id = 0;
        self.eat_count = 0;
        self.eat_hp = 0;
        self.eat_admission_tick = 0;
    }

    fn settle_drink(&mut self, frame: &Frame<'_>, tick: u16, points: i32) {
        if !self.schedule.pending(OpKind::Drink) {
            return;
        }
        if self.flags & FLAG_CURE_FRUIT != 0 {
            let observed = self
                .tables
                .selected()
                .item_by_alias("macro_triffidfruit")
                .is_some_and(|fruit| food_count(frame, fruit.id) < u16::from(self.drink_count));
            if observed {
                self.schedule.settle(OpKind::Drink);
                self.flags &= !FLAG_CURE_FRUIT;
                self.drink_count = 0;
            } else if self.schedule.ready(OpKind::Drink, tick) {
                self.schedule.timeout(OpKind::Drink);
                self.flags &= !FLAG_CURE_FRUIT;
                self.drink_count = 0;
            }
            return;
        }
        let doses = arbiter::doses(frame, &self.tables, self.drink_kind);
        let observed = (self.drink_kind == PotionKind::Prayer
            && points > i32::from(self.drink_points))
            || doses < i16::from(self.drink_count);
        if observed {
            self.schedule.settle(OpKind::Drink);
        } else if self.schedule.ready(OpKind::Drink, tick) {
            self.schedule.timeout(OpKind::Drink);
        }
    }
}

fn item_name(frame: &Frame<'_>, id: i32) -> Option<Arc<str>> {
    frame
        .inventory
        .iter()
        .find(|row| row.def.id == id)
        .and_then(|row| row.def.name.as_deref())
        .map(Arc::<str>::from)
}

#[cfg(test)]
#[path = "guard_upkeep_tests.rs"]
mod upkeep_tests;
