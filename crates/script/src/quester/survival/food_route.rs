//! Route-measured poison-clock ticks for food sizing: walk and run per zone.
use super::{FoodRoute, FoodTime, FoodTrack, FoodZoneTime};
use crate::combat::risk::{self, RiskTables};
use nav_planner::contract::{BoundZoneKey, LegView, RouteView, ZoneTableView, ZoneView};

impl FoodTrack {
    fn visit(
        &mut self,
        tile: api::WorldTile,
        delta: u32,
        zone: nav_planner::contract::ZoneView<'_>,
        kind: risk::KindRisk,
    ) -> Option<()> {
        self.clock = self.clock.checked_add(delta)?;
        let (x, z) = zone.spawn();
        let distance = tile.x.abs_diff(x).max(tile.z.abs_diff(z));
        let inside = zone.contains(tile);
        // Npc.ts:670-674 retains a target within maxrange + attackrange.
        // Npc.ts:420-422,904-948 follows at WALK, at most one tile/tick.
        // The expanding reach ball permits every such NPC path. It ignores
        // obstacles and attack pauses, so it cannot remove a possible throw.
        // quest_death.npc:1498,1505,1507 gives 20 + 8, hunt 8. These
        // values come from selected facts, not the zone or fixture name.
        if tile.level != i32::from(zone.plane()) || (!inside && distance > u32::from(kind.r)) {
            self.engaged = None;
        } else if inside && self.engaged.is_none() {
            self.engaged = Some(if delta == 0 {
                self.clock
            } else {
                self.clock.saturating_sub(delta).saturating_add(1)
            });
        }
        self.time.at_anchor = self.engaged.is_some();
        let Some(engaged) = self.engaged else {
            return Some(());
        };
        let reachable = engaged.checked_add(distance.saturating_sub(u32::from(kind.reach)))?;
        let first = if delta == 0 {
            self.clock
        } else {
            self.clock.saturating_sub(delta).saturating_add(1)
        }
        .max(reachable)
        .max(self.time.last.saturating_add(1));
        if first <= self.clock {
            self.time.ticks = self.time.ticks.checked_add(self.clock - first + 1)?;
            if self.time.first == 0 {
                self.time.first = first;
            }
            self.time.last = self.clock;
        }
        Some(())
    }
}

impl FoodRoute {
    /// Borrow the planned route. Retain counters, never a copied tile sequence.
    /// The observed run prefix ends when its energy budget is exhausted.
    pub fn measure(
        route: RouteView<'_>,
        zones: ZoneTableView<'_>,
        tables: &RiskTables,
        run_ticks: u16,
    ) -> Option<Self> {
        if route.pack() != zones.pack() {
            return None;
        }
        let mut times = zone_times(route, zones);
        for time in &mut times {
            let zone = zones.zone(time.zone).ok()?;
            let kind = tables.zone_kind(zone.kind());
            let (walk, run) = measure_zone(route, zone, kind, run_ticks)?;
            time.walk = walk.time;
            time.run = if run_ticks == 0 { walk.time } else { run.time };
        }
        Some(Self {
            pack: zones.pack(),
            zones: times.into_boxed_slice(),
        })
    }

    /// Food-only occupancy at the observed movement speed. An unvisited zone
    /// has zero exposure; an unusable measurement needs the walking fallback.
    pub fn ticks(&self, zone: BoundZoneKey, run: bool) -> Option<u16> {
        if zone.pack() != self.pack {
            return None;
        }
        let Some(time) = self.zones.iter().find(|time| time.zone == zone) else {
            return Some(0);
        };
        u16::try_from(if run { time.run.ticks } else { time.walk.ticks }).ok()
    }

    /// One poison clock from first entry to last exit, including gaps and holds.
    pub fn crossing_ticks(
        &self,
        zones: impl IntoIterator<Item = BoundZoneKey>,
        run: bool,
    ) -> Option<u16> {
        let mut first = u32::MAX;
        let mut last = 0;
        for zone in zones {
            if zone.pack() != self.pack {
                return None;
            }
            let Some(time) = self.zones.iter().find(|time| time.zone == zone) else {
                continue;
            };
            let time = if run { &time.run } else { &time.walk };
            if time.ticks != 0 {
                first = first.min(time.first);
                last = last.max(time.last);
            }
        }
        if first == u32::MAX {
            return Some(0);
        }
        u16::try_from(last.checked_sub(first)?.checked_add(1)?).ok()
    }

    pub(super) fn at_anchor(&self, zone: BoundZoneKey, run: bool) -> bool {
        self.zones.iter().any(|time| {
            time.zone == zone
                && if run {
                    time.run.at_anchor
                } else {
                    time.walk.at_anchor
                }
        })
    }
}

/// Every zone that holds a tile of the route, in first-visit order.
fn zone_times(route: RouteView<'_>, zones: ZoneTableView<'_>) -> Vec<FoodZoneTime> {
    let mut times: Vec<FoodZoneTime> = Vec::new();
    let destination = [route.destination()];
    for leg in route
        .legs()
        .chain(std::iter::once(LegView::Walk(&destination)))
    {
        let (tiles, hold) = match leg {
            LegView::Walk(tiles) => (tiles, None),
            LegView::Transport(hop) => (&[][..], Some(hop.effective_takeoff())),
            LegView::Operate(action) => (&[][..], Some(action.stand())),
        };
        for tile in tiles.iter().copied().chain(hold) {
            for zone in zones.containing(tile) {
                if !times.iter().any(|time| time.zone == zone.key()) {
                    times.push(FoodZoneTime {
                        zone: zone.key(),
                        walk: FoodTime::default(),
                        run: FoodTime::default(),
                    });
                }
            }
        }
    }
    times
}

/// One zone's walk and run clocks across every leg of the route.
struct ZoneMeasure<'a> {
    zone: ZoneView<'a>,
    kind: risk::KindRisk,
    run_ticks: u16,
    remaining: u16,
    walk: FoodTrack,
    run: FoodTrack,
}

impl ZoneMeasure<'_> {
    fn leg_walk(&mut self, tiles: &[api::WorldTile]) -> Option<()> {
        let mut second = false;
        for &tile in tiles {
            self.walk.visit(tile, 1, self.zone, self.kind)?;
            if self.run_ticks != 0 {
                let delta = if second {
                    second = false;
                    0
                } else if self.remaining != 0 {
                    self.remaining -= 1;
                    second = true;
                    1
                } else {
                    1
                };
                self.run.visit(tile, delta, self.zone, self.kind)?;
            }
        }
        Some(())
    }

    fn leg_transport(
        &mut self,
        takeoff: api::WorldTile,
        landing: api::WorldTile,
        ticks: u32,
    ) -> Option<()> {
        self.walk.visit(takeoff, ticks, self.zone, self.kind)?;
        self.walk.visit(landing, 0, self.zone, self.kind)?;
        if self.run_ticks != 0 {
            self.run.visit(takeoff, ticks, self.zone, self.kind)?;
            self.run.visit(landing, 0, self.zone, self.kind)?;
        }
        Some(())
    }

    fn leg_operate(&mut self, stand: api::WorldTile, ticks: u32) -> Option<()> {
        self.walk.visit(stand, ticks, self.zone, self.kind)?;
        if self.run_ticks != 0 {
            self.run.visit(stand, ticks, self.zone, self.kind)?;
        }
        Some(())
    }
}

/// Walk and run clocks for one zone. Both tracks end at the destination.
fn measure_zone(
    route: RouteView<'_>,
    zone: ZoneView<'_>,
    kind: risk::KindRisk,
    run_ticks: u16,
) -> Option<(FoodTrack, FoodTrack)> {
    let mut measure = ZoneMeasure {
        zone,
        kind,
        run_ticks,
        remaining: run_ticks,
        walk: FoodTrack::default(),
        run: FoodTrack::default(),
    };
    let mut operated_stand = None;
    for leg in route.legs() {
        match leg {
            LegView::Walk(tiles) => {
                let skip = operated_stand
                    .take()
                    .is_some_and(|stand| tiles.first() == Some(&stand));
                measure.leg_walk(&tiles[usize::from(skip)..])?;
            }
            LegView::Transport(hop) => {
                let ticks = u32::try_from(hop.ticks()).ok()?;
                measure.leg_transport(hop.effective_takeoff(), hop.landing(), ticks)?;
            }
            LegView::Operate(action) => {
                operated_stand = Some(action.stand());
                let ticks = u32::try_from(action.ticks()).ok()?;
                measure.leg_operate(action.stand(), ticks)?;
            }
        }
    }
    measure.walk.visit(route.destination(), 0, zone, kind)?;
    if run_ticks != 0 {
        measure.run.visit(route.destination(), 0, zone, kind)?;
    }
    Some((measure.walk, measure.run))
}
