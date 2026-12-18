//! Economy pages borrowed from the isolate. Missing pages differ from
//! posted empty pages. Scans stop on [`ControlFlow::Break`].

use crate::hunt::scene::ItemRef;
use crate::scene::observed::ItemRow;
pub use script::pair::partner::PlayerRef;
use std::ops::ControlFlow;

pub use script::production::menu::MakeButton;
pub type Menu<'a> = script::production::menu::Menu<
    'a,
    crate::scene::observed::ItemRow,
    crate::scene::observed::MakeProduct,
>;

pub use script::production::fire::ReachRef;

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

    fn shop_stock(&self) -> Option<&[ItemRow]>;
    fn shop_player(&self) -> Option<&[ItemRow]>;
    fn pack(&self) -> Option<&[ItemRow]>;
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
pub trait Pages:
    crate::hunt::scene::Pages + TradePages + script::duel_arena::handshake::View
{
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
}

/// The posted scene the economy families read: its epochs and two page
/// sets. A logout forgets the session: [`Scene::since_login`] holds only
/// pages posted since the login, [`Scene::latest`] keeps every posted page.
pub trait Scene {
    fn menu(&self) -> Menu<'_>;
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
