//! Protection, food and poison upkeep for a followed walk. The guard never
//! attacks, flicks, or dispatches movement.
use super::arbiter;
use super::frame::Frame;
use super::prayer::RaisedPrayers;
use super::risk::RouteAssessment;
use super::schedule::{elapsed, reached, OpKind, Schedule};
use super::select;
use super::tables::{CombatTables, PotionKind};
use super::threats::ThreatSet;
use crate::native::WalkRequest;
use crate::survival::cure::CurePoison;
use crate::survival::eat;
use api::condition::BotCondition;
use api::selected::ClientRevision;
use api::snapshot::SnapshotView;
use nav_planner::contract::RouteView;
use std::sync::{Arc, LazyLock};

mod approach;
mod upkeep;
use approach::Approach;

pub const MIN_PROTECT_PRAYER_LEVEL: i32 = 37;
const PRAYER_STAT: i32 = 5;
const HITPOINTS_STAT: i32 = 3;

/// The upkeep a walk guard may spend: food, and whether it is food only.
#[derive(Clone, Copy)]
struct UpkeepScope {
    food_allowed: bool,
    food_only: bool,
}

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

/// The upkeep authority a slot observer inherits from its owning walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObserverUpkeep {
    pub may_eat: bool,
    pub may_protect: bool,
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
            UpkeepScope {
                food_allowed: request.allow.food,
                food_only: false,
            },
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
        let scope = UpkeepScope {
            food_allowed: request.allow.food,
            food_only: true,
        };
        Ok(Self::new(tables, scope, protected_items))
    }

    /// Construct a slot observer with the upkeep authority of the owning walk.
    /// Unlike explicit script protect, observation does not require the account
    /// to be able to raise a protection prayer.
    pub fn observer(
        tables: Arc<CombatTables>,
        upkeep: ObserverUpkeep,
        protected_items: Option<Arc<[super::FoodReserve]>>,
    ) -> Self {
        let ObserverUpkeep {
            may_eat,
            may_protect,
        } = upkeep;
        let scope = UpkeepScope {
            food_allowed: may_eat,
            food_only: !may_protect,
        };
        Self::new(tables, scope, protected_items)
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

    fn new(
        tables: Arc<CombatTables>,
        scope: UpkeepScope,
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
            flags: if scope.food_allowed {
                FLAG_FOOD_ALLOWED
            } else {
                0
            } | if scope.food_only { FLAG_FOOD_ONLY } else { 0 },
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

    /// Whether the current observed HP exceeds the guard's food line for its
    /// current live danger estimate. Unknown danger is never considered safe.
    pub fn safe_to_stop(&self, snapshot: &SnapshotView<'_>) -> bool {
        let Some(frame) = Frame::borrow(*snapshot) else {
            return false;
        };
        let (hp, hp_max) = arbiter::stat(&frame, HITPOINTS_STAT);
        self.threats
            .danger(
                &frame,
                &self.tables,
                frame.tick,
                super::policy::Defences {
                    shield: false,
                    antifire: false,
                },
            )
            .is_some_and(|danger| hp > select::lines(Some(danger), hp_max).eat)
    }

    /// Retire the admitted protect and, while a switch is pending, the distinct
    /// prior style this guard already owned. The host settles both by observation.
    pub fn end(self) -> (GuardOp, Option<i32>) {
        let pending = self.pending_protect();
        let owned = (!self.raised_prayers.is_empty() && self.drop_component > 0)
            .then_some(self.drop_component);
        let component = pending.or(owned).unwrap_or(0);
        let fallback = match (pending, owned) {
            (Some(pending), Some(owned)) if owned != pending => Some(owned),
            _ => None,
        };
        (GuardOp::IfButton { component }, fallback)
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
