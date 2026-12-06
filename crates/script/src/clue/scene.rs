//! The posted-page lens a clue pass reads (ADR 0009, ADR 0016 item 5).
//!
//! The clue policy owns what it reads: which page, which row fields and
//! which default each observation fills. This module names that surface:
//! the [`Pages`] lens over one call's posted pages — the pack, the worn
//! rows, the npc, loc and ground pages, the chat options, the shop stock,
//! the puzzle board, the nearest booth — plus the small pure helpers that
//! classify a selected row or pick a posted row out of a scan. The two
//! hosts install one implementation each: the compatibility isolate lends
//! its echo pages and its observed scene
//! (`crates/script-js/src/compat/clue_host.rs`), and the native Sherlock
//! card lends its observed frame (`crate::clue::sherlock`). Nothing here
//! knows a host type.
//!
//! The row pages are borrowed, never copied: every scalar getter is the
//! page's own value (`None` when the page was never posted, without a
//! default filled in), the `has_*` predicates answer in O(1) whether the
//! page was posted, and the `for_each_*` scans hand out [`NpcRef`],
//! [`LocRef`], [`GroundRef`], [`ItemRef`], [`StockRef`] and [`BoothRef`]
//! views whose strings point into the page that carries them, so a scan
//! allocates nothing and [`ControlFlow::Break`] from the callback cuts it
//! short. A posted empty page and an unposted page scan the same (nothing),
//! so a reader that must tell them apart checks the `has_*` predicate
//! first. The two small owned buffers that remain — the held `(id, count)`
//! pairs and the puzzle pieces — are the ones the landed
//! `api::clue_logic` and `api::clue_puzzle` oracles take, and each is
//! converted at most once per pass, straight from borrowed views.

use super::*;
use std::ops::ControlFlow;

mod pick;
pub(super) use pick::*;

/// One packed-coord square: `SQUARE` tiles per map square on both axes.
/// Same packed contract as the landed `nav_planner::canlight::unpack_packed_coord`,
/// kept local so this hot path stays a const and needs no nav lookup.
pub(super) const SQUARE: i32 = 64;

/// Planes `0..=3`.
pub(super) const LEVELS: i32 = 4;

/// A world tile: the same three fields the posted `here` fact and every
/// posted scene row carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    pub x: i32,
    pub z: i32,
    pub level: i32,
}

/// Chebyshev distance, widened: `max(|dx|, |dz|)` over the whole `i32` range
/// so a decoded tile and a posted tile can never overflow the subtraction.
/// Callers compare levels first, because a level mismatch is not a distance.
pub(super) fn chebyshev(a: Tile, b: Tile) -> i64 {
    let dx = (i64::from(a.x) - i64::from(b.x)).abs();
    let dz = (i64::from(a.z) - i64::from(b.z)).abs();
    dx.max(dz)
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

/// A selected `trail_coord` token → the tile it packs.
///
/// The landed `nav_planner::canlight::unpack_packed_coord` contract, copied: five
/// `_`-separated integers `level_mapX_mapZ_localX_localZ`, level in `0..=3`,
/// both locals in `0..64`, and `x = mapX * 64 + localX` (`z` likewise). A
/// missing or extra part, a non-integer, an out-of-range level or local, and
/// a map that overflows the packed widening are all **not** a tile: the row
/// idles rather than walking to an invented coordinate.
pub(super) fn decode_trail_coord(token: &str) -> Option<Tile> {
    let mut parts = token.split('_');
    let mut next = || parts.next()?.parse::<i32>().ok();
    let level = next()?;
    let map_x = next()?;
    let map_z = next()?;
    let local_x = next()?;
    let local_z = next()?;
    if parts.next().is_some() {
        return None;
    }
    if !(0..LEVELS).contains(&level)
        || !(0..SQUARE).contains(&local_x)
        || !(0..SQUARE).contains(&local_z)
    {
        return None;
    }
    Some(Tile {
        x: map_x.checked_mul(SQUARE)?.checked_add(local_x)?,
        z: map_z.checked_mul(SQUARE)?.checked_add(local_z)?,
        level,
    })
}

/// The row's own first `trail_coord` as a world tile: the clue engine's
/// destination fact for every row kind (search, dig and guarded dig alike).
pub fn trail_coord_tile(row: &TrailMembershipRow) -> Option<api::WorldTile> {
    let param = row.params.iter().find(|param| param.key == "trail_coord")?;
    let tile = decode_trail_coord(&param.value)?;
    Some(api::WorldTile {
        x: tile.x,
        z: tile.z,
        level: tile.level,
    })
}

/// The identified row's selected search membership: a selected
/// `trail_loc=^true` param **and** a decodable selected `trail_coord` on the
/// same row, in file order for the coord.
///
/// The pin is the membership; the coord alone is not. A coord-only row — the
/// easy maps, the frozen `keyFrom` riddles that carry only `trail_desc`, and
/// the bounded packed 3554 clue — is not a search step: the coord-bearing
/// ones are the sibling dig classify's, and a row the dig classify leaves out
/// idles. A pin with no coord, or an off-contract one, is the same idle:
/// nothing is invented.
pub(super) fn search_tile(row: &TrailMembershipRow) -> Option<Tile> {
    let mut located = false;
    let mut coord = None;
    for param in &row.params {
        if param.key == "trail_loc" && param.value == "^true" {
            located = true;
        } else if param.key == "trail_coord" && coord.is_none() {
            coord = Some(param.value.as_str());
        }
    }
    if !located {
        return None;
    }
    decode_trail_coord(coord?)
}

/// The one selected `access` value that is not playable here: the packed 3554
/// clue's own bound. Every other access, and a row that was posted with none
/// at all, is outside this machine's refusals.
pub(super) const CONSTRAINED: &str = "constrained";

/// The identified row's unguarded-dig membership: a decodable selected
/// `trail_coord` **and** no selected `trail_loc` **and** no selected
/// `trail_guardian` **and** an `access` that is not `"constrained"`.
///
/// The sibling of `search_tile`, not a fold into it: the loc pin is the search
/// membership and this is the selected-param classify that holds without
/// copying the frozen `type`. It reads no `trail_sextant` — that param stays
/// the guarded sibling's own pin — so the membership is the twenty medium
/// sextant rows and every coord-bearing row beside them: the map rows like
/// `2713`, the vague `3510` and the hard riddle-with-coord rows. Forty rows on
/// both pins, and the `trail_casket` param is never part of the classify. The
/// Sextant/Watch/Chart trio is never required, never waited for and never
/// acquired. A guarded row stays out: its first Dig is a spawn, and that row
/// belongs to the guarded encounter rather than this arm. The packed
/// constrained 3554 clue stays out with the desc-only rows that carry no coord
/// and the paramless 2722: identified, then idle rather than an invented
/// coordinate.
pub(super) fn dig_tile(row: &TrailMembershipRow) -> Option<Tile> {
    if row.access.as_deref() == Some(CONSTRAINED) {
        return None;
    }
    let mut located = false;
    let mut guarded = false;
    let mut coord = None;
    for param in &row.params {
        match param.key.as_str() {
            "trail_loc" => located = true,
            "trail_guardian" => guarded = true,
            "trail_coord" if coord.is_none() => coord = Some(param.value.as_str()),
            _ => {}
        }
    }
    if located || guarded {
        return None;
    }
    decode_trail_coord(coord?)
}

/// The identified row's guarded-dig membership: a decodable selected
/// `trail_coord` **and** no selected `trail_loc` **and** `trail_sextant=yes`
/// **and** a selected `trail_guardian` **and** an `access` that is not
/// `"constrained"`.
///
/// The sibling of `dig_tile`, not a fold into it: the guardian param is what
/// makes the first Dig a spawn, so the unguarded arm must never reach this
/// encounter and this arm must never Dig a row without one. The param value is
/// the family alias the thirty hard sextant rows carry; the wizard name it
/// stands for lives in `guardian_names` alone and is only ever a posted-name
/// filter, never a row field.
pub(super) fn guarded_tile(row: &TrailMembershipRow) -> Option<Tile> {
    if row.access.as_deref() == Some(CONSTRAINED) {
        return None;
    }
    let mut sextant = false;
    let mut located = false;
    let mut guarded = false;
    let mut coord = None;
    for param in &row.params {
        match param.key.as_str() {
            "trail_loc" => located = true,
            "trail_sextant" if param.value == "yes" => sextant = true,
            "trail_guardian" => guarded = true,
            "trail_coord" if coord.is_none() => coord = Some(param.value.as_str()),
            _ => {}
        }
    }
    if located || !sextant || !guarded {
        return None;
    }
    decode_trail_coord(coord?)
}

/// The cap-documented wizard names the row's own `trail_guardian` family alias
/// stands for: `trail_hard` is the Zamorak Wizard and `trail_hard2` the
/// Saradomin Wizard.
///
/// The alias is a family and not an npc debugname, so this list is only ever
/// compared against a posted npc page **after** the first Dig. It is never
/// written onto the row, never used to invent a scene entity, and an unpinned
/// family has no list at all — the encounter then waits rather than Attacking
/// the nearest anything.
pub(super) fn guardian_names(row: &TrailMembershipRow) -> &'static [&'static str] {
    let alias = row
        .params
        .iter()
        .find(|param| param.key == "trail_guardian")
        .map(|param| param.value.as_str());
    match alias {
        Some("trail_hard") => &["Zamorak Wizard"],
        Some("trail_hard2") => &["Saradomin Wizard"],
        _ => &[],
    }
}

/// One posted action list, borrowed from the page that carries it: the
/// isolate's interned labels, a native snapshot's action slots, or a
/// compatibility echo's JSON array. Scanning allocates nothing.
#[derive(Clone, Copy, Debug)]
pub enum Actions<'a> {
    /// The isolate's interned action labels.
    Interned(&'a [std::rc::Rc<str>]),
    /// A native snapshot's action slots (`None` is an empty slot).
    Slots(&'a [Option<String>]),
    /// A compatibility echo's posted JSON labels.
    Posted(&'a [Value]),
    /// No posted actions at all.
    None,
}

impl<'a> Actions<'a> {
    /// Scan the posted labels in order; [`ControlFlow::Break`] cuts the scan
    /// short.
    pub fn for_each(&self, f: &mut dyn FnMut(&'a str) -> ControlFlow<()>) {
        match self {
            Self::Interned(labels) => {
                for label in labels.iter() {
                    if f(label).is_break() {
                        break;
                    }
                }
            }
            Self::Slots(slots) => {
                for text in slots.iter().flatten() {
                    if f(text).is_break() {
                        break;
                    }
                }
            }
            Self::Posted(labels) => {
                for label in labels.iter() {
                    if let Some(text) = label.as_str() {
                        if f(text).is_break() {
                            break;
                        }
                    }
                }
            }
            Self::None => {}
        }
    }

    /// Whether some posted label is `wanted`, ignoring ASCII case.
    pub fn has(&self, wanted: &str) -> bool {
        let mut found = false;
        self.for_each(&mut |text| {
            found = text.eq_ignore_ascii_case(wanted);
            if found {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        found
    }

    /// The landed `talk_op` over this row's posted actions: the first posted
    /// action whose first four bytes are `talk`, ignoring ASCII case, emitted
    /// as that posted string. A row that posted no talk action is not a row
    /// this arm dispatches at, and the action is never canonicalized — the
    /// host receives the page's own `Talk-to` or `Talk`.
    pub fn talk(&self) -> Option<&'a str> {
        let mut found = None;
        self.for_each(&mut |text| {
            if is_talk_action(text) {
                found = Some(text);
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        found
    }
}

/// One posted npc row, borrowed from the page that carries it: the posted
/// scene index the host matches, the posted identity and display name the
/// verb carries, the posted action labels, the target facts the frozen
/// `targetsMe` reads, and the network path head a walk would go to.
#[derive(Clone, Copy, Debug)]
pub struct NpcRef<'a> {
    /// The posted scene index; a row that posted none is not a row a verb
    /// can be dispatched at.
    pub index: Option<i32>,
    /// The posted packed npc type (`-1` is a posted untyped row).
    pub id: Option<i32>,
    /// The posted display name, never an alias.
    pub name: Option<&'a str>,
    /// The row's own posted level.
    pub level: Option<i32>,
    /// The network path head, decoded from the row's posted network facts;
    /// missing or incomplete facts never fall back to rendered coordinates.
    pub network: Option<Tile>,
    /// The posted action labels.
    pub actions: Actions<'a>,
    /// The posted target kind (`2` marks a player row).
    pub target_kind: Option<i32>,
    /// The posted target index.
    pub target_index: Option<i32>,
}

impl NpcRef<'_> {
    /// The frozen `targetsMe`: this posted row's own target is the local
    /// player. A page that posted no `self_slot` is never a match — the
    /// machine does not invent the zero slot.
    pub(super) fn targets_me(&self, self_slot: Option<i32>) -> bool {
        self.target_kind == Some(PLAYER_KIND)
            && self_slot.is_some_and(|slot| self.target_index == Some(slot))
    }

    /// The path-head distance the native pickers use. Both the local tile and
    /// the target's network tile must be posted; the page's own level check
    /// and rendered coordinates never supply a coordinate or a fallback.
    pub(super) fn distance(&self, here: Option<Tile>) -> Option<(Tile, i64)> {
        let here = here?;
        let tile = self.network?;
        if self.level != Some(tile.level) || here.level != tile.level {
            return None;
        }
        Some((tile, chebyshev(here, tile)))
    }
}

/// One posted loc row, borrowed from the page that carries it: identity and
/// place, the posted action labels, and — on a native page only — the reach
/// capability's operate verdict for standing and operating here.
#[derive(Clone, Copy, Debug)]
pub struct LocRef<'a> {
    /// The posted loc id the host matches.
    pub id: Option<i32>,
    /// The row's own posted tile; a row that posted none is not a row a verb
    /// can be dispatched at.
    pub tile: Option<Tile>,
    /// The posted action labels.
    pub actions: Actions<'a>,
    /// Native Sherlock's own approach proof for this row, when the page
    /// posted one; absent facts remain unknown.
    pub can_operate_here: Option<bool>,
}

/// One posted ground row, borrowed from the page that carries it: the posted
/// id that tells the row apart, the name the page posted beside it, its own
/// posted tile and its posted action labels.
#[derive(Clone, Copy, Debug)]
pub struct GroundRef<'a> {
    pub id: Option<i32>,
    pub name: Option<&'a str>,
    pub tile: Option<Tile>,
    pub actions: Actions<'a>,
}

/// One posted pack or worn row, borrowed from the page that carries it: the
/// posted id, the posted display name and the posted count. Every field is
/// the page's own; a row that posted none of one is `None`, never a default.
#[derive(Clone, Copy, Debug)]
pub struct ItemRef<'a> {
    pub id: Option<i32>,
    pub name: Option<&'a str>,
    pub count: Option<i32>,
}

/// One posted shop stock row, borrowed from the page that carries it: the
/// short's own id and the posted name, slot and component its click rides.
#[derive(Clone, Copy, Debug)]
pub struct StockRef<'a> {
    pub id: Option<i32>,
    pub name: Option<&'a str>,
    pub slot: Option<i32>,
    pub component: Option<i32>,
}

/// The reach capability's own facts for one posted booth: whether the booth
/// can be operated from here, and the proved stand it would be operated
/// from. Both are the native page's own; a compatibility page posts
/// neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoothApproach {
    pub can_operate: bool,
    pub dest: Option<Tile>,
}

/// The posted nearest Use-quickly booth, borrowed from the page that carries
/// it: its own tile and id, the name and op the page posted beside them, and
/// — on a native page — the reach capability's approach facts.
#[derive(Clone, Copy, Debug)]
pub struct BoothRef<'a> {
    pub x: i32,
    pub z: i32,
    pub level: i32,
    pub id: i32,
    pub name: Option<&'a str>,
    pub action: Option<&'a str>,
    /// Whether the page posted an approach projection at all: a native page
    /// always does, a compatibility echo only when its caller carried one.
    pub approach_present: bool,
    /// The posted approach facts, when the page posted a readable pair.
    pub approach: Option<BoothApproach>,
}

impl BoothRef<'_> {
    /// The booth's own posted tile.
    pub(super) fn tile(&self) -> Tile {
        Tile {
            x: self.x,
            z: self.z,
            level: self.level,
        }
    }
}

/// One posted puzzle board page's own facts: the posted component, size and
/// session generation. The pieces are scanned through
/// [`Pages::for_each_puzzle_piece`] over the same page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoardPage {
    pub component_id: i32,
    pub size: i32,
    /// The posted `puzzle_board_generation`; no click is dispatched without
    /// it.
    pub generation: Option<u64>,
}

/// One call's posted pages. Every scalar getter is the page's own value:
/// `None` when the page was never posted, without a default filled in. Row
/// pages are borrowed, never copied: the `has_*` predicates answer in O(1)
/// whether the page was posted, and the `for_each_*` scans hand out
/// [`NpcRef`], [`LocRef`], [`GroundRef`], [`ItemRef`] and [`StockRef`]
/// views whose strings point into the page that carries them, so a scan
/// makes no row copies; [`ControlFlow::Break`] from the callback cuts the
/// scan short. A posted empty page and an unposted page scan the same
/// (nothing), so a reader that must tell them apart checks the `has_*`
/// predicate first.
pub trait Pages {
    /// The posted player tile. No posted tile is no arrival claim.
    fn here(&self) -> Option<Tile>;
    /// The posted `hold || ours` cooperative interrupt.
    fn hold(&self) -> bool;
    /// The posted inventory slot count. Never invented when unposted.
    fn inv_size(&self) -> Option<i32>;
    /// The posted local player's slot.
    fn self_slot(&self) -> Option<i32>;
    /// The posted main modal root (`-1` closed).
    fn main_modal_id(&self) -> Option<i32>;
    /// The posted chat modal root (`-1` closed).
    fn chat_modal_id(&self) -> Option<i32>;
    /// The posted `chat_continue` slot.
    fn chat_continue(&self) -> Option<bool>;
    /// The posted `count_dialog_open` slot.
    fn count_dialog_open(&self) -> Option<bool>;
    /// The posted bank interface. Only a posted `true` is an open one.
    fn bank_open(&self) -> Option<bool>;
    /// The posted shop interface. Only a posted `true` is an open one.
    fn shop_open(&self) -> Option<bool>;
    /// A posted zero-effective-hitpoints stat freezes clue work but is not
    /// itself evidence of death. Missing stats are not zero.
    fn hitpoints_zero(&self) -> bool;
    /// The posted nearest Use-quickly booth.
    fn nearest_booth(&self) -> Option<BoothRef<'_>>;
    /// The posted puzzle board page.
    fn puzzle_board(&self) -> Option<BoardPage>;

    /// Whether the npc page was posted.
    fn has_npcs(&self) -> bool;
    /// Whether the chat option page was posted.
    fn has_chat_options(&self) -> bool;

    /// Scan the posted held `(id, count)` pairs in posted order.
    fn for_each_held(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>);
    /// Scan the posted npc rows in posted order.
    fn for_each_npc<'a>(&'a self, f: &mut dyn FnMut(NpcRef<'a>) -> ControlFlow<()>);
    /// Scan the posted loc rows in posted order.
    fn for_each_loc<'a>(&'a self, f: &mut dyn FnMut(LocRef<'a>) -> ControlFlow<()>);
    /// Scan the posted ground rows in posted order.
    fn for_each_ground<'a>(&'a self, f: &mut dyn FnMut(GroundRef<'a>) -> ControlFlow<()>);
    /// Scan the posted pack rows in posted order.
    fn for_each_inv<'a>(&'a self, f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>);
    /// Scan the posted worn rows in posted order.
    fn for_each_worn<'a>(&'a self, f: &mut dyn FnMut(ItemRef<'a>) -> ControlFlow<()>);
    /// Scan the posted chat options in posted order, each with its own
    /// posted 1-based slot.
    fn for_each_chat_option<'a>(
        &'a self,
        f: &mut dyn FnMut(Option<i32>, &'a str) -> ControlFlow<()>,
    );
    /// Scan the posted shop stock rows in posted order.
    fn for_each_shop_stock<'a>(&'a self, f: &mut dyn FnMut(StockRef<'a>) -> ControlFlow<()>);
    /// Scan the posted walk missing-carry rows in posted order.
    fn for_each_missing_carry(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>);
    /// Scan the posted puzzle board pieces in posted order.
    fn for_each_puzzle_piece(&self, f: &mut dyn FnMut(i32, i32) -> ControlFlow<()>);

    /// The shared chat-death scan over this caller's own chat ring, through
    /// the shared latch core. Only the compatibility isolate has a chat
    /// ring here; a native caller supplies its own typed death authority
    /// and never runs this scan.
    fn observe_chat_death(&self, latch: &mut crate::native::death::DeathLatch) -> bool;
}

/// What this call's posted `here` says about the decoded tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Arrival {
    /// No posted `here`: no arrival claim to make and no walk to measure.
    Unknown,
    /// Posted, and not this tile's level or not within `ARRIVE_RADIUS` of it.
    Walking,
    /// Posted on the tile's level and within `ARRIVE_RADIUS` of it.
    Arrived,
}

/// The landed arrival read over this call's posted `here`: the same level and
/// Chebyshev `ARRIVE_RADIUS` the search walk uses, so the guarded and unguarded
/// Dig arrive exactly the way their sibling search row does.
pub(super) fn arrival(tile: Tile, pages: &dyn Pages) -> Arrival {
    let Some(here) = pages.here() else {
        return Arrival::Unknown;
    };
    if here.level == tile.level && chebyshev(here, tile) <= i64::from(ARRIVE_RADIUS) {
        Arrival::Arrived
    } else {
        Arrival::Walking
    }
}

/// The held page's `(id, count)` pairs in posted order — the one small owned
/// buffer the landed `api::clue_logic::identify_step` oracle takes, converted
/// at most once per pass straight from the borrowed scan.
pub(super) fn held_pairs(pages: &dyn Pages) -> Vec<(i32, i32)> {
    let mut held = Vec::new();
    pages.for_each_held(&mut |id, count| {
        held.push((id, count));
        ControlFlow::Continue(())
    });
    held
}

/// The landed identify over the held page and the selected family. The
/// family token and `none-held` are the helper's own; only the missing pin
/// is named here.
pub(super) fn identify<'a>(
    selected: Option<&'a SelectedGameData>,
    pages: &dyn Pages,
) -> Result<&'a TrailMembershipRow, &'static str> {
    let Some(data) = selected else {
        return Err(MISSING_SELECTED_DATA);
    };
    let held = held_pairs(pages);
    identify_step(&held, data.trails())
}

/// Whether this call's held page holds `id`: the same `(id, count)` page the
/// identify reads, and only a positive count holds. The box is held by its
/// own id, never by a display name and never by a scan of the page.
pub(super) fn holds(pages: &dyn Pages, id: i32) -> bool {
    let mut found = false;
    pages.for_each_held(&mut |row_id, count| {
        found = row_id == id && count > 0;
        if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

/// The landed `dialog_ready` over this call's posted chat slots: a posted
/// `chat_modal_id` that is not the closed `-1`, or a posted `chat_continue`.
///
/// Only posted facts count. A page that posted neither slot has not said the
/// chat is open, so an unobserved slot is neither an open chat nor a close, and
/// the arm is free to Talk-to.
pub(super) fn dialog_ready(pages: &dyn Pages) -> bool {
    pages.chat_modal_id().is_some_and(|id| id != -1) || pages.chat_continue() == Some(true)
}

/// The posted `count_dialog_open` slot. Only a posted `true` blocks a Talk-to
/// and only a posted `true` is a dialog to answer: an omitted slot is
/// unobserved, not a close, and a posted `false` is a closed dialog.
pub(super) fn count_open(pages: &dyn Pages) -> bool {
    pages.count_dialog_open() == Some(true)
}

/// The posted `chat_continue` slot: only a posted `true` is the frozen continue
/// step this arm may send. An omitted slot is unobserved and a posted `false` is
/// not a continue.
pub(super) fn continue_posted(pages: &dyn Pages) -> bool {
    pages.chat_continue() == Some(true)
}

/// The posted pack page's occupied slots: the rows carrying a positive count.
/// A row with no posted count is not an occupied slot. Widened so the compare
/// against the posted slot count can never wrap.
pub(super) fn occupied(pages: &dyn Pages) -> i64 {
    let mut occupied = 0;
    pages.for_each_inv(&mut |row| {
        if positive_count(row.count) {
            occupied += 1;
        }
        ControlFlow::Continue(())
    });
    occupied
}

/// Whether a posted action's first bytes are the talk prefix, ignoring ASCII case.
fn is_talk_action(text: &str) -> bool {
    text.get(..TALK_PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(TALK_PREFIX))
}
