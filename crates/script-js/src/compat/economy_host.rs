//! The isolate side of [`crate::economy`]: a stepping row's [`Cx`] as the
//! economy cores' [`Host`] (the travel host plus the posted scene, the
//! synchronous callback and the interrupt counter), and the posted scene
//! as their [`Scene`] lens. The shop and trade screens of the lens are
//! [`crate::compat::trade_host`]'s. Nothing here knows a shop, trade,
//! duel, fire, make or dialogue policy.
//!
//! The lens is zero-copy like the hunt lens it extends
//! ([`crate::compat::hunt_host`]): the row scans below borrow the isolate's
//! interned pages and hand the core borrowed row views.

use crate::compat::hunt_host::{HuntSceneLens, ObservedPages};
use crate::economy::scene::{Menu, Pages, PlayerRef, ReachRef, Scene};
use crate::economy::{Ended, Host, Poll};
use crate::machine::{Call, Cx, Reply, Step, Thrown};
use crate::scene::observed::{self, PlayerRow};
use crate::task::{Failure, Tick};
use serde_json::Value;
use std::ops::ControlFlow;

impl Host for Cx<'_> {
    fn scene(&self, read: &mut dyn FnMut(&dyn Scene)) {
        scene_lens(|scene| read(scene));
    }

    fn ask(&mut self, hook: usize, args: &[Value]) -> Result<Value, Ended> {
        Cx::ask(self, hook, args).map_err(|_| Ended)
    }

    fn pending_posts(&self) -> u64 {
        crate::compat::reach::pending_posts()
    }

    fn npc_talkable(&self, npc: &str) -> bool {
        crate::compat::reach_entity::npc_talkable(npc)
    }
}

/// Read the posted scene as the economy [`Scene`] lens, inside or outside
/// a row.
pub(crate) fn scene_lens<R>(read: impl FnOnce(&dyn Scene) -> R) -> R {
    observed::with(|scene| read(&HuntSceneLens::new(scene)))
}

/// Step a core that reads callback replies: a throw of the callback the
/// previous step asked for rejects the row; else the core steps on the
/// settled value (`None` on any other step).
pub(crate) fn replied<T>(
    cx: &mut Cx<'_>,
    step: impl FnOnce(&mut Cx<'_>, Option<Value>) -> Poll<T>,
) -> Step<T> {
    match cx.reply() {
        Some(Reply::Threw(thrown)) => Step::Fail(thrown),
        Some(Reply::Value(value)) => settle(step(cx, Some(value))),
        None => settle(step(cx, None)),
    }
}

/// A core's poll as the row's step.
pub(crate) fn settle<T>(poll: Poll<T>) -> Step<T> {
    match poll {
        Tick::Wait => Step::Wait,
        Tick::Call { hook, args } => Step::Call(Call { hook, args }),
        Tick::Done(value) => Step::Done(value),
        Tick::Fail(Failure::Error(message)) => Step::Fail(Thrown::new(message)),
        Tick::Fail(Failure::NotImplemented(message)) => {
            Step::Fail(Thrown::not_implemented(message))
        }
        Tick::Fail(Failure::Thrown(never)) => match never {},
    }
}

impl Scene for HuntSceneLens<'_> {
    fn menu(&self) -> Menu<'_> {
        let pages = self.scene.since_login();
        Menu {
            ingame: pages.ingame().unwrap_or(false),
            tick: self.scene.tick(),
            login_mark: self.scene.login_mark(),
            main: pages.main_modal_id().unwrap_or(-1),
            chat: pages.chat_modal_id(),
            chat_continue: pages.chat_continue().unwrap_or(false),
            count_open: pages.count_dialog_open().unwrap_or(false),
            options: pages.chat_options().map_or(&[], Vec::as_slice),
            panel: pages.main_make().and_then(Option::as_deref),
            pack: pages.inv().map(Vec::as_slice),
            products: pages.make_products().map_or(&[], Vec::as_slice),
        }
    }

    fn epoch(&self) -> u64 {
        self.scene.epoch()
    }

    fn tick(&self) -> Option<u64> {
        self.scene.tick()
    }

    fn session_tick(&self) -> Option<u64> {
        self.scene.session_tick()
    }

    fn login_mark(&self) -> u64 {
        self.scene.login_mark()
    }

    fn latest(&self) -> &dyn Pages {
        &self.latest
    }

    fn since_login(&self) -> &dyn Pages {
        &self.login
    }
}

/// The core's borrowed view of one interned other-player row.
fn player_ref(row: &PlayerRow) -> PlayerRef<'_> {
    PlayerRef {
        name: row.name_or_empty(),
        level: row.level,
        distance: row.distance,
        in_combat: row.in_combat,
        actions: row.actions.as_ref(),
        target_kind: row.target_kind,
        target_index: row.target_index,
        animation: row.animation,
        network_size: row.network_size,
        network_x: row.network_x,
        network_z: row.network_z,
    }
}

impl Pages for ObservedPages<'_> {
    fn chat_page_fingerprint(&self) -> Option<u64> {
        self.0.chat_page_fingerprint()
    }

    fn in_combat(&self) -> Option<bool> {
        self.0.in_combat()
    }

    fn self_anim(&self) -> Option<i32> {
        self.0.self_anim()
    }

    fn local_attack_marks(&self) -> Option<u64> {
        self.0.local_attack_marks()
    }

    fn firemaking_xp(&self) -> Option<i32> {
        self.0
            .stats()
            .and_then(|skills| skills.firemaking)
            .map(|row| row.xp)
    }

    fn my_name(&self) -> Option<&str> {
        self.0.my_name().map(String::as_str)
    }

    fn reach_bits(&self) -> Option<ReachRef<'_>> {
        self.0.reach().map(|reach| ReachRef {
            available: reach.available,
            base_x: reach.base_x,
            base_z: reach.base_z,
            level: reach.level,
            width: reach.width,
            height: reach.height,
            walkable: &reach.walkable,
            step: &reach.step,
            canlight: &reach.canlight,
        })
    }

    fn has_locs(&self) -> bool {
        self.0.locs().is_some()
    }
}

impl script::duel_arena::handshake::View for ObservedPages<'_> {
    fn for_each_player(&self, f: &mut dyn FnMut(PlayerRef<'_>) -> ControlFlow<()>) {
        for row in self.0.players().into_iter().flatten() {
            if f(player_ref(row)).is_break() {
                break;
            }
        }
    }

    fn widget(&self, id: i32) -> Option<(&str, i32)> {
        self.0
            .widgets()?
            .iter()
            .find(|row| row.component_id == id)
            .map(|row| (&*row.text, row.item_count))
    }
    fn varp(&self, id: i32) -> Option<i32> {
        self.0
            .varps()?
            .iter()
            .find(|row| row.index == id)
            .map(|row| row.value)
    }
}
