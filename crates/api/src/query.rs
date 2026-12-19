//! Borrowing family queries: look up views from the last rebuild without
//! allocating a new world copy.
//!
//! `Query<'a, T>` is the chainable predicate builder. The typed filters
//! are extension traits (`EntityQueryExt` … `ChatQueryExt`), one per
//! entity family, each implemented for `Query<T>` over the matching view
//! so a fluent chain reads `npcs().withName("Goblin").withinDistance(10)
//! .nearest()`. `SceneQuery` reads the built scene's collision grid,
//! `widget_search`/`loc_approach` hold the free helper fns.

use crate::domain::CollisionFlag;
use crate::snapshot::{LocView, LocalTile, NpcView, SceneView, WorldTile};
use std::sync::Arc;

/// Where the candidate values live: a borrowed snapshot slice, or an
/// owned copy for derived sub-queries (`WidgetQueryExt::items`,
/// `SideTabQueryExt::widgets`).
enum Values<'a, T> {
    Borrowed(&'a [T]),
    Owned(Vec<T>),
}

impl<'a, T> Values<'a, T> {
    fn as_slice(&self) -> &[T] {
        match self {
            Values::Borrowed(v) => v,
            Values::Owned(v) => v,
        }
    }
}

/// One filter a query applies to each candidate.
type Predicate<'a, T> = dyn Fn(&T) -> bool + 'a;

/// Chainable predicate builder over a borrowed slice. Each `where_` narrows
/// the candidate set; terminal methods evaluate the combined predicates.
pub struct Query<'a, T> {
    values: Values<'a, T>,
    predicates: Vec<Box<Predicate<'a, T>>>,
    origin: Option<WorldTile>,
}

impl<'a, T> Query<'a, T> {
    pub fn new(values: &'a [T]) -> Self {
        Query {
            values: Values::Borrowed(values),
            predicates: Vec::new(),
            origin: None,
        }
    }

    /// A query over an owned candidate set (the derived sub-queries).
    pub fn from_owned(values: Vec<T>) -> Self {
        Query {
            values: Values::Owned(values),
            predicates: Vec::new(),
            origin: None,
        }
    }

    /// Set the local player's network tile for actor distance filters and ranking.
    ///
    /// Actor `within_distance` and `nearest` queries return no match until an
    /// origin is set. Static loc and ground-item queries keep their posted
    /// network-origin distance.
    pub fn with_origin(mut self, origin: WorldTile) -> Self {
        self.origin = Some(origin);
        self
    }

    pub fn where_(&mut self, p: impl Fn(&T) -> bool + 'a) -> &mut Self {
        self.predicates.push(Box::new(p));
        self
    }

    fn all_predicates(&self, value: &T) -> bool {
        self.predicates.iter().all(|p| p(value))
    }

    pub fn results(&self) -> Vec<&T> {
        self.values
            .as_slice()
            .iter()
            .filter(|v| self.all_predicates(v))
            .collect()
    }

    pub fn first(&self) -> Option<&T> {
        self.values
            .as_slice()
            .iter()
            .find(|v| self.all_predicates(v))
    }

    pub fn last(&self) -> Option<&T> {
        self.values
            .as_slice()
            .iter()
            .rev()
            .find(|v| self.all_predicates(v))
    }

    pub fn exists(&self) -> bool {
        self.first().is_some()
    }

    pub fn empty(&self) -> bool {
        self.first().is_none()
    }

    pub fn count(&self) -> usize {
        self.values
            .as_slice()
            .iter()
            .filter(|v| self.all_predicates(v))
            .count()
    }
}

/// The m8aq `normalized`: trimmed, case-folded.
fn normalized(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

/// Zero-allocation check against a pre-normalized (`trim().to_ascii_lowercase()`)
/// target slice.
fn matches_normalized_any(value: &str, wanted: &[String]) -> bool {
    let trimmed = value.trim();
    wanted.iter().any(|w| trimmed.eq_ignore_ascii_case(w))
}

/// Zero-allocation substring check against pre-normalized terms; empty terms
/// match to preserve `str::contains("")` semantics.
fn contains_normalized_any(value: &str, terms: &[String]) -> bool {
    let trimmed = value.trim();
    terms
        .iter()
        .any(|term| term.is_empty() || contains_ignore_ascii_case(trimmed, term))
}

/// Zero-allocation action check against a pre-normalized target slice.
fn actions_match_any(actions: &[Option<String>], wanted: &[String]) -> bool {
    for action in actions {
        if let Some(action) = action.as_deref() {
            if matches_normalized_any(action, wanted) {
                return true;
            }
        }
    }
    false
}

/// Anchored `*`-wildcard match (the m8aq `matchesWildcard` glob: every
/// non-`*` char is literal; the caller lowercases for the `i` flag).
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Chebyshev distance; a level mismatch is infinitely far (the m8aq
/// `chebyshevDistance`). This is public so adapters can reuse the host's
/// distance policy rather than reimplementing coordinate arithmetic.
pub fn chebyshev_to(a: WorldTile, b: WorldTile) -> i32 {
    a.chebyshev(b)
}

/// ASCII case-insensitive substring test without allocating; an empty
/// `needle` matches.
pub fn contains_ignore_ascii_case(hay: &str, needle: &str) -> bool {
    let (hay, needle) = (hay.as_bytes(), needle.as_bytes());
    !needle.is_empty()
        && hay
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Distance to the nearest tile in an NPC's server footprint.
/// Unknown sizes and different levels cannot establish proximity.
pub fn npc_footprint_distance(from: WorldTile, origin: WorldTile, size: i32) -> Option<i32> {
    if size <= 0 || from.level != origin.level {
        return None;
    }
    let last = size - 1;
    let closest = WorldTile {
        x: from.x.clamp(origin.x, origin.x.saturating_add(last)),
        z: from.z.clamp(origin.z, origin.z.saturating_add(last)),
        level: origin.level,
    };
    Some(chebyshev_to(from, closest))
}

/// Most tiles a player walks in one engine cycle: running advances two
/// (`PathingEntity.ts:135-149`).
pub const WALK_TILES_PER_TICK: u32 = 2;

/// Whether the player's observed position changed by a teleport instead of by
/// walking, between two observations `ticks` engine cycles apart. A plane
/// change is always one (stairs and ladders are the player's own click, and
/// the guardian climbs none). On a plane, a jump beyond what running covers in
/// the observed cycles is one, plus one cycle of slack: the position reaches
/// the client in the PLAYER_INFO that follows the tick marker (`World.ts:
/// 1108-1123`, `dialogue.rs` `DIALOGUE_APPROACH_SLACK_TICKS`).
///
/// Content that moves the player this way: the Maze and Mime events
/// (`macro_event_maze.rs2:15-18` `p_telejump`, `macro_event_mime.rs2:9-11`
/// `p_teleport`), the teleport of an ignored Genie or Mysterious Old Man
/// (`macro_events.rs2:120-137` `macro_event_fail_teleport`), the return to
/// Lumbridge when the tile the player left is blocked or gone
/// (`macro_events.rs2:235-241`), and the Monkey Madness knock-outs by the
/// ravine archers and the Ape Atoll guards, which `p_teleport` the player into
/// the jail cell (`mm_archer.rs2:66-91` `aa_archer_knockout`,
/// `aa_monkey_guard.rs2:58-76` `aa_guard_knockout`). A walk covers a few tiles
/// at running speed, which this rule never calls a teleport.
pub fn is_teleport(from: WorldTile, to: WorldTile, ticks: u32) -> bool {
    if from.level != to.level {
        return true;
    }
    let distance = (from.x - to.x)
        .unsigned_abs()
        .max((from.z - to.z).unsigned_abs());
    distance > WALK_TILES_PER_TICK.saturating_mul(ticks.saturating_add(1))
}

const FIX_COORD_BITS: u32 = 14;
const FIX_COORD_MASK: u32 = (1 << FIX_COORD_BITS) - 1;
const FIX_VALID: u32 = 1 << 31;

fn fix_coord(value: i32) -> Option<u32> {
    u32::try_from(value).ok().filter(|v| *v <= FIX_COORD_MASK)
}

/// A tile in 31 bits (x and z in 14 bits each, the plane in 2) plus a valid
/// bit, so a per-bot record of the last observed player position costs four
/// bytes and zero means none. A tile outside that range packs to `None`.
pub fn pack_fix(tile: WorldTile) -> Option<u32> {
    let level = u32::try_from(tile.level).ok().filter(|level| *level <= 3)?;
    Some(
        FIX_VALID
            | fix_coord(tile.x)?
            | (fix_coord(tile.z)? << FIX_COORD_BITS)
            | (level << (2 * FIX_COORD_BITS)),
    )
}

/// The tile of a packed fix ([`pack_fix`]). The valid bit is not checked.
pub fn unpack_fix(fix: u32) -> WorldTile {
    WorldTile {
        x: (fix & FIX_COORD_MASK) as i32,
        z: ((fix >> FIX_COORD_BITS) & FIX_COORD_MASK) as i32,
        level: ((fix >> (2 * FIX_COORD_BITS)) & 0b11) as i32,
    }
}

/// The m8aq `(string | number)[]` of `withNameOrId`: each value is either
/// a name (compared case-insensitively) or a def id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameOrId {
    Name(String),
    Id(i32),
}

/// A rectangle of world tiles (the m8aq `WorldArea`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldArea {
    pub min_x: i32,
    pub max_x: i32,
    pub min_z: i32,
    pub max_z: i32,
    pub level: i32,
}

impl WorldArea {
    pub fn contains_tile(&self, tile: WorldTile) -> bool {
        tile.level == self.level
            && tile.x >= self.min_x
            && tile.x <= self.max_x
            && tile.z >= self.min_z
            && tile.z <= self.max_z
    }
}

mod view_actor;
mod view_entity;
mod view_item;
mod view_widget;

mod ext_actor;
mod ext_chat;
mod ext_entity;
mod ext_item;
mod ext_local;
mod ext_stat;
mod ext_widget;

pub use ext_actor::{ActorQueryExt, NpcQueryExt, PlayerQueryExt};
pub use ext_chat::{ChatQueryExt, SideTabQueryExt};
pub use ext_entity::{EntityQueryExt, WorldQueryExt};
pub use ext_item::{GroundItemQueryExt, ItemQueryExt};
pub use ext_local::LocalQueryExt;
pub use ext_stat::{StatQueryExt, VarpQueryExt};
pub use ext_widget::{WidgetItemQueryExt, WidgetQueryExt};

mod reach;
pub use reach::*;

pub mod widget_search;

pub mod loc_approach;

/// The view for a slot index, if that slot was live in the last rebuild.
pub fn npc_by_index(npcs: &[NpcView], index: usize) -> Option<&NpcView> {
    npcs.iter().find(|view| view.index == index)
}

/// Live views standing on a tile.
pub fn npcs_at(npcs: &[NpcView], x: i32, z: i32) -> impl Iterator<Item = &NpcView> {
    npcs.iter().filter(move |view| view.x == x && view.z == z)
}
