//! Allocation-free runtime wake and net-risk floor for an already admitted walk.
use super::consts::{LAG, PACE_AHEAD, TOPUP_WINDOW};
use super::fire::{paced_floor, Floor};
use super::odds::{self, Event, EventKind, HitChance};
use super::{CrossingGeom, KindRisk, RouteAssessment, RoutePath, Style, UnknownKind, ZoneInterval};
use crate::combat::arbiter;
use crate::combat::frame::Frame;
use crate::combat::policy;
use crate::combat::select;
use crate::combat::tables::CombatTables;
use crate::combat::threats::{StyleObs, ThreatSet};
use crate::combat::ActorKind;
use api::snapshot::WorldTile;
use nav_planner::contract::{RouteView, WildernessView, ZoneTableView};

const RUNTIME_WORK_BUDGET: usize = 65_536;
const MAX_DYNAMIC_EXIT_STEPS: usize = 128;
// Engine A's W2 paths deviated by up to four tiles from the retained leg.
// This only recovers the estimate cursor. It does not certify a movement send.
const MAX_CURSOR_DRIFT: u32 = 4;

/// A borrowed route and the pack-bound facts built for that exact route.
#[derive(Clone, Copy)]
pub struct NetRoute<'a> {
    pub path: RouteView<'a>,
    pub assessment: &'a RouteAssessment,
    pub zones: ZoneTableView<'a>,
    pub wilderness: WildernessView<'a>,
}

/// Runtime fire and eating floors; this kernel never dispatches movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetRisk {
    pub fire_floor: Option<i32>,
    pub eat_floor: i32,
    pub top_up: bool,
    pub pre_raise: Option<Style>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Geometry {
    Outside,
    Inside,
    Unknown,
}

fn classify_geometry(mask: Option<bool>, fallback: Option<bool>) -> Geometry {
    match mask {
        Some(true) => Geometry::Inside,
        Some(false) => Geometry::Outside,
        None => match fallback {
            Some(true) => Geometry::Inside,
            Some(false) => Geometry::Outside,
            None => Geometry::Unknown,
        },
    }
}

#[derive(Debug, Clone, Copy)]
struct WakeFacts {
    live: bool,
    pending: bool,
    poison: bool,
    envelope: bool,
    approaching: bool,
}

const fn wake_required(facts: WakeFacts) -> bool {
    facts.live || facts.pending || facts.poison || facts.envelope || facts.approaching
}

fn add_pending(damage: i32, pending: Option<i32>) -> i32 {
    match pending {
        Some(value) if value >= 0 => damage.saturating_add(value),
        Some(_) | None => i32::MAX,
    }
}

#[derive(Clone, Copy)]
struct FootCursor<'a> {
    index: u16,
    leg: u8,
    start: usize,
    end: usize,
    tiles: &'a [WorldTile],
}

impl FootCursor<'_> {
    fn tile(self, index: u16) -> WorldTile {
        self.tiles[usize::from(index) - self.start]
    }
}

#[derive(Clone, Copy)]
struct Rejoin {
    here: WorldTile,
    anchor: WorldTile,
    ticks: i32,
}

impl Rejoin {
    fn new(here: WorldTile, anchor: WorldTile) -> Option<Self> {
        (here != anchor).then(|| Self {
            here,
            anchor,
            ticks: super::walk_ticks(
                here.x.abs_diff(anchor.x).max(here.z.abs_diff(anchor.z)) as usize
            )
            .expect("a bounded cursor drift fits the walk clock"),
        })
    }

    fn tiles(self) -> impl Iterator<Item = WorldTile> {
        // Bound exposure over the small rectangle, not a guessed diagonal.
        let x = self.here.x.min(self.anchor.x)..=self.here.x.max(self.anchor.x);
        let z = self.here.z.min(self.anchor.z)..=self.here.z.max(self.anchor.z);
        x.flat_map(move |x| z.clone().map(move |z| WorldTile { x, z, ..self.here }))
    }
}

#[derive(Clone, Copy)]
struct LiveRisk {
    tile: Option<WorldTile>,
    size: u8,
    radius: u32,
    max_hit: i32,
    rate: u8,
    poison: u8,
    style: Style,
    movement_known: bool,
    damage_known: bool,
}

impl LiveRisk {
    const EMPTY: Self = Self {
        tile: None,
        size: 1,
        radius: 0,
        max_hit: 0,
        rate: 0,
        poison: 0,
        style: Style::Unknown,
        movement_known: false,
        damage_known: false,
    };
}

struct LiveRows {
    rows: [LiveRisk; 4],
    len: usize,
    global_unknown: bool,
}

#[derive(Clone, Copy)]
struct Protection {
    active: Option<StyleObs>,
    points: i32,
}

impl Protection {
    fn protects(self, style: Style, ticks: i32) -> bool {
        let Some(observation) = style_observation(style) else {
            return false;
        };
        let ticks = ticks.max(0);
        let needed = ticks / 5 + 2 + i32::from(ticks % 5 >= 2);
        self.active == Some(observation) && self.points >= needed
    }
}

#[derive(Clone, Copy)]
struct NetCost {
    damage: i32,
    margin: i32,
}

impl NetCost {
    const UNBOUNDED: Self = Self {
        damage: i32::MAX,
        margin: i32::MAX,
    };

    fn fire(self) -> i32 {
        self.damage.saturating_add(self.margin.max(2))
    }

    fn floor(self, hp_max: u8) -> i32 {
        if self.damage == i32::MAX {
            return i32::MAX;
        }
        // This corridor uses the sum of raw maximum hits, one poison
        // envelope and the W2 launch reserve. Their point masses commute.
        // Keep one capped event rather than allocating a list of maxima.
        let damage = self.fire().saturating_sub(1).min(i32::from(hp_max)) as u8;
        odds::escape_floor(
            &[Event {
                tick: 0,
                kind: EventKind::Certain,
                amount: damage,
                hit: HitChance::ceil_from(0.0),
            }],
            hp_max,
            super::consts::DEATH_BOUND,
        )
        .map_or(i32::MAX, i32::from)
    }

    fn without_current_poison(self, poison_fire: i32) -> i32 {
        if self.damage == i32::MAX || poison_fire < 0 {
            i32::MAX
        } else {
            self.damage.saturating_sub(poison_fire)
        }
    }
}

#[derive(Clone, Copy, Default)]
struct PositionClock {
    arrived: i32,
    wait: i32,
}

impl PositionClock {
    fn projected(first: usize, index: usize, delay: i32) -> Self {
        if index == first {
            Self {
                arrived: 0,
                wait: delay,
            }
        } else {
            Self {
                arrived: delay.saturating_add(run_ticks(index - first)),
                wait: 0,
            }
        }
    }

    fn leaves(self) -> i32 {
        self.arrived.saturating_add(self.wait)
    }
}

struct Work {
    remaining: usize,
    exhausted: bool,
}

impl Work {
    const fn new() -> Self {
        Self::limited(RUNTIME_WORK_BUDGET)
    }

    const fn limited(remaining: usize) -> Self {
        Self {
            remaining,
            exhausted: false,
        }
    }

    fn charge(&mut self) -> bool {
        if self.remaining == 0 {
            self.exhausted = true;
            false
        } else {
            self.remaining -= 1;
            true
        }
    }
}

/// Evaluate the already-observed runtime rows against the retained foot path.
///
/// `None` is deliberately limited to a genuinely dormant walk. Every unknown
/// input that can affect a live floor wakes the kernel and fails closed.
pub(crate) fn evaluate(
    route: Option<NetRoute<'_>>,
    frame: &Frame<'_>,
    threats: &ThreatSet,
    tables: &CombatTables,
    poison_fire: i32,
    pending_damage: Option<i32>,
    movement_delay: Option<u16>,
) -> Option<NetRisk> {
    let live = collect_live(frame, threats, tables);
    let pending_active = pending_damage != Some(0);
    let live_active = live.len != 0 || live.global_unknown;
    let mut work = Work::new();
    let acquired = route.map_or(Some(false), |route| {
        acquisition_at(route, frame.here, &mut work)
    });
    if !live_active
        && !pending_active
        && poison_fire == 0
        && acquired == Some(false)
        && route.is_none_or(|route| route.assessment.plan.intervals.is_empty())
    {
        return None;
    }
    let cursor = route
        .and_then(valid_route)
        .and_then(|path| locate_cursor(path, frame.here));
    let rejoin = cursor.and_then(|cursor| Rejoin::new(frame.here, cursor.tile(cursor.index)));
    let exact_index = cursor
        .filter(|_| rejoin.is_none())
        .map(|cursor| cursor.index);
    let plan_envelope = route.is_some_and(|route| {
        plan_risk_at(route, frame.here, exact_index, &mut work).unwrap_or(true)
    });
    let mut approaching = route
        .zip(cursor)
        .into_iter()
        .flat_map(|(route, cursor)| approaching_crossings(route, cursor, rejoin.is_some()))
        .peekable();
    let top_up = approaching.peek().is_some();
    let active = wake_required(WakeFacts {
        live: live_active,
        pending: pending_active,
        poison: poison_fire != 0,
        envelope: plan_envelope || acquired != Some(false),
        approaching: top_up,
    });
    if !active {
        return None;
    }
    let Some(delay) = movement_delay.map(i32::from) else {
        // An input owner with no bounded release cannot establish a priced
        // departure. An approach alone is not exposure while motion is held.
        let exposed = plan_envelope
            || acquired != Some(false)
            || live_active
            || pending_active
            || poison_fire != 0;
        return Some(NetRisk {
            fire_floor: exposed.then_some(i32::MAX),
            eat_floor: if exposed { i32::MAX } else { 0 },
            top_up,
            pre_raise: None,
        });
    };

    let protection = Protection {
        active: select::active_protect(frame, tables),
        points: arbiter::stat(frame, 5).0,
    };
    let pre_raise = approaching
        .find_map(|crossing| crossing.pre_raise)
        .filter(|style| style_observation(*style) != protection.active);
    if acquired.is_none()
        || route.zip(rejoin).is_some_and(|(route, rejoin)| {
            rejoin
                .tiles()
                .any(|tile| tile != frame.here && acquisition_at(route, tile, &mut work).is_none())
        })
    {
        // A shortcut acquired a zone the plan cannot price. No finite join
        // or exit estimate is available for this edge.
        return Some(NetRisk {
            fire_floor: Some(i32::MAX),
            eat_floor: i32::MAX,
            top_up,
            pre_raise,
        });
    }
    let next_volley = live_volley(&live, protection, LAG);

    let mut fire_floor = None;
    let mut eat_floor = 0;
    let max_hp = u8::try_from(arbiter::stat(frame, 3).1)
        .ok()
        .filter(|hp| *hp != 0)
        .or_else(|| route.map(|route| route.assessment.input.hp_max))
        .unwrap_or(0);
    match route.zip(cursor) {
        Some((route, cursor)) => {
            let corridor = Corridor {
                route,
                cursor,
                rejoin,
                live: &live,
                protection,
                poison_fire,
                pending_damage,
            };
            let first = usize::from(cursor.index);
            let last = cursor.end.saturating_sub(1);
            let pace_end = first.saturating_add(usize::from(PACE_AHEAD)).min(last);
            let rejoin_delay = rejoin.map_or(0, |rejoin| rejoin.ticks);
            let position_clock = |index| {
                let delay = if index == first {
                    delay
                } else {
                    delay.saturating_add(rejoin_delay)
                };
                PositionClock::projected(first, index, delay)
            };
            let mut fire = None;
            for raw_index in first..=pace_end {
                let index = raw_index as u16;
                let current = index == cursor.index;
                let clock = position_clock(raw_index);
                let risky = live.global_unknown
                    || (current && (plan_envelope || pending_active || poison_fire != 0))
                    || risk_at(&corridor, index, clock.leaves(), &mut work).unwrap_or(true);
                if !risky {
                    continue;
                }
                let cost = minimum_candidate(&corridor, index, clock, false, &mut work);
                fire = Some(fire.unwrap_or(0).max(cost.floor(max_hp)));
            }
            fire_floor = fire;

            if next_volley != 0 {
                eat_floor = eat_floor.max(next_volley.saturating_mul(2).saturating_add(1));
            }
            let lookahead = caution_lookahead(route, cursor, &live, &mut work);
            let look_end = first.saturating_add(lookahead).min(last);
            for raw_index in first..=look_end {
                let index = raw_index as u16;
                let clock = position_clock(raw_index);
                if !live.global_unknown
                    && !(index == cursor.index && plan_envelope)
                    && !risk_at(&corridor, index, clock.leaves(), &mut work).unwrap_or(true)
                {
                    continue;
                }
                let cost = minimum_candidate(&corridor, index, clock, false, &mut work);
                eat_floor = eat_floor.max(
                    cost.without_current_poison(poison_fire)
                        .saturating_add(cost.margin.max(2))
                        .saturating_add(next_volley),
                );
            }
        }
        None => {
            if pending_active || live_active || plan_envelope || acquired == Some(true) {
                fire_floor = Some(i32::MAX);
                eat_floor = i32::MAX;
            } else if poison_fire > 0 {
                fire_floor = Some(
                    NetCost {
                        damage: poison_fire,
                        margin: 2,
                    }
                    .floor(max_hp),
                );
            }
        }
    }

    Some(NetRisk {
        fire_floor,
        eat_floor: eat_floor.saturating_add(poison_fire),
        top_up,
        pre_raise,
    })
}

/// A state class on the retained walk, before any live pursuit can be
/// present. The caller accounts for every possible pursuit and queued launch
/// separately. Only a forward subpath of this leg (or staying put) has an
/// execution certificate: the router proved no reverse or cross-hop move.
pub(super) fn planned_floor(
    route: NetRoute<'_>,
    leg: u8,
    tiles: &[WorldTile],
    first: usize,
    index: u16,
    poison: u8,
    budget: &mut super::fire::Work,
) -> Result<Floor, super::UnknownWhy> {
    let limit = budget.remaining().min(RUNTIME_WORK_BUDGET);
    let mut work = Work::limited(limit);
    let cursor = FootCursor {
        index,
        leg,
        start: first,
        end: first + tiles.len(),
        tiles,
    };
    let live = LiveRows {
        rows: [LiveRisk::EMPTY; 4],
        len: 0,
        global_unknown: false,
    };
    let corridor = Corridor {
        route,
        cursor,
        rejoin: None,
        live: &live,
        protection: Protection {
            active: None,
            points: 0,
        },
        poison_fire: i32::from(poison),
        pending_damage: Some(0),
    };
    let end = (usize::from(index) + usize::from(PACE_AHEAD)).min(cursor.end - 1) as u16;
    let floor = paced_floor((index..=end).map(|position| {
        if !work.charge() {
            return Floor::Unbounded;
        }
        let clock = PositionClock::projected(usize::from(index), usize::from(position), 0);
        let active = (position == index && poison != 0)
            || risk_at(&corridor, position, clock.leaves(), &mut work).unwrap_or(true);
        if !active {
            Floor::Dormant
        } else {
            let cost = minimum_candidate(&corridor, position, clock, true, &mut work);
            if cost.damage == i32::MAX {
                Floor::Unbounded
            } else {
                Floor::At(cost.floor(route.assessment.input.hp_max) as u8)
            }
        }
    }));
    budget.charge(limit - work.remaining)?;
    if work.exhausted {
        return Err(super::UnknownWhy::Overflow);
    }
    Ok(floor)
}

fn valid_route(route: NetRoute<'_>) -> Option<RoutePath<'_>> {
    let pack = route.path.pack();
    (route.assessment.plan.complete
        && route.assessment.plan.pack == Some(pack)
        && route.zones.pack() == pack)
        .then(|| RoutePath::new(route.path).ok())
        .flatten()
}

fn locate_cursor(path: RoutePath<'_>, here: WorldTile) -> Option<FootCursor<'_>> {
    let mut best: Option<((u32, u32), FootCursor<'_>)> = None;
    let mut ambiguous = false;
    let mut start = 0usize;
    for (leg, row) in super::geometry::projected_legs(path.view()).enumerate() {
        let super::geometry::PathLeg::Walk(tiles) = row else {
            if let super::geometry::PathLeg::Hold { attached, .. } = row {
                start += usize::from(!attached);
            }
            continue;
        };
        let end = start + tiles.len();
        for (local, tile) in tiles.iter().copied().enumerate() {
            if tile.level != here.level {
                continue;
            }
            let dx = tile.x.abs_diff(here.x);
            let dz = tile.z.abs_diff(here.z);
            let distance = dx.max(dz);
            if distance > MAX_CURSOR_DRIFT {
                continue;
            }
            let score = (distance, dx * dx + dz * dz);
            let index = (start + local) as u16; // RoutePath validates the index range.
            if let Some((old, cursor)) = best {
                if score >= old {
                    if score == old {
                        // Local ties fit in the paced window. A repeated exact
                        // tile, another leg or a loop outside it is ambiguous.
                        ambiguous |= distance == 0
                            || leg != usize::from(cursor.leg)
                            || index - cursor.index > PACE_AHEAD;
                    }
                    continue;
                }
            }
            best = Some((
                score,
                FootCursor {
                    index,
                    leg: leg as u8,
                    start,
                    end,
                    tiles,
                },
            ));
            ambiguous = false;
        }
        start = end;
    }
    best.filter(|_| !ambiguous).map(|(_, cursor)| cursor)
}

/// Indexed acquisition can find a zone omitted from the retained crossing.
/// `None` means an active acquisition has no bound row, or work ran out.
fn acquisition_at(route: NetRoute<'_>, tile: WorldTile, work: &mut Work) -> Option<bool> {
    let mut acquired = false;
    for zone in route.zones.containing(tile) {
        if !work.charge() {
            return None;
        }
        if !super::geometry::active(zone, &route.assessment.input, route.wilderness, tile) {
            continue;
        }
        let mut bound = false;
        let key = zone.key();
        for row in &route.assessment.plan.intervals {
            if !work.charge() {
                return None;
            }
            if row.zone == key {
                bound = true;
                break;
            }
        }
        if !bound {
            return None;
        }
        acquired = true;
    }
    Some(acquired)
}

fn row_geometry(zones: ZoneTableView<'_>, row: ZoneInterval, tile: WorldTile) -> Geometry {
    let Ok(zone) = zones.zone(row.zone) else {
        return Geometry::Unknown;
    };
    if tile.level != i32::from(zone.plane()) {
        return Geometry::Outside;
    }
    let fallback = if !zone.has_shape()
        && !row.hazard()
        && !row.unknown()
        && zone.kind().npc_id() == Some(row.ident())
    {
        let (spawn_x, spawn_z) = zone.spawn();
        Some(
            tile.x.abs_diff(spawn_x) <= u32::from(row.r)
                && tile.z.abs_diff(spawn_z) <= u32::from(row.r),
        )
    } else {
        None
    };
    classify_geometry(zone.threat_contains(tile), fallback)
}

fn attack_at(row: ZoneInterval, index: u16) -> bool {
    index >= row.a.max(row.e) && index <= row.b && index >= row.e && index <= row.f
}

fn plan_risk_at(
    route: NetRoute<'_>,
    tile: WorldTile,
    index: Option<u16>,
    work: &mut Work,
) -> Option<bool> {
    for row in route.assessment.plan.intervals.iter().copied() {
        if !work.charge() {
            return None;
        }
        if index.is_some_and(|index| !attack_at(row, index)) {
            continue;
        }
        match row_geometry(route.zones, row, tile) {
            Geometry::Outside => {}
            Geometry::Inside | Geometry::Unknown => return Some(true),
        }
    }
    Some(false)
}

/// A non-foot phase has no corridor certificate if its observed tile could
/// acquire a new row or stay within an already retained threat mask.
pub(super) fn continues_exposure(
    route: NetRoute<'_>,
    tile: WorldTile,
    budget: &mut super::fire::Work,
) -> Result<bool, super::UnknownWhy> {
    let limit = budget.remaining().min(RUNTIME_WORK_BUDGET);
    let mut work = Work::limited(limit);
    let exposed = acquisition_at(route, tile, &mut work) != Some(false)
        || plan_risk_at(route, tile, None, &mut work) != Some(false);
    budget.charge(limit - work.remaining)?;
    if work.exhausted {
        return Err(super::UnknownWhy::Overflow);
    }
    Ok(exposed)
}

fn approaching_crossings<'a>(
    route: NetRoute<'a>,
    cursor: FootCursor<'_>,
    off_path: bool,
) -> impl Iterator<Item = &'a CrossingGeom> {
    let crossings = &route.assessment.plan.crossings;
    let first = usize::from(cursor.index) + usize::from(!off_path);
    let from = crossings.partition_point(|crossing| usize::from(crossing.first) < first);
    let last = usize::from(cursor.index) + TOPUP_WINDOW as usize;
    crossings[from..]
        .iter()
        .take_while(move |crossing| usize::from(crossing.first) <= last)
        .filter(move |crossing| {
            crossing.leg == cursor.leg && crossing.intervals.0 != crossing.intervals.1
        })
}

fn collect_live(frame: &Frame<'_>, threats: &ThreatSet, tables: &CombatTables) -> LiveRows {
    let mut live = LiveRows {
        rows: [LiveRisk::EMPTY; 4],
        len: 0,
        global_unknown: threats.has_overflow(frame.tick)
            || threats.has_unattributed_event(frame.tick),
    };
    for threat in threats.iter(frame.tick) {
        let index = usize::from(threat.actor.index);
        if live.len == live.rows.len() {
            live.global_unknown = true;
            break;
        }
        let mut row = LiveRisk::EMPTY;
        match threat.actor.kind {
            ActorKind::Npc => {
                let npc = frame.npcs.iter().find(|npc| npc.index == index);
                let kind = tables
                    .npc(threat.ident)
                    .map(|npc| KindRisk::from_npc(npc, tables));
                let actual = npc.filter(|npc| {
                    npc.r#type.and_then(|ident| i32::try_from(ident).ok()) == Some(threat.ident)
                });
                if let Some(npc) = actual {
                    row.tile = Some(npc.network);
                    row.size = u8::try_from(npc.size)
                        .ok()
                        .filter(|size| *size != 0)
                        .unwrap_or(1);
                    row.max_hit = i32::from(threat.max_hit_est().unwrap_or(0));
                }
                if let (Some(npc), Some(kind)) = (actual, kind) {
                    let size = u8::try_from(npc.size).ok();
                    let range_valid =
                        size.is_some_and(|size| size != 0) && kind.r != 0 && kind.reach != 0;
                    row.size = size.unwrap_or(1);
                    row.radius = u32::from(kind.r);
                    row.max_hit =
                        i32::from(kind.max_hit).max(i32::from(threat.max_hit_est().unwrap_or(0)));
                    row.rate = match (kind.rate, threat.rate) {
                        (0, rate) | (rate, 0) => rate,
                        (left, right) => left.min(right),
                    };
                    row.poison = kind.poison;
                    row.style = match threat.style {
                        StyleObs::Melee => Style::Melee,
                        StyleObs::Ranged => Style::Ranged,
                        StyleObs::Unknown => kind.style,
                        StyleObs::Magic | StyleObs::Dragonfire => Style::Unknown,
                    };
                    row.movement_known = range_valid;
                    row.damage_known =
                        range_valid && kind.unknown == UnknownKind::Known && row.rate != 0;
                }
            }
            ActorKind::Player => {
                if let Some(player) = frame.players.iter().find(|player| player.index == index) {
                    row.tile = Some(player.network);
                }
                row.max_hit = threat.max_hit_est().map_or(i32::MAX, i32::from);
                row.rate = threat.rate.max(1);
                row.style = match threat.style {
                    StyleObs::Melee => Style::Melee,
                    StyleObs::Ranged => Style::Ranged,
                    StyleObs::Unknown | StyleObs::Magic | StyleObs::Dragonfire => Style::Unknown,
                };
                row.damage_known = threat.max_hit_est().is_some() && threat.rate != 0;
                row.movement_known = false;
            }
        }
        if row.tile.is_none() {
            row.movement_known = false;
            row.damage_known = false;
            row.max_hit = i32::MAX;
        }
        live.rows[live.len] = row;
        live.len += 1;
    }
    live
}

fn protectable_style(style: Style) -> Option<Style> {
    matches!(style, Style::Melee | Style::Ranged).then_some(style)
}

fn style_observation(style: Style) -> Option<StyleObs> {
    match protectable_style(style)? {
        Style::Melee => Some(StyleObs::Melee),
        Style::Ranged => Some(StyleObs::Ranged),
        Style::Unknown => None,
    }
}

fn within_actor(tile: WorldTile, actor: WorldTile, size: u8, radius: u32) -> bool {
    if tile.level != actor.level {
        return false;
    }
    let edge_x = actor.x.saturating_add(i32::from(size).saturating_sub(1));
    let edge_z = actor.z.saturating_add(i32::from(size).saturating_sub(1));
    let dx = if tile.x < actor.x {
        actor.x.abs_diff(tile.x)
    } else if tile.x > edge_x {
        tile.x.abs_diff(edge_x)
    } else {
        0
    };
    let dz = if tile.z < actor.z {
        actor.z.abs_diff(tile.z)
    } else if tile.z > edge_z {
        tile.z.abs_diff(edge_z)
    } else {
        0
    };
    dx.max(dz) <= radius
}

fn live_reaches(row: LiveRisk, tile: WorldTile, elapsed: i32) -> bool {
    let Some(actor) = row.tile else {
        return true;
    };
    if actor.level != tile.level {
        return false;
    }
    if !row.movement_known {
        return true;
    }
    let elapsed = u32::try_from(elapsed.max(0)).unwrap_or(u32::MAX);
    within_actor(tile, actor, row.size, row.radius.saturating_add(elapsed))
}

fn run_ticks(tiles: usize) -> i32 {
    i32::try_from(tiles.saturating_add(1) / 2).unwrap_or(i32::MAX)
}

fn risk_at(corridor: &Corridor<'_>, index: u16, elapsed: i32, work: &mut Work) -> Option<bool> {
    let Corridor {
        route,
        cursor,
        live,
        rejoin,
        ..
    } = *corridor;
    let tile = cursor.tile(index);
    if plan_risk_at(route, tile, rejoin.is_none().then_some(index), work)? {
        return Some(true);
    }
    for row in live.rows[..live.len].iter().copied() {
        if !work.charge() {
            return None;
        }
        let time = elapsed.saturating_add(LAG);
        if live_reaches(row, tile, time)
            || corridor
                .rejoin_at(index)
                .is_some_and(|join| live_reaches(row, join.here, time))
        {
            return Some(true);
        }
    }
    Some(false)
}

struct Corridor<'a> {
    route: NetRoute<'a>,
    cursor: FootCursor<'a>,
    rejoin: Option<Rejoin>,
    live: &'a LiveRows,
    protection: Protection,
    poison_fire: i32,
    pending_damage: Option<i32>,
}

impl Corridor<'_> {
    fn rejoin_at(&self, index: u16) -> Option<Rejoin> {
        self.rejoin.filter(|_| index == self.cursor.index)
    }
}

fn endpoint_safe(
    corridor: &Corridor<'_>,
    clock: PositionClock,
    endpoint: u16,
    movement: i32,
    work: &mut Work,
) -> bool {
    let Corridor {
        route,
        cursor,
        live,
        ..
    } = *corridor;
    let index = usize::from(endpoint);
    if !work.charge() || index < cursor.start || index >= cursor.end || live.global_unknown {
        return false;
    }
    let tile = cursor.tile(endpoint);
    // The attack clock does not release an acquired pursuer. A route tile
    // visited before acquisition is no safer on retreat than on a rejoin.
    if plan_risk_at(route, tile, None, work) != Some(false) {
        return false;
    }
    let total_elapsed = clock.leaves().saturating_add(movement).saturating_add(LAG);
    !live.rows[..live.len]
        .iter()
        .copied()
        .any(|row| live_reaches(row, tile, total_elapsed))
}

fn minimum_candidate(
    corridor: &Corridor<'_>,
    start: u16,
    clock: PositionClock,
    forward_only: bool,
    work: &mut Work,
) -> NetCost {
    let Corridor { route, cursor, .. } = *corridor;
    let mut best = None;
    let mut consider = |endpoint: u16, work: &mut Work| {
        if forward_only && endpoint < start {
            return false;
        }
        let distance = usize::from(start.abs_diff(endpoint));
        let movement = super::walk_ticks(distance)
            .unwrap_or(i32::MAX)
            .saturating_add(corridor.rejoin_at(start).map_or(0, |rejoin| rejoin.ticks));
        if !endpoint_safe(corridor, clock, endpoint, movement, work) {
            return false;
        }
        let cost = candidate_cost(corridor, start, endpoint, clock, movement, work);
        if best.is_none_or(|old: NetCost| cost.fire() < old.fire()) {
            best = Some(cost);
        }
        true
    };

    consider(start, work);
    for geom in route.assessment.plan.crossings.iter().copied() {
        if !work.charge() {
            return NetCost::UNBOUNDED;
        }
        if geom.leg != cursor.leg
            || start < geom.env_first
            || start > geom.env_last
            || geom.intervals.0 == geom.intervals.1
        {
            continue;
        }
        if geom.retreat != CrossingGeom::NONE {
            consider(geom.retreat, work);
        }
        if geom.forward != CrossingGeom::NONE {
            consider(geom.forward, work);
        }
    }
    for row in route.assessment.plan.intervals.iter().copied() {
        if !work.charge() {
            return NetCost::UNBOUNDED;
        }
        if !row.escaping() || start < row.a || start > row.b {
            continue;
        }
        if let Some(exit) = row.b.checked_add(1) {
            if usize::from(exit) < cursor.end {
                consider(exit, work);
            }
        }
    }

    for direction in [-1i32, 1] {
        for step in 1..=MAX_DYNAMIC_EXIT_STEPS {
            let candidate = i32::from(start) + direction * step as i32;
            if candidate < cursor.start as i32 || candidate >= cursor.end as i32 {
                break;
            }
            let endpoint = candidate as u16;
            if consider(endpoint, work) {
                break;
            }
            if work.remaining == 0 {
                return NetCost::UNBOUNDED;
            }
        }
    }
    best.unwrap_or(NetCost::UNBOUNDED)
}

fn candidate_cost(
    corridor: &Corridor<'_>,
    start: u16,
    endpoint: u16,
    clock: PositionClock,
    movement: i32,
    work: &mut Work,
) -> NetCost {
    let Corridor {
        route,
        cursor,
        live,
        protection,
        poison_fire,
        pending_damage,
        ..
    } = *corridor;
    let ticks = clock.wait.saturating_add(movement).saturating_add(LAG);
    let lo = start.min(endpoint);
    let hi = start.max(endpoint);
    let rejoin = corridor.rejoin_at(start);
    let mut damage = 0i32;
    let mut margin = 2i32;
    let mut application = 0u8;
    for row in route.assessment.plan.intervals.iter().copied() {
        if !work.charge() {
            return NetCost::UNBOUNDED;
        }
        let (first, last) = if corridor.rejoin.is_some() || attack_at(row, start) {
            (lo, hi)
        } else {
            (lo.max(row.a.max(row.e)), hi.min(row.b).min(row.f))
        };
        let path_tiles = (first..=last).map(|index| cursor.tile(index));
        let join_tiles = rejoin.into_iter().flat_map(Rejoin::tiles);
        let mut exposed = false;
        for tile in path_tiles.chain(join_tiles) {
            if !work.charge() {
                return NetCost::UNBOUNDED;
            }
            match row_geometry(route.zones, row, tile) {
                Geometry::Outside => {}
                Geometry::Inside => {
                    exposed = true;
                    break;
                }
                Geometry::Unknown => return NetCost::UNBOUNDED,
            }
        }
        if !exposed {
            continue;
        }
        if route.assessment.input.map_members() {
            application = application.max(row.poison());
        }
        if row.unknown() || row.rate == 0 {
            damage = i32::MAX;
            margin = i32::MAX;
            continue;
        }
        margin = margin.max(i32::from(row.max_hit));
        if protection.protects(row.style, ticks.saturating_add(clock.arrived)) {
            continue;
        }
        let hits = if row.hazard() {
            1
        } else {
            ticks.saturating_add(i32::from(row.rate) - 1) / i32::from(row.rate)
        };
        damage = damage.saturating_add(i32::from(row.max_hit).saturating_mul(hits));
    }

    let start_tile = rejoin.map_or_else(|| cursor.tile(start), |rejoin| rejoin.here);
    for row in live.rows[..live.len].iter().copied() {
        if !work.charge() {
            return NetCost::UNBOUNDED;
        }
        let Some(actor) = row.tile else {
            damage = i32::MAX;
            margin = i32::MAX;
            continue;
        };
        let mut exposed = false;
        if let Some(join) = rejoin {
            let time = clock
                .leaves()
                .saturating_add(join.ticks)
                .saturating_add(LAG);
            exposed = join.tiles().any(|tile| live_reaches(row, tile, time));
        }
        if !exposed && actor.level == start_tile.level {
            for raw in usize::from(lo)..=usize::from(hi) {
                if !work.charge() {
                    return NetCost::UNBOUNDED;
                }
                let index = raw as u16;
                let tile = cursor.tile(index);
                let before = clock
                    .leaves()
                    .saturating_add(
                        super::walk_ticks(usize::from(start.abs_diff(index)))
                            .unwrap_or(i32::MAX)
                            .saturating_add(rejoin.map_or(0, |rejoin| rejoin.ticks)),
                    )
                    .saturating_add(LAG);
                if live_reaches(row, tile, before) {
                    exposed = true;
                    break;
                }
            }
        }
        if !exposed {
            continue;
        }
        if route.assessment.input.map_members() {
            application = application.max(row.poison);
        }
        if !row.damage_known || row.rate == 0 || row.max_hit == i32::MAX {
            damage = i32::MAX;
            margin = i32::MAX;
            continue;
        }
        margin = margin.max(row.max_hit);
        if protection.protects(row.style, ticks.saturating_add(clock.arrived)) {
            continue;
        }
        let hits = ticks.saturating_add(i32::from(row.rate) - 1) / i32::from(row.rate);
        damage = damage.saturating_add(row.max_hit.saturating_mul(hits));
    }

    let poison = u8::try_from(poison_fire)
        .ok()
        .and_then(|account| super::poison::escape_damage(ticks, account, application).ok())
        .unwrap_or(i32::MAX);
    damage = add_pending(damage.saturating_add(poison), pending_damage);
    NetCost { damage, margin }
}

fn live_volley(live: &LiveRows, protection: Protection, ticks: i32) -> i32 {
    if live.global_unknown {
        return i32::MAX;
    }
    let mut volley = 0i32;
    for row in live.rows[..live.len].iter().copied() {
        if !row.damage_known || row.rate == 0 || row.max_hit == i32::MAX {
            return i32::MAX;
        }
        if protection.protects(row.style, ticks) {
            continue;
        }
        volley = volley.saturating_add(
            row.max_hit
                .saturating_mul(policy::hits_before_bite(row.rate)),
        );
    }
    volley
}

fn caution_lookahead(
    route: NetRoute<'_>,
    cursor: FootCursor<'_>,
    live: &LiveRows,
    work: &mut Work,
) -> usize {
    let mut minimum_rate = u8::MAX;
    for row in live.rows[..live.len].iter().copied() {
        minimum_rate = minimum_rate.min(row.rate.max(1));
    }
    let last = cursor.end.saturating_sub(1);
    let end = usize::from(cursor.index)
        .saturating_add(TOPUP_WINDOW as usize)
        .min(last);
    for row in route.assessment.plan.intervals.iter().copied() {
        if !work.charge() {
            return usize::from(PACE_AHEAD);
        }
        if usize::from(row.b) >= usize::from(cursor.index) && usize::from(row.a.max(row.e)) <= end {
            minimum_rate = minimum_rate.min(row.rate.max(1));
        }
    }
    if minimum_rate == u8::MAX {
        usize::from(PACE_AHEAD)
    } else {
        usize::from(minimum_rate).saturating_mul(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_threat_mask_gap_is_not_filled_by_acquisition_geometry() {
        assert_eq!(
            classify_geometry(Some(false), Some(true)),
            Geometry::Outside
        );
        assert_eq!(classify_geometry(None, None), Geometry::Unknown);
        assert_eq!(classify_geometry(None, Some(true)), Geometry::Inside);
    }

    #[test]
    fn dormant_gate_stays_asleep_but_pre_entry_top_up_wakes_it() {
        let quiet = WakeFacts {
            live: false,
            pending: false,
            poison: false,
            envelope: false,
            approaching: false,
        };
        assert!(!wake_required(quiet));
        assert!(wake_required(WakeFacts {
            approaching: true,
            ..quiet
        }));
        assert!(wake_required(WakeFacts {
            live: true,
            ..quiet
        }));
    }

    #[test]
    fn pending_damage_is_raw_and_unknown_pending_is_unbounded() {
        assert_eq!(add_pending(9, Some(7)), 16);
        assert_eq!(add_pending(9, Some(0)), 9);
        assert_eq!(add_pending(9, None), i32::MAX);
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    use api::snapshot::WorldTile;
    use nav_planner::collision::WorldCollision;
    use nav_planner::producer;
    use nav_planner::router::{Leg, Route};
    use nav_planner::transport::TransportGraph;
    use nav_planner::world::NavWorld;
    use nav_planner::zones::{Zone, ZoneClass, ZoneKind, ZoneTable};
    use std::sync::Arc;
    use std::time::Instant;

    fn tile(x: i32) -> WorldTile {
        WorldTile { x, z: 7, level: 0 }
    }

    fn fixture() -> Option<(NavWorld, Route, RouteAssessment)> {
        let origin = WorldTile {
            x: 0,
            z: 0,
            level: 0,
        };
        let zone_sites: [(i32, i32); 4] =
            std::array::from_fn(|index| (125 + index as i32 * 20, 600 + index as i32));
        let mut graph = TransportGraph::default();
        let zones = zone_sites
            .iter()
            .enumerate()
            .map(|(index, &(x, _))| {
                Zone::npc(tile(x), 0, ZoneClass::Always, u16::MAX, index as u16)
            })
            .collect();
        let kinds = zone_sites
            .iter()
            .map(|&(_, ident)| {
                ZoneKind::new(
                    format!("bench-npc-{ident}"),
                    format!("Benchmark NPC {ident}"),
                    ident,
                    0,
                    false,
                    false,
                )
            })
            .collect();
        graph.zones = Some(
            ZoneTable::from_parts(
                zones,
                kinds,
                vec![],
                vec![],
                vec![],
                origin,
                512,
                16,
                &graph.wilderness,
            )
            .ok()?,
        );
        let world = NavWorld::from_parts(
            WorldCollision {
                origin,
                width: 512,
                height: 16,
                walk: vec![0; 512 * 16 * 4],
                blocked: vec![0; 512 * 16 * 4 / 64],
                flags: None,
            },
            graph,
            vec![],
        );
        let route = Route {
            legs: vec![Leg::Walk {
                tiles: (100..228).map(tile).collect(),
            }],
            dest: tile(227),
            ticks: 64.0,
        };
        let path = producer::route_view(&world, &route).ok()?;
        let zone_view = producer::zones_view(&world).ok().flatten()?;
        let mut intervals = Vec::with_capacity(zone_sites.len());
        let mut crossings = Vec::with_capacity(zone_sites.len());
        for (row, &(x, ident)) in zone_sites.iter().enumerate() {
            let spawn = tile(x);
            let key = zone_view
                .containing(spawn)
                .find(|zone| zone.kind().npc_id() == Some(ident))?
                .key();
            let first = u16::try_from(x - 100).ok()?;
            let last = first.checked_add(1)?;
            let interval_index = u16::try_from(row).ok()?;
            intervals.push(
                ZoneInterval::new(super::super::ZoneIntervalSpec {
                    zone: key,
                    ident,
                    spawn,
                    a: first,
                    b: last,
                    e: first,
                    f: last,
                    r: 1,
                    reach: 1,
                    max_hit: 4,
                    rate: 4,
                    style: Style::Melee,
                    poison: 0,
                    unknown: None,
                    ap: false,
                    hazard: false,
                })
                .ok()?,
            );
            crossings.push(CrossingGeom {
                first,
                last,
                env_first: first,
                env_last: last,
                intervals: (interval_index, interval_index.checked_add(1)?),
                retreat: first.checked_sub(1).unwrap_or(CrossingGeom::NONE),
                forward: last.checked_add(1).unwrap_or(CrossingGeom::NONE),
                leg: 0,
                pre_raise: None,
            });
        }
        let assessment = RouteAssessment {
            verdict: super::super::Verdict::Survivable,
            plan: super::super::RoutePlan {
                complete: true,
                pack: Some(path.pack()),
                intervals: intervals.into_boxed_slice(),
                crossings: crossings.into_boxed_slice(),
            },
            crossings: Box::default(),
            more: 0,
            supplies: Vec::new().into_boxed_slice(),
            hp_after: 99,
            volley: 0,
            bound: 0.0,
            fire: None,
            death_before_fire: None,
            poison: Default::default(),
            poison_test: super::super::PoisonTest::NotNeeded,
            input: super::super::RiskInput::default(),
            generation: 1,
            reason: Arc::from("bounded active candidate benchmark"),
        };
        Some((world, route, assessment))
    }

    /// Invocation: `cargo test -p script combat::risk::walk_net::bench::active_candidate_microbench -- --ignored --nocapture`.
    /// Samples a 128-tile foot leg, four bound interval rows/four crossings,
    /// and 1,000 active candidate evaluations; no whole-suite timing is needed.
    #[test]
    #[ignore = "bounded active candidate microbenchmark"]
    fn active_candidate_microbench() {
        let Some((world, route, assessment)) = fixture() else {
            return;
        };
        let path_view = producer::route_view(&world, &route).unwrap();
        let zone_view = producer::zones_view(&world).unwrap().unwrap();
        let route = NetRoute {
            path: path_view,
            assessment: &assessment,
            zones: zone_view,
            wilderness: producer::wilderness_view(&world).unwrap(),
        };
        let path = RoutePath::new(path_view).unwrap();
        let cursor = locate_cursor(path, tile(125)).unwrap();
        let live = LiveRows {
            rows: [LiveRisk::EMPTY; 4],
            len: 0,
            global_unknown: false,
        };
        let corridor = Corridor {
            route,
            cursor,
            rejoin: None,
            live: &live,
            protection: Protection {
                active: None,
                points: 0,
            },
            poison_fire: 0,
            pending_damage: Some(0),
        };
        let mut checksum = 0i32;
        let started = Instant::now();
        for _ in 0..1_000 {
            let mut work = Work::new();
            let cost = minimum_candidate(
                &corridor,
                cursor.index,
                PositionClock::default(),
                false,
                &mut work,
            );
            checksum = checksum.wrapping_add(cost.fire());
        }
        eprintln!(
            "walk_net active candidate: route_tiles=128 interval_rows=4 crossings=4 evaluations=1000 elapsed_ns={} checksum={checksum}",
            started.elapsed().as_nanos()
        );
        assert_ne!(checksum, 0);
    }
}
