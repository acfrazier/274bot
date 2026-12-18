//! Firemaking attempts and burn-lane selection on borrowed scene masks.
use crate::tile::Tile;
use api::query::ReachQueryView;
use api::snapshot::WorldTile;
use std::collections::HashSet;

/// The posted reach bit views the fire planner reads, borrowed from the
/// page: per-tile walkable and canlight bits and the step masks.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReachRef<'a> {
    pub available: bool,
    pub base_x: i32,
    pub base_z: i32,
    pub level: i32,
    pub width: i32,
    pub height: i32,
    pub walkable: &'a [u32],
    pub step: &'a [u8],
    pub canlight: &'a [u32],
}

/// Frozen burn directions: west, east, south, north.
pub const BURN_DIRS: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

const WEST: (i32, i32) = (-1, 0);

/// A fire plot: the burn area and its bank level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plot {
    pub x0: i32,
    pub x1: i32,
    pub z0: i32,
    pub z1: i32,
    pub level: i32,
}

impl Plot {
    pub fn contains(self, tile: Tile) -> bool {
        tile.level == self.level
            && tile.x >= self.x0
            && tile.x <= self.x1
            && tile.z >= self.z0
            && tile.z <= self.z1
    }
}

impl ReachRef<'_> {
    fn bit(&self, bits: &[u32], tile: Tile) -> bool {
        ReachQueryView::bit_at(bits, self.window(), tile.world())
    }

    fn window(&self) -> api::query::ReachWindow {
        api::query::ReachWindow {
            base_x: self.base_x,
            base_z: self.base_z,
            level: self.level,
            width: self.width,
            height: self.height,
        }
    }

    fn walkable_at(&self, tile: Tile) -> bool {
        self.available && self.bit(self.walkable, tile)
    }

    fn canlight_available(&self) -> bool {
        !self.canlight.is_empty()
    }

    fn canlight_at(&self, tile: Tile) -> bool {
        self.available && self.canlight_available() && self.bit(self.canlight, tile)
    }

    fn can_step(&self, from: Tile, to: Tile) -> bool {
        if !self.available || from.level != self.level || to.level != self.level {
            return false;
        }
        let Some(bit) = step_bit(to.x - from.x, to.z - from.z) else {
            return false;
        };
        let lx = from.x - self.base_x;
        let lz = from.z - self.base_z;
        if lx < 0 || lz < 0 || lx >= self.width || lz >= self.height {
            return false;
        }
        let i = (lx as usize) * (self.height as usize) + lz as usize;
        self.step.get(i).is_some_and(|mask| mask & (1 << bit) != 0)
    }

    fn missing(&self) -> Option<&'static str> {
        if !self.available {
            Some("missing walkable")
        } else if !self.canlight_available() {
            Some("missing canlight")
        } else {
            None
        }
    }
}

fn step_bit(dx: i32, dz: i32) -> Option<u32> {
    const MOVES: [(i32, i32); 8] = [
        (-1, 0),
        (1, 0),
        (0, -1),
        (0, 1),
        (-1, -1),
        (1, -1),
        (-1, 1),
        (1, 1),
    ];
    MOVES
        .iter()
        .position(|&step| step == (dx, dz))
        .map(|bit| bit as u32)
}

struct Lanes<'a> {
    plot: Plot,
    refused: &'a HashSet<(i32, i32)>,
    fires: &'a [Tile],
    reach: ReachRef<'a>,
}

#[derive(Clone, Copy)]
struct BurnRank {
    tile: Tile,
    direction: (i32, i32),
    run: i32,
    full: bool,
    west: bool,
    distance: i32,
}

impl BurnRank {
    fn beats(&self, cur: &Self) -> bool {
        let mine = (self.full, self.west, self.run, -self.distance);
        let theirs = (cur.full, cur.west, cur.run, -cur.distance);
        mine > theirs || (mine == theirs && (self.tile.x, self.tile.z) < (cur.tile.x, cur.tile.z))
    }
}

impl Lanes<'_> {
    fn open(&self, tile: Tile) -> bool {
        !self.refused.contains(&(tile.x, tile.z))
            && !self.fires.contains(&tile)
            && self.reach.walkable_at(tile)
            && self.reach.canlight_at(tile)
    }

    fn run_length(&self, start: Tile, direction: (i32, i32), cap: i32) -> i32 {
        if cap <= 0 || !self.plot.contains(start) || !self.open(start) {
            return 0;
        }
        let mut current = start;
        let mut run = 1;
        while run < cap {
            let next = Tile {
                x: current.x + direction.0,
                z: current.z + direction.1,
                level: current.level,
            };
            if !self.plot.contains(next) || !self.open(next) || !self.reach.can_step(current, next)
            {
                break;
            }
            run += 1;
            current = next;
        }
        run
    }

    fn rank_tile(
        &self,
        tile: Tile,
        here: Tile,
        want: i32,
        directions: &[(i32, i32)],
        mut best: Option<BurnRank>,
    ) -> Option<BurnRank> {
        if !self.open(tile) {
            return best;
        }
        for &direction in directions {
            let west = direction == WEST;
            let run = self.run_length(tile, direction, if west { want } else { 1 });
            let rank = BurnRank {
                tile,
                direction,
                run,
                full: run >= want,
                west,
                distance: (tile.x - here.x).abs().max((tile.z - here.z).abs()),
            };
            if best.is_none_or(|cur| rank.beats(&cur)) {
                best = Some(rank);
            }
        }
        best
    }

    fn select(&self, here: Option<Tile>, want: i32, directions: &[(i32, i32)]) -> Option<BurnRank> {
        let plot = self.plot;
        if plot.x1 < plot.x0 || plot.z1 < plot.z0 {
            return None;
        }
        let here = here.unwrap_or(Tile {
            x: plot.x0,
            z: plot.z0,
            level: plot.level,
        });
        let mut best = None;
        for z in plot.z0..=plot.z1 {
            for x in plot.x0..=plot.x1 {
                let tile = Tile {
                    x,
                    z,
                    level: plot.level,
                };
                best = self.rank_tile(tile, here, want, directions, best);
            }
        }
        best
    }
}

/// One burn-lane search request.
pub struct LaneQuery<'a> {
    pub plot: Plot,
    pub here: Option<WorldTile>,
    pub refused: &'a HashSet<(i32, i32)>,
    pub want: i32,
    pub directions: &'a [(i32, i32)],
}

/// A selected burn lane.
pub struct BurnLaneCandidate {
    pub start: WorldTile,
    pub direction: (i32, i32),
    pub run: i32,
}

/// Selects a burn lane from the posted walkability/canlight view. `Err`
/// names the missing view.
pub fn find_burn_lane(
    reach: Option<ReachRef<'_>>,
    fires: impl FnOnce() -> Vec<Tile>,
    query: &LaneQuery<'_>,
) -> Result<Option<BurnLaneCandidate>, &'static str> {
    let reach = reach.unwrap_or_default();
    if let Some(missing) = reach.missing() {
        return Err(missing);
    }
    let fires = fires();
    let lanes = Lanes {
        plot: query.plot,
        refused: query.refused,
        fires: &fires,
        reach,
    };
    let here = query.here.map(Tile::from);
    let best = lanes.select(here, query.want, query.directions);
    Ok(best.map(|rank| BurnLaneCandidate {
        start: rank.tile.world(),
        direction: rank.direction,
        run: rank.run,
    }))
}

/// Frozen burn-mode settings labels.
pub const BURN_MODE_OPTIONS: [&str; 2] = ["Off", "Chop then burn"];

const LOCAL_FIRE_HALF: f64 = 8.0;

const LOCAL_FIRE_MIN_HALF: f64 = 2.0;

/// The burn mode a normalized settings label selects.
pub fn parse_burn_mode(normalized_label: &str) -> &'static str {
    if normalized_label == "chop then burn" {
        "chop-then-burn"
    } else {
        "off"
    }
}

/// The log kind a normalized tree name drops.
pub fn logs_for_tree(normalized_name: &str) -> &'static str {
    if matches!(normalized_name, "tree" | "dead tree" | "evergreen") {
        return "Logs";
    }
    const KINDS: [(&str, &str); 5] = [
        ("oak", "Oak logs"),
        ("willow", "Willow logs"),
        ("maple", "Maple logs"),
        ("yew", "Yew logs"),
        ("magic", "Magic logs"),
    ];
    KINDS
        .iter()
        .find(|(kind, _)| normalized_name.contains(kind))
        .map_or("Logs", |(_, logs)| logs)
}

/// The chop-then-burn full-load facts.
#[derive(Debug, Clone, Copy)]
pub struct BurnLoad {
    pub mode_matches: bool,
    pub inventory_full: bool,
    pub log_count_positive: bool,
    pub has_tinderbox: bool,
}

impl BurnLoad {
    /// Whether the chop-then-burn mode burns a full load now.
    pub fn burns(self) -> bool {
        self.mode_matches && self.inventory_full && self.log_count_positive && self.has_tinderbox
    }
}

/// The grown `localFirePlot` half-width.
pub fn expanded_local_fire_half(half_x: f64, half_z: f64, grow_by: f64) -> f64 {
    js_max(half_x, half_z) + js_max(1.0, grow_by)
}

/// JS `Math.max(a, b)`: `NaN` wins and `+0` beats `-0`.
pub fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_positive() || b.is_sign_positive() {
            0.0
        } else {
            -0.0
        };
    }
    a.max(b)
}

/// Frozen `localFirePlot` half-width: `Math.max(2, Math.floor(half))`, with
/// `half = 8` when the caller omits it. `NaN` stays `NaN` (`Math.max`).
pub fn local_fire_half(half: Option<f64>) -> f64 {
    let half = half.unwrap_or(LOCAL_FIRE_HALF).floor();
    if half.is_nan() {
        f64::NAN
    } else {
        half.max(LOCAL_FIRE_MIN_HALF)
    }
}

/// Frozen `FIRE_START_TICKS`: wait this many game ticks for the attempt to start.
pub const FIRE_START_TICKS: u64 = 14;
/// Frozen `FIRE_LIGHT_TICKS`: wait this many game ticks for Firemaking XP after start.
pub const FIRE_LIGHT_TICKS: u64 = 150;

/// The posted facts the light machine decides from. A logout forgets the
/// session: only pages posted since login count. The tick is always the
/// last posted one.
pub struct Facts {
    pub ingame: bool,
    pub tick: u64,
    pub here: Option<Tile>,
    pub animating: bool,
    pub firemaking_xp: Option<i32>,
    /// The pack count of the machine's logs.
    pub logs: i32,
    pub chat_max_seq: i32,
    pub cant_light_seq: Option<i32>,
}

impl Facts {
    fn blocked(&self, mark_seq: i32) -> bool {
        self.cant_light_seq.is_some_and(|seq| seq > mark_seq)
    }

    fn lit(&self, start_xp: Option<i32>) -> bool {
        matches!((start_xp, self.firemaking_xp), (Some(start), Some(now)) if now > start)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    WaitStart,

    WaitLight,
}

/// One frozen `lightFire`: the use-on went out at begin; each step reads
/// the scene for the start, the XP or the cannot-light line. Deadlines
/// count this row's steps (one per eligible tick), so paused and held
/// ticks never count toward them.
pub struct LightFire {
    phase: Phase,
    start_xp: Option<i32>,
    start_logs: i32,
    mark_seq: i32,
    ticks_left: u64,
}

impl LightFire {
    pub fn start(facts: &Facts) -> Self {
        let machine = Self {
            phase: Phase::WaitStart,
            start_logs: facts.logs,
            start_xp: facts.firemaking_xp,
            mark_seq: facts.chat_max_seq,
            ticks_left: FIRE_START_TICKS,
        };
        trace("begin", "use-on", Some(&machine), facts);
        machine
    }

    pub fn step(&mut self, facts: &Facts) -> Option<&'static str> {
        let step = if facts.ingame {
            self.light_step(facts)
        } else {
            Some("stalled")
        };
        if let Some(result) = step {
            trace("step", result, Some(self), facts);
        }
        step
    }

    fn bound_reached(&mut self) -> bool {
        self.ticks_left = self.ticks_left.saturating_sub(1);
        self.ticks_left == 0
    }

    fn started(&self, facts: &Facts) -> bool {
        facts.logs < self.start_logs || facts.animating
    }

    fn light_step(&mut self, facts: &Facts) -> Option<&'static str> {
        if facts.blocked(self.mark_seq) {
            return Some("blocked");
        }
        if self.phase == Phase::WaitStart && self.started(facts) {
            self.phase = Phase::WaitLight;
            self.ticks_left = FIRE_LIGHT_TICKS;
            return if facts.lit(self.start_xp) {
                Some("lit")
            } else {
                None
            };
        }
        if self.phase == Phase::WaitLight && facts.lit(self.start_xp) {
            return Some("lit");
        }
        if self.bound_reached() {
            Some("stalled")
        } else {
            None
        }
    }
}

/// `BOT_DEBUG=1` diagnostic only: never polls, changes a deadline, or sends
/// an op.
pub fn trace(at: &str, outcome: &str, machine: Option<&LightFire>, facts: &Facts) {
    if !api::hostlog::debug_enabled() {
        return;
    }
    api::host_log!(
        api::hostlog::Category::ScriptTrace,
        api::hostlog::Level::Debug,
        "fire at={at} tick={} outcome={outcome} phase={:?} logs={} xp={:?} observed_animating={} tile={:?} ticks_left={:?}",
        facts.tick,
        machine.map(|m| m.phase),
        machine.map_or(0, |_| facts.logs),
        facts.firemaking_xp,
        facts.animating,
        facts.here,
        machine.map(|m| m.ticks_left),
    );
}
