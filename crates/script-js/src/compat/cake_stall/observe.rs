use crate::scene::observed::{ChatLine, ItemRow, Scene, SceneRow};
use api::cake_stall::{StallLoc, BAKER_STALL};
use script::cake_stall::{counts_as_stall_food, select_baker_stall};
use serde_json::Value;

/// Frozen `NEAR_STALL`: a claim this close to the stall tile may steal.
pub(super) const NEAR_STALL: i32 = 2;
/// Frozen `LOCKOUT_RE`: the server refuses stall steals within ten ticks of
/// combat with this line. It is neither a catch nor a watched-stand refusal.
pub(super) const LOCKOUT_LINE: &str = "can't steal from the market stall during combat";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Tile {
    pub(super) x: i32,
    pub(super) z: i32,
    pub(super) level: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SelectedLoc {
    pub(super) id: i32,
    pub(super) x: i32,
    pub(super) z: i32,
    pub(super) level: i32,
}

pub(super) struct Observation {
    pub(super) ingame: bool,
    pub(super) tick: i64,
    pub(super) here: Option<Tile>,
    pub(super) in_combat: bool,
    pub(super) abort: bool,
    pub(super) should_eat: bool,
    pub(super) inv_size: i32,
    pub(super) inv_len: usize,
    pub(super) carried: i32,
    pub(super) stall: Option<SelectedLoc>,
    pub(super) locked_out_until: Option<i64>,
    pub(super) chat_max_seq: i32,
    pub(super) lockout_seq: Option<i32>,
}

/// The posted facts this module decides from, read from the isolate scene.
pub(super) struct NativeObservation {
    pub(super) ingame: bool,
    pub(super) tick: i64,
    pub(super) here: Option<Tile>,
    pub(super) in_combat: bool,
    pub(super) inv_size: i32,
    pub(super) inv_len: usize,
    pub(super) carried: i32,
    pub(super) stall: Option<SelectedLoc>,
    pub(super) chat_max_seq: i32,
    pub(super) lockout_seq: Option<i32>,
}

impl NativeObservation {
    /// A logout forgets the session: only pages posted since login count.
    /// The stall is picked only for the ops that walk to or steal from it.
    pub(super) fn from_scene(scene: &Scene, pick_stall: bool) -> Self {
        let session = scene.since_login();
        let inv = session.inv();
        let lines = session.chat_lines();
        Self {
            ingame: session.ingame().unwrap_or(false),
            tick: tick_of(scene),
            here: session.here().map(|tile| Tile {
                x: tile.x,
                z: tile.z,
                level: tile.level,
            }),
            in_combat: session.in_combat().unwrap_or(false),
            inv_size: session.inv_size().unwrap_or(0),
            inv_len: inv.map_or(0, Vec::len),
            carried: inv.map_or(0, |rows| carried_total(rows)),
            stall: if pick_stall {
                session.locs().and_then(|locs| selected_stall(locs))
            } else {
                None
            },
            chat_max_seq: lines.map_or(-1, |lines| max_seq(lines)),
            lockout_seq: lines.and_then(|lines| lockout_seq(lines)),
        }
    }

    pub(super) fn with_callback_values(&self, values: CallbackValues) -> Observation {
        Observation {
            ingame: self.ingame,
            tick: self.tick,
            here: self.here,
            in_combat: self.in_combat,
            abort: values.abort,
            should_eat: values.should_eat,
            inv_size: self.inv_size,
            inv_len: self.inv_len,
            carried: self.carried,
            stall: self.stall,
            locked_out_until: values.locked_out_until,
            chat_max_seq: self.chat_max_seq,
            lockout_seq: self.lockout_seq,
        }
    }
}

/// The session tick, clamped into `i64`.
pub(super) fn tick_of(scene: &Scene) -> i64 {
    scene
        .session_tick()
        .map_or(0, |tick| i64::try_from(tick).unwrap_or(i64::MAX))
}

/// The carried cakes: the counts of the named inventory rows.
pub(super) fn carried_total(rows: &[ItemRow]) -> i32 {
    sum_carried(rows.iter().filter_map(named_count))
}

pub(super) fn named_count(row: &ItemRow) -> Option<(&str, i32)> {
    row.name.as_deref().map(|name| (name, row.count))
}

pub(super) fn max_seq(lines: &[ChatLine]) -> i32 {
    lines.iter().map(|line| line.seq).max().unwrap_or(-1)
}

pub(super) fn lockout_seq(lines: &[ChatLine]) -> Option<i32> {
    lines
        .iter()
        .filter(|line| contains_ascii_ci(&line.text, LOCKOUT_LINE))
        .map(|line| line.seq)
        .max()
}

/// The callback-side values a head observe folds into an [`Observation`].
#[derive(Clone, Copy)]
pub(super) struct CallbackValues {
    pub(super) abort: bool,
    pub(super) should_eat: bool,
    pub(super) locked_out_until: Option<i64>,
}

pub(super) fn step_i32(step: &Value, key: &str) -> Option<i32> {
    step.get(key)
        .and_then(Value::as_i64)
        .and_then(|value| i32::try_from(value).ok())
}

/// ASCII case-insensitive substring test, without the copy.
pub(super) fn contains_ascii_ci(hay: &str, needle: &str) -> bool {
    hay.as_bytes()
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

pub(super) fn sum_carried<'a>(inv: impl IntoIterator<Item = (&'a str, i32)>) -> i32 {
    inv.into_iter()
        .filter(|(name, _)| counts_as_stall_food(name))
        .fold(0_i32, |sum, (_, count)| sum.saturating_add(count))
}

pub(super) fn pack_full(obs: &Observation) -> bool {
    obs.inv_size > 0 && obs.inv_len >= obs.inv_size as usize
}

pub(super) fn at_goal(obs: &Observation, fill_to: Option<i32>) -> bool {
    pack_full(obs) || fill_to.is_some_and(|target| obs.carried >= target)
}

/// The action names of `loc`, borrowed.
fn loc_actions(loc: &SceneRow) -> Vec<&str> {
    loc.actions.iter().map(|action| &**action).collect()
}

pub(super) fn selected_stall(locs: &[SceneRow]) -> Option<SelectedLoc> {
    // `select_baker_stall` only takes the pinned loc id, so only those rows
    // are viewed.
    let pinned: Vec<&SceneRow> = locs
        .iter()
        .filter(|loc| loc.id == BAKER_STALL.loc_id)
        .collect();
    let action_refs: Vec<Vec<&str>> = pinned.iter().map(|loc| loc_actions(loc)).collect();
    let views: Vec<StallLoc<'_>> = pinned
        .iter()
        .zip(action_refs.iter())
        .map(|(loc, actions)| StallLoc {
            id: loc.id,
            name: loc.name.as_deref(),
            x: loc.x,
            z: loc.z,
            level: loc.level,
            distance: loc.distance,
            actions,
        })
        .collect();
    select_baker_stall(Some(&BAKER_STALL), &views).map(|loc| SelectedLoc {
        id: loc.id,
        x: loc.x,
        z: loc.z,
        level: loc.level,
    })
}
