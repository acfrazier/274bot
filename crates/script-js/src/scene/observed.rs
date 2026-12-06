//! One decoded scene per isolate thread.
//!
//! The isolate decodes each posted `Snapshot` FlatBuffer once and applies it
//! here before any module hook runs. Step machines read these owned rows at
//! call time instead of keeping their own copy of the NPC, inventory and loc
//! tables.
//!
//! The merge rule is the snapshot's delta rule: `tick` is always carried; a
//! page the post did not carry keeps its last value, and a page never posted
//! stays absent. Nothing here invents a zero, `-1` or empty table for state
//! the host did not post. Each module applies its own default at read time.
//!
//! Every page remembers the post that carried it. That lets a module keep
//! its logout rule without a private copy: most machines treat a post that
//! carries `ingame == false` as "forget the session", which is
//! [`Scene::since_login`]. [`Scene::latest`] is the plain delta merge over
//! posted pages. Unlike the JS materializer it fills no default for a page
//! the first post of a session omitted: that page stays absent.
//!
//! The scene keeps only what its readers use. Names and op lists are
//! interned per isolate ([`Text`], [`Ops`]), so a repeated loc, npc or item
//! name is allocated once and shared, not copied per row per post. The
//! interner is bounded ([`INTERN_CAP`]) and resets when full.
//! Loc and ground rows are the slim [`SceneRow`]; player rows retain their
//! network path head beside targeting identity, and NPC rows also retain
//! combat facts. Stats keep only the skill values machines read ([`Skills`]).
//! The side-tab and bank-stand tables keep the one fact read from each.

use crate::wire::{
    ApiProgress, CombatStyle, DoorCrossing, JournalEvidence as JournalEvidenceWire,
    QuestProgressRow, QuestStatus, Row, SceneEntity, Snapshot, Stat,
};
use api::line_of_sight::CollisionQuery;
use api::quest_progress::{EvidenceStamp, ProgressFlag};
use api::selected::{FactKey, Gap, Knowledge, RunKey, Truth};
use api::snapshot::QuestListStatus;
use flatbuffers::{ForwardsUOffset, Vector};
use script::api_progress::{
    JournalEvidence as ApiJournalEvidence, ProgressPage, QuestProgressRow as ApiQuestProgressRow,
};
use script::economy::scene::MakeButton;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::num::NonZeroI32;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

type TableVector<'a, T> = Option<Vector<'a, ForwardsUOffset<T>>>;
type StringVector<'a> = Option<Vector<'a, ForwardsUOffset<&'a str>>>;

thread_local! {
    static SCENE: RefCell<Scene> = RefCell::new(Scene::fresh());
}

/// Side tab 0: the combat tab whose root [`Lens::combat_tab_root`] keeps.
const COMBAT_TAB: i32 = 0;

/// Interned text: repeated strings share one allocation.
pub type Text = Rc<str>;
/// An interned op/action list in posted slot order.
pub type Ops = Rc<[Text]>;

/// Upper bound on interned strings plus lists. Past it the interner starts
/// over; rows already built keep their `Rc`s, so nothing they hold changes.
const INTERN_CAP: usize = 1024;

/// Distinct scenes (isolate start or `ResetSession`), for [`Stamp`].
static EPOCH: AtomicU64 = AtomicU64::new(1);

/// Apply one decoded post. Called once per `IsolateCmd::Snapshot`, before
/// the module hooks.
pub fn apply(snap: &Snapshot<'_>) {
    SCENE.with(|scene| scene.borrow_mut().apply(snap));
}

/// Read the scene. Must not re-enter [`apply`], [`on_reset`] or [`post`].
pub fn with<R>(f: impl FnOnce(&Scene) -> R) -> R {
    SCENE.with(|scene| f(&scene.borrow()))
}

/// `ResetSession`: the next post is a keyframe for a new session.
pub fn on_reset() {
    SCENE.with(|scene| *scene.borrow_mut() = Scene::fresh());
}

mod apply;
mod build;
mod read;
mod rows;

pub use rows::*;

/// One posted page and the post that carried it.
#[derive(Clone, Debug)]
struct Page<T> {
    seq: u64,
    value: T,
}

type Slot<T> = Option<Page<T>>;

macro_rules! scene_pages {
    (
        copy { $( $(#[$cdoc:meta])* $cname:ident : $cty:ty ),* $(,)? }
        rows { $( $(#[$doc:meta])* $rname:ident : $rty:ty ),* $(,)? }
        shared { $( $sname:ident : $sty:ty => $shared:ident ),* $(,)? }
    ) => {
        /// The decoded scene. Fields are pages; read them through a [`Lens`].
        #[derive(Default)]
        pub struct Scene {
            /// This scene's [`Stamp`] epoch.
            epoch: u64,
            /// Interned names and op lists for the rows below.
            strings: Interner,
            /// Posts applied since the last reset (the current post's id).
            seq: u64,
            /// The post that last carried `ingame == false` (0 = none).
            logout_seq: u64,
            tick: Option<u64>,
            scene_fence: script::native::ledger::SceneFence,
            $( $cname: Slot<$cty>, )*
            $( $rname: Slot<$rty>, )*
            $( $sname: Slot<Rc<Vec<$sty>>>, )*
        }

        impl<'a> Lens<'a> {
            $(
                $(#[$cdoc])*
                pub fn $cname(&self) -> Option<$cty> {
                    self.get(&self.scene.$cname).copied()
                }
            )*
            $(
                $(#[$doc])*
                pub fn $rname(&self) -> Option<&'a $rty> {
                    self.get(&self.scene.$rname)
                }
            )*
            $(
                pub fn $sname(&self) -> Option<&'a Vec<$sty>> {
                    self.get(&self.scene.$sname).map(Rc::as_ref)
                }

                pub(crate) fn $shared(&self) -> Option<Rc<Vec<$sty>>> {
                    self.get(&self.scene.$sname).cloned()
                }
            )*
        }

        impl Post<'_> {
            $(
                pub(crate) fn $cname(&mut self, value: $cty) -> &mut Self {
                    self.scene.$cname = Some(Page { seq: self.seq, value });
                    self
                }
            )*
            $(
                pub(crate) fn $rname(&mut self, value: $rty) -> &mut Self {
                    self.scene.$rname = Some(Page { seq: self.seq, value });
                    self
                }
            )*
            $(
                pub(crate) fn $sname(&mut self, value: Vec<$sty>) -> &mut Self {
                    self.scene.$sname = Some(Page {
                        seq: self.seq,
                        value: Rc::new(value),
                    });
                    self
                }
            )*
        }
    };
}

scene_pages! {
    copy {
        ingame: bool,
        here: Tile,
        hold: bool,
        ours: bool,
        scene_state: i32,
        animating: bool,
        /// The local player's primary animation id (`-1` idle).
        self_anim: i32,
        /// Host-observed local motion; 0/omitted is unknown, not stationary.
        local_player_motion: u8,
        in_combat: bool,
        self_slot: i32,
        self_target_kind: i32,
        self_target_index: i32,
        user_move_intent_seq: u64,
        /// Host-published fingerprint of the current chat-modal page.
        chat_page_fingerprint: u64,
        /// The local player's packed `api::snapshot::AttackMarks`; 0 is no
        /// observation.
        local_attack_marks: u64,
        side_tab: i32,
        main_modal_id: i32,
        chat_modal_id: i32,
        /// `modals().side` (`-1` none): with `bank_open`, whether
        /// `bank_side` is a posted pack ([`crate::bank::ops::side_observation`]).
        side_modal_id: i32,
        chat_open: bool,
        chat_continue: bool,
        count_dialog_open: bool,
        inv_size: i32,
        bank_open: bool,
        bank_loaded: bool,
        /// The m8aq `inventorySnapshotReady`.
        inv_ready: bool,
        /// The m8aq `bankSideSnapshotReady`.
        bank_side_ready: bool,
        bank_generation: u64,
        bank_snapshot_generation: i64,
        bank_op_result_seq: u64,
        bank_op_result: bool,
        withdraw_x_result_seq: u64,
        withdraw_x_result: bool,
        trade_offer_open: bool,
        trade_confirm_open: bool,
        trade_accept_id: i32,
        trade_decline_id: i32,
        shop_open: bool,
        walk_outcome: WalkOutcome,
        bank_selection: script::native::snapshot_source::BankSelectionInput,
        walk_outcome_cancel_reason: crate::wire::WalkCancelReason,
        /// The posted root of side tab 0, or `-1` when a posted side-tab
        /// table has no row for it.
        combat_tab_root: i32,
        /// Whether a posted bank-stand table has any `booth` stand.
        has_booth_stands: bool,
        stats: Skills,
    }
    rows {
        combat_styles: Vec<ButtonRow>,
        spell_buttons: Vec<ButtonRow>,
        nearest_booth: NearestBooth,
        trade_partner: String,
        /// The local player's name as posted (frozen `localPlayerName()`).
        my_name: String,
        inv: Vec<ItemRow>,
        equipment: Vec<ItemRow>,
        bank: Vec<ItemRow>,
        bank_side: Vec<ItemRow>,
        trade_mine: Vec<ItemRow>,
        trade_theirs: Vec<ItemRow>,
        trade_side: Vec<ItemRow>,
        shop_stock: Vec<ItemRow>,
        /// `None` inside the page: the host posted the shop player pack as
        /// not decoded this rebuild.
        shop_player: Option<Vec<ItemRow>>,
        /// `None` inside the page: the skill-multi panel was not decoded.
        main_make: Option<Vec<ItemRow>>,
        /// Combat-classification inputs retained from the existing snapshot post.
        projectiles: Vec<ProjectileRow>,
        varps: Vec<VarpRow>,
        chat_text: Text,
        chat_options: Vec<String>,
        chat_option_ids: Vec<i32>,
        chat_lines: Vec<ChatLine>,
        make_products: Vec<MakeProduct>,
        bank_approaches: Vec<BankApproach>,
        /// Null tab vs a present (possibly empty) journal list.
        quest_statuses: QuestTab,
        main_modal_texts: ModalTexts,
        widgets: Vec<WidgetRow>,
        collision: CollisionQuery,
        reach: Reach,
        puzzle_board: PuzzlePage,
        walk_missing_carry: Vec<CarryRow>,
        api_progress: ProgressPage,
        /// The latest measured row. Native machines read it from
        /// `since_login().door_crossing()` and match the request id.
        door_crossing: DoorCrossingRow,
    }
    shared {
        npcs: EntityRow => shared_npcs,
        locs: SceneRow => shared_locs,
        ground: SceneRow => shared_ground,
        players: PlayerRow => shared_players,
    }
}

/// A read view over the scene: the pages posted after `after`.
#[derive(Clone, Copy)]
pub struct Lens<'a> {
    scene: &'a Scene,
    after: u64,
}

impl<'a> Lens<'a> {
    fn get<T>(&self, slot: &'a Slot<T>) -> Option<&'a T> {
        slot.as_ref()
            .filter(|page| page.seq > self.after)
            .map(|page| &page.value)
    }

    fn stamp<T>(&self, slot: &'a Slot<T>) -> Option<Stamp> {
        slot.as_ref()
            .filter(|page| page.seq > self.after)
            .map(|page| Stamp {
                epoch: self.scene.epoch,
                post: page.seq,
            })
    }

    /// The stamp of the posted reach table.
    pub fn reach_stamp(&self) -> Option<Stamp> {
        self.stamp(&self.scene.reach)
    }

    /// The stamp of the posted collision table.
    pub fn collision_stamp(&self) -> Option<Stamp> {
        self.stamp(&self.scene.collision)
    }
    /// The latest host walk outcome's ordering sequence.
    pub fn walk_outcome_seq(&self) -> Option<u64> {
        self.walk_outcome().map(|outcome| outcome.seq)
    }

    /// The posted value of varp `index`, or `None` when the varp table or
    /// that row is absent.
    pub(crate) fn varp_value(&self, index: i32) -> Option<i32> {
        self.varps()?
            .iter()
            .find(|row| row.index == index)
            .map(|row| row.value)
    }
}

impl Lens<'_> {
    /// The occupied backpack slots: rows with a non-empty name.
    pub(crate) fn inv_used(&self) -> usize {
        self.inv().map_or(0, |rows| occupied_slots(rows))
    }
}

fn occupied_slots(rows: &[ItemRow]) -> usize {
    rows.iter().filter(|row| is_occupied(row)).count()
}

fn is_occupied(row: &ItemRow) -> bool {
    row.name.as_deref().is_some_and(|name| !name.is_empty())
}

/// One post being written: every page set through it carries this post.
pub(crate) struct Post<'a> {
    scene: &'a mut Scene,
    seq: u64,
}

impl Post<'_> {
    /// `ingame`, with the logout mark a `false` post sets.
    pub(crate) fn session(&mut self, ingame: bool) -> &mut Self {
        if !ingame {
            self.scene.logout_seq = self.seq;
        }
        self.ingame(ingame)
    }
}

/// An owned copy of an op list, for observation types that keep `String`s.
pub fn strings(ops: &[Text]) -> Vec<String> {
    ops.iter().map(|op| op.to_string()).collect()
}

/// An op list from owned strings (test seams that write the scene).
pub fn ops_of(items: &[String]) -> Ops {
    items.iter().map(|item| Text::from(item.as_str())).collect()
}

/// Per-scene string interner for row names and op lists.
#[derive(Default)]
struct Interner {
    texts: HashSet<Text>,
    lists: HashMap<u64, Vec<Ops>>,
    lists_len: usize,
    empty: Ops,
    hasher: RandomState,
}

impl Interner {
    fn text(&mut self, s: &str) -> Text {
        if let Some(text) = self.texts.get(s) {
            return Rc::clone(text);
        }
        self.make_room();
        let text: Text = Rc::from(s);
        self.texts.insert(Rc::clone(&text));
        text
    }

    fn ops<'a>(&mut self, items: StringVector<'a>) -> Ops {
        let Some(items) = items else {
            return Rc::clone(&self.empty);
        };
        if items.is_empty() {
            return Rc::clone(&self.empty);
        }
        let mut hasher = self.hasher.build_hasher();
        items.len().hash(&mut hasher);
        for item in items.iter() {
            item.hash(&mut hasher);
        }
        let key = hasher.finish();
        let same = |list: &&Ops| same_list(list, &items);
        if let Some(list) = self
            .lists
            .get(&key)
            .and_then(|bucket| bucket.iter().find(same))
        {
            return Rc::clone(list);
        }
        let list: Ops = items.iter().map(|item| self.text(item)).collect();
        self.make_room();
        self.lists.entry(key).or_default().push(Rc::clone(&list));
        self.lists_len += 1;
        list
    }

    fn make_room(&mut self) {
        if self.texts.len() + self.lists_len >= INTERN_CAP {
            self.texts.clear();
            self.lists.clear();
            self.lists_len = 0;
        }
    }
}

/// Whether an interned op list holds exactly the posted strings, in order.
fn same_list(list: &Ops, items: &Vector<'_, ForwardsUOffset<&str>>) -> bool {
    list.len() == items.len()
        && list
            .iter()
            .zip(items.iter())
            .all(|(interned, item)| &**interned == item)
}
