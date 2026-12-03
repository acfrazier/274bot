//! Conservative, pure route estimates. This module neither admits a walk nor
//! observes a live slot; callers retain the immutable route used by the plan.
//!
//! Routes, zones and wilderness reach this module only as `nav_planner::contract`
//! views (T5.1, I-nav-closure): the host manufactures them at the owner
//! boundary, and every retained zone identity is a pack-bound key, so a plan
//! judged against another pack's table is refused, never misindexed. A
//! zone's risk facts come from its facade kind view (`ZoneKindView`) and the
//! NPC-keyed [`RiskTables`]; no kind-row order or pack index reaches here.
mod facts;
mod fire;
mod geometry;
mod input;
pub mod odds;
mod poison;
mod replay;
pub mod supplies;
#[cfg(test)]
mod tests;
mod timeline;
pub mod walk_net;
use api::condition::PoisonState;
use api::WorldTile;
pub(crate) use facts::poison_unknown_v_rows;
pub use facts::*;
pub use fire::{
    fire_candidate, fire_candidate_cooperative, FireBounds, FireCandidate, FIRE_WORK_BUDGET,
};
/// Return the process-local build count for risk-table test assertions.
#[cfg(feature = "test-hooks")]
pub fn risk_table_build_count_for_test() -> usize {
    facts::build_count_for_test()
}
pub(crate) use geometry::walk_ticks;
pub use geometry::{build_plan, RoutePath};
pub use input::*;
use nav_planner::contract::{BoundZoneKey, ContractError, PackId, ZoneKey, ZoneTableView};
#[cfg(test)]
pub(crate) use replay::replay_bite;
pub use replay::{
    assess, assess_cooperative, candidate_cost, eat_line, estimated_floor, replay, Estimate,
    PoisonTest, ReplayResult,
};
use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
pub use supplies::{guarded_bound, Food, GuardTick};

pub(super) async fn checkpoint<F, U>(checkpoint: &mut F)
where
    F: FnMut() -> U,
    U: Future<Output = ()>,
{
    checkpoint().await;
}

/// Drive a risk kernel whose checkpoint is immediately ready. The async and
/// synchronous APIs therefore execute the same kernel without a runtime,
/// allocation, or unsafe pin projection.
pub(super) fn drive_synchronously<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("synchronous risk checkpoint suspended"),
    }
}

const MAX_PLAN_ROWS: usize = u16::MAX as usize;
const MAX_DISPLAY_ROWS: usize = 8;
const MAX_SUPPLY_ROWS: usize = 6;
const MAX_REASON_BYTES: usize = 1536;

/// Conservative owned-heap bounds for one assessment. `peak_bytes` includes
/// all simultaneous scratch and retained allocations; `retained_bytes` is
/// the largest returned `Arc<RouteAssessment>` and its separately backed
/// collections/reason. Sorting is in-place, and exact-capacity vectors make
/// their boxed conversions allocation-free. The retained input route and
/// pinned future layout are accounted for by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RiskHeapBounds {
    pub peak_bytes: usize,
    pub retained_bytes: usize,
}

/// Worst-case assessment heap under the existing u16 plan-count limits.
/// `None` means the checked upper-bound arithmetic cannot be represented.
pub fn assessment_heap_bounds() -> Option<RiskHeapBounds> {
    let plan_rows = MAX_PLAN_ROWS.checked_mul(std::mem::size_of::<ZoneInterval>())?;
    let crossing_rows = MAX_PLAN_ROWS.checked_mul(std::mem::size_of::<CrossingGeom>())?;
    let plan = plan_rows.checked_add(crossing_rows)?;
    let display = MAX_DISPLAY_ROWS.checked_mul(std::mem::size_of::<Crossing>())?;
    let supplies = MAX_SUPPLY_ROWS.checked_mul(std::mem::size_of::<SupplyNeed>())?;
    let arc_header = 2usize.checked_mul(std::mem::size_of::<usize>())?;
    let reason = arc_header.checked_add(MAX_REASON_BYTES)?;
    let allocation_alignment =
        std::mem::align_of::<RouteAssessment>().max(std::mem::align_of::<usize>());
    let alignment_slack = allocation_alignment.checked_sub(1)?.checked_mul(2)?;
    let assessment = arc_header
        .checked_add(std::mem::size_of::<RouteAssessment>())?
        .checked_add(alignment_slack)?;
    let retained_bytes = plan
        .checked_add(display)?
        .checked_add(supplies)?
        .checked_add(reason)?
        .checked_add(assessment)?;
    Some(RiskHeapBounds {
        peak_bytes: retained_bytes
            .checked_add(supplies::SCRATCH_HEAP_BYTES)?
            .checked_add(poison::SCRATCH_HEAP_BYTES)?
            .checked_add(fire::SCRATCH_HEAP_BYTES)?,
        retained_bytes,
    })
}

/// Worst-case total heap while the host retains an assessment. Admission no
/// longer projects a second plan or crossing-obligation bitset.
pub fn admission_peak_heap_bytes() -> Option<usize> {
    Some(assessment_heap_bounds()?.peak_bytes)
}

/// A facade refusal: the route, plan, key or exemption belongs to another
/// nav pack, or names a row this pack does not have.
fn nav_identity(_: ContractError) -> UnknownWhy {
    UnknownWhy::NavIdentity
}

/// Evidence-calibrated tuning, not a survival proof (design §2).
pub mod consts {
    pub const STOP_NUM: i32 = 3;
    pub const STOP_DEN: i32 = 2;
    pub const LAG: i32 = 2;
    /// Shared ranged flight is ceil((32 + 5 * distance) / 30).
    /// Tuning/inference: 289 has no pure-ranged rows. Future rows whose derived
    /// flight exceeds this cap are explicitly unsupported, never understated.
    pub const PROJ_LAG: i32 = 3;
    pub const PACE_AHEAD: u16 = 2;
    pub const TOPUP_WINDOW: i32 = 30;
    pub const POISON_PERIOD: i32 = 30;
    /// Admitted chance of death over one route (operator Q1, 2026-10-29).
    pub const DEATH_BOUND: f64 = 0.01;
    /// Ticks after the last combat the player had before another NPC may
    /// attack in single-way combat: content `npc_combat.rs2:374-378`
    /// (`lastcombat + 8 > map_clock` refuses the attack).
    pub const SINGLE_WAY_LULL: u8 = 8;
    /// An NPC's poison timer fires every 30 ticks (`npc_settimer(30)`,
    /// content `npc_poison.rs2:39`; the engine counts it in `Npc.ts:551`).
    pub const NPC_POISON_PERIOD: u32 = 30;
    /// Greatest `poison_severity` of a player's weapon or ammunition in the
    /// selected content (`param=poison_severity,30` in
    /// `skill_combat/configs/{melee,ranged}`; the 55 on the Kalphite is an
    /// NPC's own poison on a player). Each timer fire lowers `%npc_poison`
    /// by one (`npc_poison.rs2:5`) and the poison clears at zero, so one
    /// poison lasts at most this many fires.
    pub const NPC_POISON_MAX_SEVERITY: u32 = 30;
    /// Ticks from a player's hit or poison fire to the death script that
    /// clears the combat timer: a queued hit lands after at most
    /// `(41 + 35 + 5 * 15) / 30 + 1 = 6` ticks (`projectile.rs2:7-11`,
    /// `player_ranged.rs2:68-70`, `npc_death.rs2:16`), and the death queue
    /// (`npc_poison.rs2:13`, `npc_combat.rs2:93`) takes at most 2 more.
    pub const OWN_DAMAGE_QUEUE_TICKS: u32 = 10;
    /// Longest time that an own poison can stay pending: `severity * period`
    /// plus queue ticks; see [`super::OwnActivity`].
    pub const OWN_POISON_WINDOW: u32 =
        NPC_POISON_MAX_SEVERITY * NPC_POISON_PERIOD + OWN_DAMAGE_QUEUE_TICKS;
    /// Shared cap for scheduled attacks, fixed hazards and poison pulses.
    pub const MAX_EVENTS: usize = 2048;
}

/// A validated engine coordinate, preserving all supported world tiles in 4 B.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackedTile(u32);
impl PackedTile {
    pub fn new(tile: WorldTile) -> Result<Self, UnknownWhy> {
        if !(0..=16383).contains(&tile.x)
            || !(0..=16383).contains(&tile.z)
            || !(0..=3).contains(&tile.level)
        {
            return Err(UnknownWhy::Overflow);
        }
        Ok(Self(
            tile.x as u32 | ((tile.z as u32) << 14) | ((tile.level as u32) << 28),
        ))
    }
    pub fn tile(self) -> WorldTile {
        WorldTile {
            x: (self.0 & 0x3fff) as i32,
            z: ((self.0 >> 14) & 0x3fff) as i32,
            level: ((self.0 >> 28) & 3) as i32,
        }
    }
}
/// Complete geometry for one engaged zone. The bound zone key supplies the
/// canonical group key and exact stationary shape through the pack's table
/// view; indices address the retained immutable route. NPC ids outside i16
/// are explicitly Unknown(Overflow).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoneInterval {
    pub spawn: PackedTile,
    ident: i16,
    /// The engaged zone row, bound to the pack the plan was built on.
    pub zone: BoundZoneKey,
    /// Why the row's kind is unsupported for the assessed world, if it is.
    unknown: Option<UnknownKind>,
    /// First acquisition index, independent of attack reach.
    pub a: u16,
    /// Last attack-envelope index at or after acquisition.
    pub b: u16,
    /// First attack-envelope index; it can follow acquisition on entry.
    pub e: u16,
    /// Last attack-envelope index.
    pub f: u16,
    pub r: u8,
    pub reach: u8,
    pub max_hit: u8,
    pub rate: u8,
    pub style: Style,
    poison: u8,
    flags: u8,
}
/// Every field [`ZoneInterval::new`] validates and packs.
#[derive(Debug, Clone, Copy)]
pub struct ZoneIntervalSpec {
    pub zone: BoundZoneKey,
    pub ident: i32,
    pub spawn: WorldTile,
    pub a: u16,
    pub b: u16,
    pub e: u16,
    pub f: u16,
    pub r: u8,
    pub reach: u8,
    pub max_hit: u8,
    pub rate: u8,
    pub style: Style,
    pub poison: u8,
    pub unknown: Option<UnknownKind>,
    pub ap: bool,
    pub hazard: bool,
}
impl ZoneInterval {
    pub fn new(spec: ZoneIntervalSpec) -> Result<Self, UnknownWhy> {
        let ZoneIntervalSpec {
            zone,
            ident,
            spawn,
            a,
            b,
            e,
            f,
            r,
            reach,
            max_hit,
            rate,
            style,
            poison,
            unknown,
            ap,
            hazard,
        } = spec;
        if ident < -1 || a > b || e > b || f < b || (a == 0 && e > 0) {
            return Err(UnknownWhy::Overflow);
        }
        Ok(Self {
            spawn: PackedTile::new(spawn)?,
            ident: i16::try_from(ident).map_err(|_| UnknownWhy::Overflow)?,
            zone,
            unknown,
            a,
            b,
            e,
            f,
            r,
            reach,
            max_hit,
            rate,
            poison,
            style,
            flags: (u8::from(ap) << 1) | (u8::from(hazard) << 2),
        })
    }
    pub fn ident(self) -> i32 {
        i32::from(self.ident)
    }
    /// The canonical opt-out identity of the engaged row: its group key when
    /// the pack groups it, else the zone key. Refused against another pack.
    pub fn key(self, zones: ZoneTableView<'_>) -> Result<ZoneKey, UnknownWhy> {
        let view = zones.zone(self.zone).map_err(nav_identity)?;
        Ok(view.group().unwrap_or(self.zone).key())
    }
    pub fn unknown(self) -> bool {
        self.unknown.is_some()
    }
    /// The unsupported class behind [`Self::unknown`].
    pub fn unknown_kind(self) -> Option<UnknownKind> {
        self.unknown
    }
    /// The content pulse bound for this kind, before world and immunity checks.
    pub const fn poison(self) -> u8 {
        self.poison
    }
    pub fn ap(self) -> bool {
        self.flags & 2 != 0
    }
    pub fn hazard(self) -> bool {
        self.flags & 4 != 0
    }
    /// Damage starts only after both acquisition and attack reach.
    fn attack_first(&self) -> u16 {
        self.a.max(self.e)
    }
    /// The origin-to-first-exit interval is exposure, not entry authority.
    pub fn escaping(self) -> bool {
        self.a == 0 && self.e == 0
    }
    /// S2 always sums. S3 may set this only after its coverage/census gate.
    pub fn single_safe(self) -> bool {
        self.flags & 8 != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossingGeom {
    pub first: u16,
    pub last: u16,
    pub env_first: u16,
    pub env_last: u16,
    pub intervals: (u16, u16),
    pub retreat: u16,
    pub forward: u16,
    pub leg: u8,
    /// Style credited by the assessment, independent of the display limit.
    pub(super) pre_raise: Option<Style>,
}
impl CrossingGeom {
    pub const NONE: u16 = u16::MAX;
    pub fn has_way_out(self) -> bool {
        self.retreat != Self::NONE || self.forward != Self::NONE
    }
}
#[derive(Debug, Default)]
pub struct RoutePlan {
    /// False only when geometry could not be assessed. An empty complete plan
    /// proves there is no entering crossing, even when live inputs are unknown.
    pub complete: bool,
    /// The pack whose table built this plan; `None` on an incomplete plan.
    /// Admission refuses a plan against another pack's table.
    pub pack: Option<PackId>,
    pub intervals: Box<[ZoneInterval]>,
    pub crossings: Box<[CrossingGeom]>,
    // Walk-leg starts are derived from the retained route, not separately allocated.
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crossing {
    pub key: ZoneKey,
    pub first: u16,
    pub last: u16,
    pub ticks: u16,
    pub worst: u16,
    pub volley: u8,
    pub max_hit: u8,
    pub rate: u8,
    /// Largest content pulse applied during this crossing. Excludes the account's own poison.
    pub poison: u8,
    pub style: Style,
    pub floor_deep: u8,
    pub bites: u8,
    pub single: bool,
    pub protect_credited: bool,
    pub unknown: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoNeed {
    Protect { style: Style, level: u8 },
    PrayerPoints { needed: u16 },
    Antifire,
    Armour,
    Antipoison,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupplyNeed {
    Food {
        heal_at_least: u8,
        heal_at_most: u8,
        count: u8,
        item: Option<i32>,
    },
    Info(InfoNeed),
}
/// Content poison exposure and the first charged mark, on the assessment clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoisonReceipt {
    /// Largest applied content pulse. Does not include the account pulse.
    pub pulse: u8,
    pub first_hit: Option<u16>,
    pub first_mark: Option<u16>,
}

#[derive(Debug)]
pub struct RouteAssessment {
    pub verdict: Verdict,
    pub plan: RoutePlan,
    pub crossings: Box<[Crossing]>,
    pub more: u8,
    pub supplies: Box<[SupplyNeed]>,
    pub hp_after: u8,
    pub volley: u8,
    /// Conservative probability of death with the carried food guard.
    pub bound: f64,
    /// Upper bounds under armed accounting only. `bound` keeps its independent meaning.
    pub fire: Option<f64>,
    pub death_before_fire: Option<f64>,
    pub poison: PoisonReceipt,
    /// How unknown poison affected the admission bound, if it was relevant.
    pub poison_test: PoisonTest,
    pub input: RiskInput,
    pub generation: u64,
    pub reason: Arc<str>,
}

/// S2a has no scene-coverage certificate: the identity-uncertain live/estimated
/// union is always summed, even with a built or count-limited nearby scene.
pub fn attacker_count(live: u16, estimated: u16) -> Result<u16, UnknownWhy> {
    live.checked_add(estimated).ok_or(UnknownWhy::Overflow)
}

/// One declared exposure used to size stage supplies. Crossing admission still
/// evaluates the actual route; this record never grants movement permission.
#[derive(Debug, Clone, Copy)]
pub struct SupplyExposure {
    pub ident: i32,
    pub kind: KindRisk,
    pub ticks: u16,
}

const _: () = assert!(std::mem::size_of::<SupplyExposure>() <= 20);

/// Evaluate declared exposures in order with the same event distributions,
/// food threshold and 1% admission bound as route assessment.
pub fn supply_bound(
    exposures: &[SupplyExposure],
    input: &RiskInput,
    tables: &crate::combat::tables::CombatTables,
    food: Food,
) -> Result<odds::DeathBound, UnknownWhy> {
    timeline::with_event_buffer(|events| {
        events.clear();
        let mut start = 0u16;
        let (mut poison, mut poison_first) = match timeline::known_poison_charge(
            input.poison,
            input.tick,
            tables.unknown_poison_pulse(),
        )? {
            timeline::PoisonCharge::Known { per_tick, first } => (per_tick, first),
            timeline::PoisonCharge::None | timeline::PoisonCharge::Unknown { .. } => (0, u16::MAX),
        };
        for exposure in exposures {
            let kind = exposure.kind;
            if let Some(why) = kind.unknown_for() {
                return Err(UnknownWhy::Kind(why));
            }
            if kind.rate == 0 || exposure.ticks == 0 {
                return Err(UnknownWhy::MissingFacts);
            }
            let (event_kind, hit) = if kind.shared_attack() {
                (
                    odds::EventKind::Attack,
                    timeline::npc_hit(exposure.ident, kind.attack_roll, input, tables)?,
                )
            } else {
                (odds::EventKind::Certain, odds::HitChance::ceil_from(0.0))
            };
            let end = start
                .checked_add(exposure.ticks)
                .ok_or(UnknownWhy::Overflow)?;
            let mut tick = start;
            while tick < end {
                events.push(odds::Event {
                    tick,
                    kind: event_kind,
                    amount: kind.max_hit,
                    hit,
                })?;
                if kind.hazard() {
                    break;
                }
                tick = tick
                    .checked_add(u16::from(kind.rate))
                    .ok_or(UnknownWhy::Overflow)?;
            }
            if kind.poison != 0 {
                poison = poison.max(kind.poison);
                poison_first = poison_first.min(start);
            }
            start = end;
        }
        let mut tick = poison_first;
        while poison != 0 && tick < start {
            events.push(odds::Event {
                tick,
                kind: odds::EventKind::Poison,
                amount: poison,
                hit: odds::HitChance::ceil_from(0.0),
            })?;
            tick = tick.checked_add(30).ok_or(UnknownWhy::Overflow)?;
        }
        guarded_bound(events.events(), input.hp, input.hp_max, food, |tick| {
            let mut start = 0u16;
            for exposure in exposures {
                let end = start.saturating_add(exposure.ticks);
                if tick < end {
                    let hit = i32::from(exposure.kind.max_hit);
                    return GuardTick {
                        danger: Some(hit),
                        burst: Some(if exposure.kind.hazard() {
                            hit
                        } else {
                            hit.saturating_mul(crate::combat::policy::hits_before_bite(
                                exposure.kind.rate,
                            ))
                        }),
                        poison_fire: i32::from(poison),
                        eat_floor: 0,
                        top_up: false,
                        input_locked: false,
                    };
                }
                start = end;
            }
            GuardTick {
                danger: Some(0),
                burst: Some(0),
                poison_fire: i32::from(poison),
                eat_floor: 0,
                top_up: false,
                input_locked: false,
            }
        })
    })
}
