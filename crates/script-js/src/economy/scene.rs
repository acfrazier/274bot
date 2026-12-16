//! The posted-scene lens the economy families read: the shared hunt lens
//! ([`crate::hunt::scene::Pages`]) plus the shop, trade, duel, fire and
//! make-menu pages only these families read.
//!
//! The pages are borrowed, never copied, like the hunt lens: the `has_*`
//! predicates answer in O(1) whether a page was posted, and the
//! `for_each_*` scans hand out [`ItemRef`], [`PlayerRef`], [`WidgetRef`]
//! and [`MakeProductRef`] views whose strings and slices point into the
//! isolate's interned rows, so a per-tick read allocates nothing.
//! [`ControlFlow::Break`] from a callback cuts the scan short. The JS
//! isolate implements the lens (`crates/script-js/src/compat/economy_host.rs`);
//! nothing here holds an isolate type.

use crate::hunt::scene::{network_tile, ItemRef, Tile};
use std::ops::ControlFlow;
use std::rc::Rc;

/// One posted other-player row, borrowed from the page: its rendered
/// distance, its path-head facts and its targeting identity.
#[derive(Clone, Copy, Debug)]
pub struct PlayerRef<'a> {
    pub name: &'a str,
    pub level: i32,
    pub distance: i32,
    pub in_combat: bool,
    pub actions: &'a [Rc<str>],
    pub target_kind: i32,
    pub target_index: i32,
    /// The primary animation id, `-1` for none.
    pub animation: i32,
    /// Positive only when the path-head coordinates were posted.
    pub network_size: i32,
    pub network_x: i32,
    pub network_z: i32,
}

impl PlayerRef<'_> {
    /// The posted path head, absent for a row without one.
    pub fn network_tile(&self) -> Option<Tile> {
        network_tile(
            self.network_x,
            self.network_z,
            self.level,
            self.network_size,
        )
    }
}

/// One posted widget row. Inventory components carry their observed row
/// count, including zero; other widgets carry `-1`.
#[derive(Clone, Copy, Debug)]
pub struct WidgetRef<'a> {
    pub component_id: i32,
    pub text: &'a str,
    pub item_count: i32,
}

/// One posted chat Make-menu quantity button (`qty == -1` is Make-X).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MakeButton {
    pub qty: i32,
    pub com_id: i32,
}

/// One posted chat Make-menu product, borrowed from the page.
#[derive(Clone, Copy, Debug)]
pub struct MakeProductRef<'a> {
    pub object_id: i32,
    pub name: &'a str,
    pub buttons: &'a [MakeButton],
}

/// The posted reach bit views the fire planner reads, borrowed from the
/// page: per-tile walkable and canlight bits and the step masks.
#[derive(Clone, Copy, Debug)]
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

/// The shop and trade screens of one page set: the modals, their headers
/// and buttons, and their item rows. Every scalar getter is the page's own
/// value: `None` when the page was never posted.
pub trait TradePages {
    fn shop_open(&self) -> Option<bool>;
    fn trade_offer_open(&self) -> Option<bool>;
    fn trade_confirm_open(&self) -> Option<bool>;
    fn trade_accept_id(&self) -> Option<i32>;
    fn trade_decline_id(&self) -> Option<i32>;
    /// The posted trade partner header.
    fn trade_partner(&self) -> Option<&str>;
    fn count_dialog_open(&self) -> Option<bool>;

    /// Whether the shop stock page was posted.
    fn has_shop_stock(&self) -> bool;
    /// Whether the shop player pack was posted and decoded.
    fn has_shop_player(&self) -> bool;

    /// Scan the posted shop stock rows.
    fn for_each_shop_stock(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
    /// Scan the posted, decoded shop player pack rows.
    fn for_each_shop_player(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
    /// Scan the posted trade side (our pack) rows.
    fn for_each_trade_side(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
    /// Scan the posted rows of our offer.
    fn for_each_trade_mine(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
    /// Scan the posted rows of their offer.
    fn for_each_trade_theirs(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
}

/// One page set of the posted scene as the economy families read it. Every
/// scalar getter is the page's own value: `None` when the page was never
/// posted. The shared pages (here, npcs, locs, pack, chat, varps) come
/// from the hunt lens this trait extends, the shop and trade screens from
/// [`TradePages`].
pub trait Pages: crate::hunt::scene::Pages + TradePages {
    /// The host fingerprint of the current chat-modal page.
    fn chat_page_fingerprint(&self) -> Option<u64>;
    fn in_combat(&self) -> Option<bool>;
    /// The local player's primary animation id (`-1` idle).
    fn self_anim(&self) -> Option<i32>;
    /// The local player's packed `api::snapshot::AttackMarks`.
    fn local_attack_marks(&self) -> Option<u64>;
    /// The posted Firemaking experience.
    fn firemaking_xp(&self) -> Option<i32>;
    /// The local player's name as posted (frozen `localPlayerName()`).
    fn my_name(&self) -> Option<&str>;
    /// The posted reach bit views.
    fn reach_bits(&self) -> Option<ReachRef<'_>>;

    /// Whether the loc page was posted.
    fn has_locs(&self) -> bool;
    /// Whether the main skill-multi (anvil) panel was posted and decoded.
    fn has_main_make(&self) -> bool;

    /// Scan the posted, decoded main skill-multi panel rows.
    fn for_each_main_make(&self, f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>);
    /// Scan the posted other players.
    fn for_each_player(&self, f: &mut dyn FnMut(PlayerRef<'_>) -> ControlFlow<()>);
    /// Scan the posted widget rows.
    fn for_each_widget(&self, f: &mut dyn FnMut(WidgetRef<'_>) -> ControlFlow<()>);
    /// Scan the posted chat Make-menu products.
    fn for_each_make_product(&self, f: &mut dyn FnMut(MakeProductRef<'_>) -> ControlFlow<()>);
}

/// The posted scene the economy families read: its epochs and two page
/// sets. A logout forgets the session: [`Scene::since_login`] holds only
/// pages posted since the login, [`Scene::latest`] keeps every posted page.
pub trait Scene {
    /// The distinct-scene counter (isolate start or `ResetSession`).
    fn epoch(&self) -> u64;
    /// The posted server tick.
    fn tick(&self) -> Option<u64>;
    /// The tick of the session's first post.
    fn session_tick(&self) -> Option<u64>;
    /// The post id of the current login.
    fn login_mark(&self) -> u64;
    /// The plain delta merge over every posted page.
    fn latest(&self) -> &dyn Pages;
    /// Pages posted since the current login.
    fn since_login(&self) -> &dyn Pages;
}
