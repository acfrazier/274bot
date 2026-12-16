//! The posted-scene lens and isolate services a hunt reads (ADR 0009,
//! ADR 0016 item 5). The walk and travel suite ([`crate::travel`]) reads
//! the same lens.
//! The hunt policy owns what it reads: which page, which row fields and
//! which default each observation fills. This module names that surface:
//! the [`Scene`] lens over the isolate's posted pages and the [`Surface`]
//! services (selected content, the walk-wait table). The JS isolate
//! installs its implementation once per thread
//! (`crates/script-js/src/compat/hunt_host.rs`); nothing here holds an
//! isolate type.
//!
//! The row pages are borrowed, never copied: [`Pages`] hands out
//! [`NpcRef`], [`LocRef`], [`ItemRef`], [`ChatLineRef`], [`CarryRef`] and
//! [`DoorCrossingRef`] views whose strings point into the isolate's
//! interned rows, so a hot-path scan allocates nothing and an observation
//! converts each row at most once, straight into its own owned fields.

use api::game_data::SelectedGameData;
use api::line_of_sight::CollisionQuery;
use script::combat::tables::CombatTables;
use script::native::ActionError;
use serde_json::Value;
use std::cell::Cell;
use std::ops::ControlFlow;
use std::rc::Rc;
use std::sync::Arc;

/// A world tile, in the pages' own coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Tile {
    pub x: i32,
    pub z: i32,
    pub level: i32,
}

impl Tile {
    pub fn equals(self, other: Tile) -> bool {
        self.x == other.x && self.z == other.z && self.level == other.level
    }

    /// The same tile as a host world tile.
    pub fn world(self) -> api::snapshot::WorldTile {
        api::snapshot::WorldTile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

/// Decode an actor's posted south-west path head, never its rendered tile.
/// A non-positive size means the network position was not posted.
pub fn network_tile(nx: i32, nz: i32, level: i32, size: i32) -> Option<Tile> {
    (size > 0).then_some(Tile {
        x: nx,
        z: nz,
        level,
    })
}

/// Chebyshev distance between two native path-head tiles, with other levels
/// infinitely far. Public rendered positions and cached distances are separate.
pub fn network_distance(from: Tile, to: Tile) -> i32 {
    api::query::chebyshev_to(
        api::snapshot::WorldTile {
            x: from.x,
            z: from.z,
            level: from.level,
        },
        api::snapshot::WorldTile {
            x: to.x,
            z: to.z,
            level: to.level,
        },
    )
}

/// One posted item row (pack, bank, side pack, equipment, shop, trade or
/// make panel), borrowed from the page: the name and the op labels point
/// into the isolate's interned rows, so scanning a page allocates nothing.
#[derive(Clone, Copy, Debug)]
pub struct ItemRef<'a> {
    pub id: i32,
    pub count: i32,
    pub name: Option<&'a str>,
    pub slot: Option<i32>,
    /// The posted interface component, `None` when the row omitted it.
    pub component: Option<i32>,
    pub ops: &'a [Rc<str>],
    pub noted: bool,
}

impl<'a> ItemRef<'a> {
    /// The name, or `""` when the row posted none.
    pub fn name_or_empty(self) -> &'a str {
        self.name.unwrap_or_default()
    }

    /// The posted slot, or the reader's `-1` default.
    pub fn slot_or_unset(self) -> i32 {
        self.slot.unwrap_or(-1)
    }

    /// The posted component, or the reader's `-1` default.
    pub fn component_or_unset(self) -> i32 {
        self.component.unwrap_or(-1)
    }
}

/// One posted npc row, with its combat and path-head facts, borrowed from
/// the page like [`ItemRef`].
#[derive(Clone, Copy, Debug)]
pub struct NpcRef<'a> {
    pub index: i32,
    pub id: i32,
    pub name: &'a str,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub nx: i32,
    pub nz: i32,
    pub size: i32,
    pub distance: i32,
    pub health: i32,
    pub in_combat: bool,
    pub actions: &'a [Rc<str>],
    pub target_kind: i32,
    pub target_index: i32,
    /// The primary animation id, `-1` for none.
    pub animation: i32,
}

impl NpcRef<'_> {
    /// The posted path head, decoded from the network facts in this row.
    pub fn network_tile(&self) -> Option<Tile> {
        network_tile(self.nx, self.nz, self.level, self.size)
    }

    /// The npc's rendered tile.
    pub fn tile(&self) -> Tile {
        Tile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

/// One posted loc or ground row: identity and place, borrowed from the
/// page like [`ItemRef`].
#[derive(Clone, Copy, Debug)]
pub struct LocRef<'a> {
    pub id: i32,
    pub name: Option<&'a str>,
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub distance: i32,
    /// The posted op labels, slot order (empty and `hidden` slots included).
    pub actions: &'a [Rc<str>],
    /// Placed loc wall shape; zero for rows that are not locs.
    pub shape: u8,
    /// Placed loc wall angle; zero for rows that are not locs.
    pub angle: u8,
}

impl LocRef<'_> {
    /// The name, or `""` when the row posted none.
    pub fn name_or_empty(&self) -> &str {
        self.name.unwrap_or_default()
    }

    pub fn tile(&self) -> Tile {
        Tile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

/// One posted chat line, borrowed from the page like [`ItemRef`].
#[derive(Clone, Copy, Debug)]
pub struct ChatLineRef<'a> {
    pub seq: i32,
    pub text: &'a str,
}

/// One posted walk-missing-carry row: an item a failed route still needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CarryRef {
    pub id: i32,
    pub count: i32,
}

/// The latest measured door crossing, borrowed from the page like
/// [`ItemRef`]: the walk request it belongs to, the door and the ticks of
/// its Open, open, step and cross.
#[derive(Clone, Copy, Debug)]
pub struct DoorCrossingRef<'a> {
    pub request_id: u64,
    pub tile: Tile,
    pub name: &'a str,
    pub open_sent: u64,
    pub opened: u64,
    pub stepped: u64,
    pub crossed: u64,
}

/// One posted skill row: only the levels machines read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skill {
    pub base: i32,
    pub effective: i32,
}

/// The posted stats page, in the row order the pages carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Skills {
    pub hitpoints: Option<Skill>,
    pub prayer: Option<Skill>,
    pub magic: Option<Skill>,
}

/// One posted varp row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Varp {
    pub index: i32,
    pub value: i32,
}

/// One projectile's classification facts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Projectile {
    pub spotanim: i32,
    pub target_player_index: Option<i32>,
}

/// One page set of the posted scene. Every scalar getter is the page's own
/// value: `None` when the page was never posted, without a default filled
/// in. Row pages are borrowed, never copied: the `has_*` predicates
/// answer in O(1) whether the page was posted, and the `for_each_*`
/// scans hand out [`NpcRef`], [`LocRef`], [`ItemRef`] and
/// [`ChatLineRef`] views whose strings point into the isolate's
/// interned rows, so a scan makes no row copies; [`ControlFlow::Break`]
/// from the callback cuts the scan short. A posted empty page and an
/// unposted page scan the same (nothing), so a reader that must tell
/// them apart checks the `has_*` predicate first.
///
/// A logout forgets the session: [`Scene::since_login`] holds only pages
/// posted since the login, [`Scene::latest`] keeps every posted page, and
/// [`Scene::since_logout`] keeps pages posted since the last logout.
pub trait Pages: PagesState + PagesRows {
    /// The posted chat options, one owned copy each; an unposted page
    /// reads as none. Convenience for the observations that keep their
    /// own copy.
    fn chat_options(&self) -> Vec<String> {
        let mut options = Vec::new();
        self.for_each_chat_option(&mut |option| {
            options.push(option.to_string());
            ControlFlow::Continue(())
        });
        options
    }
}

/// The scalar scene observations a hunt reads off a page set: every
/// getter is the page's own value, `None` when the page was never
/// posted, without a default filled in.
pub trait PagesState {
    fn here(&self) -> Option<Tile>;
    fn ingame(&self) -> Option<bool>;
    fn hold(&self) -> Option<bool>;
    fn ours(&self) -> Option<bool>;
    fn scene_state(&self) -> Option<i32>;
    fn user_move_intent_seq(&self) -> Option<u64>;
    fn chat_continue(&self) -> Option<bool>;
    fn chat_open(&self) -> Option<bool>;
    fn chat_modal_id(&self) -> Option<i32>;
    fn main_modal_id(&self) -> Option<i32>;
    fn animating(&self) -> Option<bool>;
    fn self_target_kind(&self) -> Option<i32>;
    fn self_target_index(&self) -> Option<i32>;
    fn self_slot(&self) -> Option<i32>;
    fn inv_size(&self) -> Option<i32>;
    fn bank_open(&self) -> Option<bool>;
    fn bank_loaded(&self) -> Option<bool>;
    fn bank_generation(&self) -> Option<u64>;
    fn bank_op_result_seq(&self) -> Option<u64>;
    fn bank_op_result(&self) -> Option<bool>;
    fn withdraw_x_result_seq(&self) -> Option<u64>;
    fn withdraw_x_result(&self) -> Option<bool>;
    fn stats(&self) -> Option<Skills>;
    fn collision(&self) -> Option<CollisionQuery>;
    /// The latest measured door crossing, when posted.
    fn door_crossing(&self) -> Option<DoorCrossingRef<'_>>;
}

/// The row scans a hunt runs over a page set: the `has_*` predicates
/// answer in O(1) whether a page was posted, and the `for_each_*` scans
/// hand out borrowed row views, so a scan makes no row copies;
/// [`ControlFlow::Break`] from the callback cuts the scan short. A
/// posted empty page and an unposted page scan the same (nothing), so a
/// reader that must tell them apart checks the `has_*` predicate first.
pub trait PagesRows {
    /// Whether the npc page was posted.
    fn has_npcs(&self) -> bool;
    /// Whether the projectile page was posted.
    fn has_projectiles(&self) -> bool;
    /// Whether the varp page was posted.
    fn has_varps(&self) -> bool;
    /// Whether the pack page was posted.
    fn has_inv(&self) -> bool;
    /// Whether the walk-missing-carry page was posted.
    fn has_walk_missing_carry(&self) -> bool;

    /// Scan the posted npc rows.
    fn for_each_npc(&self, f: &mut dyn FnMut(NpcRef<'_>) -> ControlFlow<()>);
    /// Scan the posted loc rows.
    fn for_each_loc(&self, f: &mut dyn FnMut(LocRef<'_>) -> ControlFlow<()>);
    /// Scan the posted ground stacks: loc rows without a placement.
    fn for_each_ground(&self, f: &mut dyn FnMut(LocRef<'_>) -> ControlFlow<()>);
    /// Scan the posted pack rows.
    fn for_each_inv(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
    /// Scan the posted equipment rows.
    fn for_each_equipment(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
    /// Scan the posted bank rows.
    fn for_each_bank(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
    /// Scan the posted side-pack rows.
    fn for_each_bank_side(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
    /// Scan the posted chat lines.
    fn for_each_chat_line(&self, f: &mut dyn FnMut(ChatLineRef<'_>) -> ControlFlow<()>);
    /// Scan the posted chat options.
    fn for_each_chat_option(&self, f: &mut dyn FnMut(&str) -> ControlFlow<()>);
    /// Scan the posted varp rows.
    fn for_each_varp(&self, f: &mut dyn FnMut(Varp) -> ControlFlow<()>);
    /// Scan the posted projectiles.
    fn for_each_projectile(&self, f: &mut dyn FnMut(Projectile) -> ControlFlow<()>);
    /// Scan the posted walk-missing-carry rows.
    fn for_each_walk_missing_carry(&self, f: &mut dyn FnMut(CarryRef) -> ControlFlow<()>);
}

/// The posted scene a hunt reads: its epochs and its three page sets.
pub trait Scene {
    /// The distinct-scene counter (isolate start or `ResetSession`).
    fn epoch(&self) -> u64;
    /// The posted server tick.
    fn tick(&self) -> Option<u64>;
    /// The tick of the session's first post.
    fn session_tick(&self) -> Option<u64>;
    /// The plain delta merge over every posted page.
    fn latest(&self) -> &dyn Pages;
    /// Pages posted since the current login.
    fn since_login(&self) -> &dyn Pages;
    /// Pages posted since the last logout.
    fn since_logout(&self) -> &dyn Pages;
}

/// The isolate services a hunt reads besides the scene: the selected
/// content, its combat index and the walk-wait table. The JS isolate
/// installs one implementation per thread before any script hook runs.
pub trait Surface {
    /// Read the posted scene.
    fn scene(&self, read: &mut dyn FnMut(&dyn Scene));
    /// The isolate's selected (verified) content, when configured.
    fn selected_data(&self) -> Option<Arc<SelectedGameData>>;
    /// The cached selected combat index.
    fn combat_tables(&self) -> Result<Arc<CombatTables>, ActionError>;
    /// The selected content's random-event casket item id.
    fn random_event_casket_id(&self) -> Option<i32>;
    /// One walk-wait service call (`"begin"`, `"settled"`, ...).
    fn walk_wait(&self, input: &Value) -> Value;
    /// Re-arm a live wait's user-move-intent baseline.
    fn walk_wait_update_baseline(&self, token: u64, baseline: u64);
}

thread_local! {
    static SURFACE: Cell<Option<&'static dyn Surface>> = const { Cell::new(None) };
}

/// Install this thread's hunt [`Surface`]. The isolate thread calls it once,
/// before any script hook can run.
pub fn install_surface(surface: &'static dyn Surface) {
    SURFACE.with(|slot| slot.set(Some(surface)));
}

/// The installed surface; panics when no isolate installed one.
pub fn surface() -> &'static dyn Surface {
    SURFACE
        .with(Cell::get)
        .expect("the hunt surface is not installed on this thread")
}

/// Read the posted scene through the installed [`Surface`].
pub fn with_scene<R>(read: impl FnOnce(&dyn Scene) -> R) -> R {
    let mut read = Some(read);
    let mut out = None;
    surface().scene(&mut |scene| {
        let read = read.take().expect("the scene read runs once");
        out = Some(read(scene));
    });
    out.expect("the hunt surface did not lend its scene")
}

/// The isolate's selected (verified) content, through the installed
/// [`Surface`].
pub fn selected_data() -> Option<Arc<SelectedGameData>> {
    surface().selected_data()
}

/// The cached selected combat index, through the installed [`Surface`].
pub fn combat_tables() -> Result<Arc<CombatTables>, ActionError> {
    surface().combat_tables()
}

/// The selected content's random-event casket item id.
pub fn random_event_casket_id() -> Option<i32> {
    surface().random_event_casket_id()
}

/// One walk-wait service call (`"begin"`, `"settled"`, ...), through the
/// installed [`Surface`].
pub fn walk_wait(input: &Value) -> Value {
    surface().walk_wait(input)
}

/// Re-arm a live wait's user-move-intent baseline, through the installed
/// [`Surface`].
pub fn walk_wait_update_baseline(token: u64, baseline: u64) {
    surface().walk_wait_update_baseline(token, baseline)
}
