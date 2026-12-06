//! Shared death-message latch, the content-derived normal respawn square, and
//! the compatibility `DeathRecovery` task: its per-task recovery latch
//! ([`RecoveryLatch`]) and frozen `execute` ([`DeathRecovery`]).
use crate::interact::InteractReq;
use crate::task::{posted_tick, Host, SceneView, Start, Tick, Ticked};
use api::snapshot::{SnapshotView, WorldTile};
use serde::Deserialize;
use serde_json::Value;

pub const DEFAULT_MAX_DEATHS: u8 = 2;

pub const fn default_max_deaths() -> u8 {
    DEFAULT_MAX_DEATHS
}

/// Whether the current death count has reached its configured cap.
///
/// Call before incrementing: a cap of two allows two deaths and blocks the
/// third; a cap of zero blocks the first death.
pub fn death_cap_exceeded(deaths: u16, max_deaths: u8) -> bool {
    deaths >= u16::from(max_deaths)
}

pub const DEATH_NEEDLE_A: &str = "oh dear";
pub const DEATH_NEEDLE_B: &str = "you are dead";

/// Normal-player respawn area derived from the 289 death continuation in
/// `scripts/player/scripts/death.rs2` (the death message at line 27, the
/// `map_findsquare(0_50_50_21_18, 0, 2, ...)` teleport at line 41, and stat
/// reset at line 52). The Gatherer contract uses a 3-tile square around the
/// content's Lumbridge center, `(3221, 3218, 0)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RespawnSquare {
    center: WorldTile,
    radius: u8,
}

impl RespawnSquare {
    pub fn contains(&self, tile: WorldTile) -> bool {
        tile.level == self.center.level
            && tile.x.abs_diff(self.center.x) <= u32::from(self.radius)
            && tile.z.abs_diff(self.center.z) <= u32::from(self.radius)
    }
}

pub const RESPAWN_SQUARE: RespawnSquare = RespawnSquare {
    center: WorldTile {
        x: 3221,
        z: 3218,
        level: 0,
    },
    radius: 3,
};

#[derive(Default)]
pub struct DeathLatch {
    baseline: bool,
    last_seq: i32,
}

impl DeathLatch {
    pub fn from_watermark(watermark: Option<i32>) -> Self {
        match watermark {
            Some(last_seq) => Self {
                baseline: true,
                last_seq,
            },
            None => Self::default(),
        }
    }

    pub fn watermark(&self) -> Option<i32> {
        self.baseline.then_some(self.last_seq)
    }

    pub fn observe(&mut self, snapshot: SnapshotView<'_>) -> bool {
        let Some(lines) = snapshot.chat_lines(0) else {
            return false;
        };
        self.observe_lines(|| lines.value.iter().map(chat_pair))
    }

    /// Observe a borrowed chat ring, shared by native and v1 compatibility
    /// recovery. A lower head reconciles a replacement ring in this pass.
    pub fn observe_lines<'a, I, F>(&mut self, mut lines: F) -> bool
    where
        F: FnMut() -> I,
        I: Iterator<Item = (i32, &'a str)>,
    {
        let max_seq = lines()
            .map(|(sequence, _)| sequence)
            .max()
            .unwrap_or(self.last_seq);
        if !self.baseline {
            self.last_seq = max_seq;
            self.baseline = true;
            return false;
        }

        if max_seq < self.last_seq {
            self.last_seq = 0;
        }
        let mut newest = self.last_seq;
        let mut death = false;
        for (sequence, text) in lines().filter(|(sequence, _)| *sequence > self.last_seq) {
            newest = newest.max(sequence);
            death |= is_death_line(text);
        }
        self.last_seq = newest;
        death
    }
}

pub fn is_death_line(text: &str) -> bool {
    let bytes = text.as_bytes();
    let Some(at) = bytes
        .windows(DEATH_NEEDLE_A.len())
        .position(|part| part.eq_ignore_ascii_case(DEATH_NEEDLE_A.as_bytes()))
    else {
        return false;
    };
    bytes[at + DEATH_NEEDLE_A.len()..]
        .windows(DEATH_NEEDLE_B.len())
        .any(|part| part.eq_ignore_ascii_case(DEATH_NEEDLE_B.as_bytes()))
}

/// Whether the live player has posted zero effective hitpoints. This is only
/// an action-safety gate: the chat latch remains the authority for a death.
/// A missing stat page or missing stat is not a zero.
pub fn hitpoints_zero(stats: Option<&[api::snapshot::StatView]>) -> bool {
    stats.is_some_and(has_zero_hitpoints)
}

/// `DeathRecovery`'s walk-back bound.
pub const WALK_BOUND_MS: u64 = 60_000;
/// `DeathRecovery`'s respawn wait.
pub const RESPAWN_WAIT_MS: u64 = 20_000;
/// Ticks `DeathRecovery` waits after the respawn.
pub const RESPAWN_TICKS: u64 = 3;
/// `DeathRecovery`'s anchor radius when the caller gives none.
pub const DEFAULT_RADIUS: i32 = 6;

/// One `DeathRecovery` instance's death cursor and recovery flag: only a new
/// death line (a seq past the first observation) latches; seeded, old and
/// duplicate chat does not.
#[derive(Default)]
pub struct RecoveryLatch {
    cursor: DeathLatch,
    latched: bool,
}

impl RecoveryLatch {
    /// Observe a new death line, including while recovery is already latched.
    pub fn observe<'a, I, F>(&mut self, lines: F) -> bool
    where
        F: FnMut() -> I,
        I: Iterator<Item = (i32, &'a str)>,
    {
        let died = self.cursor.observe_lines(lines);
        self.latched |= died;
        died
    }

    /// Whether a death is latched and not yet recovered.
    pub fn latched(&self) -> bool {
        self.latched
    }

    /// Frozen `this.died = false`.
    pub fn recover(&mut self) {
        self.latched = false;
    }
}

/// Frozen `near(home, anchor, radius)`: the anchor's level strictly equal,
/// then `Math.abs(home.x - anchor.x) <= r` and the same for `z`, over the
/// caller's numbers (`None` level: not a number, never equal).
pub fn near(home: WorldTile, level: Option<f64>, x: f64, z: f64, radius: f64) -> bool {
    level == Some(f64::from(home.level))
        && (f64::from(home.x) - x).abs() <= radius
        && (f64::from(home.z) - z).abs() <= radius
}

/// The caller's radius when it is a whole `i32`, else [`DEFAULT_RADIUS`].
pub fn normalized_radius(radius: Option<f64>) -> i32 {
    radius
        .filter(|radius| {
            radius.is_finite()
                && radius.fract() == 0.0
                && *radius >= f64::from(i32::MIN)
                && *radius <= f64::from(i32::MAX)
        })
        .map(|radius| radius as i32)
        .unwrap_or(DEFAULT_RADIUS)
}

/// `DeathRecovery.execute`'s callbacks: `walkBack`, awaited. `onRecovered`
/// belongs to `validate`.
pub const RECOVERY_CALLBACKS: &[&str] = &["walkBack"];
const WALK_BACK: usize = 0;

#[derive(Deserialize)]
pub struct RecoveryArgs {
    #[serde(default)]
    anchor: Value,
    #[serde(default)]
    radius: Value,
}

enum RecoveryPhase {
    Respawn,
    Ticks(u64),
    WalkBack { asked: bool },
    Walk,
    Walking,
}

/// Frozen `DeathRecovery.execute`: wait for the respawn (bounded 20 s), three
/// ticks, then the caller's `walkBack` or a walk to the anchor. Neither result
/// is read: `validate` decides.
pub struct DeathRecovery {
    anchor: Option<WorldTile>,
    radius: i32,
    phase: RecoveryPhase,
}

fn read_anchor(value: &Value) -> Option<WorldTile> {
    let tile = value.get("tile").unwrap_or(value);
    Some(WorldTile {
        x: i32::try_from(tile.get("x")?.as_i64()?).ok()?,
        z: i32::try_from(tile.get("z")?.as_i64()?).ok()?,
        level: i32::try_from(tile.get("level")?.as_i64()?).ok()?,
    })
}

impl DeathRecovery {
    pub fn begin<H: Host>(args: RecoveryArgs, host: &mut H) -> Start<Self, Value> {
        let anchor = read_anchor(&args.anchor);
        if anchor.is_none() && !host.has(WALK_BACK) {
            return Start::Done(Value::Null);
        }
        host.arm(RESPAWN_WAIT_MS);
        Start::Run(Self {
            anchor,
            radius: normalized_radius(args.radius.as_f64()),
            phase: RecoveryPhase::Respawn,
        })
    }

    /// One step; `arrived(anchor, radius)` is the frozen `isArrived`.
    pub fn step<H: Host>(
        &mut self,
        host: &mut H,
        arrived: impl Fn(WorldTile, i32) -> bool,
    ) -> Ticked<Value, H> {
        loop {
            let settled = match self.phase {
                RecoveryPhase::Respawn => self.respawn(host),
                RecoveryPhase::Ticks(due) => self.wait_ticks(host, due),
                RecoveryPhase::WalkBack { asked: false } => self.ask_walk_back::<H>(),
                RecoveryPhase::WalkBack { asked: true } => self.validate_walk_back(host),
                RecoveryPhase::Walk => self.start_walk(host, &arrived),
                RecoveryPhase::Walking => self.settle_walk(host, &arrived),
            };
            if let Some(ticked) = settled {
                return ticked;
            }
        }
    }
    /// The respawn wait's result is frozen and not read; the tick wait starts after it.
    fn respawn<H: Host>(&mut self, host: &mut H) -> Option<Ticked<Value, H>> {
        let respawned = host
            .observe(|scene| scene.ingame().unwrap_or(false) && scene.here().is_some());
        if !respawned && !host.bound_reached() {
            return Some(Ok(Tick::Wait));
        }
        // Frozen: the respawn wait's result is not read.
        self.phase = RecoveryPhase::Ticks(posted_tick(host).saturating_add(RESPAWN_TICKS));
        None
    }
    fn wait_ticks<H: Host>(&mut self, host: &mut H, due: u64) -> Option<Ticked<Value, H>> {
        if posted_tick(host) < due {
            return Some(Ok(Tick::Wait));
        }
        self.phase = if host.has(WALK_BACK) {
            RecoveryPhase::WalkBack { asked: false }
        } else {
            RecoveryPhase::Walk
        };
        None
    }
    fn ask_walk_back<H: Host>(&mut self) -> Option<Ticked<Value, H>> {
        self.phase = RecoveryPhase::WalkBack { asked: true };
        Some(Ok(Tick::call(WALK_BACK, Vec::new())))
    }
    fn validate_walk_back<H: Host>(&mut self, host: &mut H) -> Option<Ticked<Value, H>> {
        if let Some(Err(thrown)) = host.reply() {
            return Some(Ok(Tick::thrown(thrown)));
        }
        // Frozen ignores walkBack's result: validate decides.
        Some(Ok(Tick::Done(Value::Null)))
    }
    fn start_walk<H: Host>(
        &mut self,
        host: &mut H,
        arrived: &impl Fn(WorldTile, i32) -> bool,
    ) -> Option<Ticked<Value, H>> {
        let Some(anchor) = self.anchor else {
            return Some(Ok(Tick::Done(Value::Null)));
        };
        // Frozen `walkResilient` returns at once when arrived.
        if arrived(anchor, self.radius) {
            return Some(Ok(Tick::Done(Value::Null)));
        }
        host.arm(WALK_BOUND_MS);
        host.emit(InteractReq::WalkNear {
            x: anchor.x,
            z: anchor.z,
            level: anchor.level,
            radius: self.radius,
            compat_tile_intent: true,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: true,
            request_id: 0,
            track_door_crossing: false,
            avoid: Vec::new(),
            cross: Vec::new(),
            allow_prereq_dialogue: None,
            allow_quest_start: None,
        });
        self.phase = RecoveryPhase::Walking;
        Some(Ok(Tick::Wait))
    }
    fn settle_walk<H: Host>(
        &mut self,
        host: &mut H,
        arrived: &impl Fn(WorldTile, i32) -> bool,
    ) -> Option<Ticked<Value, H>> {
        let Some(anchor) = self.anchor else {
            return Some(Ok(Tick::Done(Value::Null)));
        };
        // The walk's own result is not read: validate decides.
        if arrived(anchor, self.radius) || host.bound_reached() {
            return Some(Ok(Tick::Done(Value::Null)));
        }
        Some(Ok(Tick::Wait))
    }
}

fn chat_pair(line: &api::snapshot::ChatLineView) -> (i32, &str) {
    (line.sequence, line.text.as_str())
}

fn has_zero_hitpoints(stats: &[api::snapshot::StatView]) -> bool {
    stats
        .iter()
        .any(|stat| stat.name == "hitpoints" && stat.effective <= 0)
}
