//! Rust-owned observed shop open/buy/sell/sellAll/close sequencing, the `shop`
//! [`crate::machine`] family.
//!
//! The selected caches own the shop interface identities (`shop_template`
//! 3824 / `shop_template:inv` 3900 for Buy, `shop_template_side` 3822 /
//! `shop_template_side:inv` 3823 for Sell) and their fixed op slots; the
//! compact snapshot seam owns where those containers currently are and what
//! they hold. JavaScript starts one machine per call and awaits the frozen
//! result — the 10/5/1 batching, the packet-per-tick bound, the waits and
//! the held-count settlement policy stay here. `Shop.sell` and `Shop.sellAll`
//! call the optional `pick` hook over same-name shop player rows in order
//! before each batch (for sellAll, each click). A queued click is not
//! a transfer: a batch is only counted once the posted container counts moved.

use crate::machine::{Begin, Call, Cx, Family, Reply, Step};
use crate::scene::observed::{self, ItemRow, Scene, Text};
use api::WorldTile;
use script::interact::InteractReq;
use script::reach_rules::flood;
use script::shop_open::{self, Decision, Facts, Keeper, OpenCore, Session};
use script::travel::walk::{Resilient, HOP_ATTEMPTS};
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Frozen `Shop.close`: wait for `!isOpen` this long.
pub const CLOSE_WAIT_MS: u64 = 3_000;
/// Held-count settlement window before a batch counts as stalled.
pub const SETTLE_MS: u64 = 3_000;
/// Frozen batch bound: at most this many user-event packets in one tick.
pub const MAX_PACKETS_PER_TICK: usize = 5;
/// Frozen `src/bot/api/shop/Shop.ts:151-176,203-205`: sale attempts stop
/// after 40 clicks even if the shop keeps accepting stock.
const SELL_ALL_CLICKS: usize = 40;

thread_local! {
    static GAME_DATA: RefCell<Option<Arc<api::game_data::SelectedGameData>>> =
        const { RefCell::new(None) };
    /// `(scene_epoch, tick)` of the latest `OpNpc` Trade emitted by `Shop.open`.
    /// Every `OpNpc` closes the active modal on the server (`OpNpcHandler.ts:47`
    /// -> `Player.ts:970-973` `clearPendingAction` -> `closeModal`), so
    /// `Shop.open` must not settle and `Shop.buy` must not emit `ShopButton`
    /// (`InvButtonHandler.ts:23-25`) on a tick that already emitted `OpNpc`.
    static LAST_TRADE_TICK: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

fn trade_emitted_on(epoch: u64, tick: u64) -> bool {
    tick != 0 && LAST_TRADE_TICK.with(|cell| cell.get() == Some((epoch, tick)))
}

/// Debug-only `Shop.open` / batch timeline with game ticks, so a live receipt
/// shows the Trade, its deadline, the open settle and the first button.
fn trace(event: &str, tick: Option<u64>, detail: std::fmt::Arguments<'_>) {
    if !api::hostlog::debug_enabled() {
        return;
    }
    api::host_log!(
        api::hostlog::Category::ScriptTrace,
        api::hostlog::Level::Debug,
        "shop {event} tick={tick:?} {detail}"
    );
}

/// Bound of the nav walk to an unreachable keeper: the frozen
/// `walkResilient` baked timeout and hop attempts the other approach walks
/// use ([`script::travel::walk::BAKED_TIMEOUT_MS`], [`script::travel::walk::HOP_ATTEMPTS`]).
const KEEPER_WALK_MS: u64 = script::travel::walk::BAKED_TIMEOUT_MS;

/// One posted container row (stock, shop player pack or backpack).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    name: Text,
    id: i32,
    slot: i32,
    component: i32,
    count: i32,
}

fn rows_of(rows: &[ItemRow]) -> Vec<Row> {
    rows.iter()
        .map(|row| Row {
            name: row.name.clone().unwrap_or_default(),
            id: row.id,
            slot: row.slot_or_unset(),
            component: row.component_or_unset(),
            count: row.count,
        })
        .collect()
}

/// The posted facts this module decides from, read from the isolate scene.
struct NativeObservation {
    /// The posted game tick, `None` on the logout post.
    tick: Option<u64>,
    /// The session these facts belong to.
    session: Session,
    /// Highest chat line seq this login session (the Trade's mark).
    chat_seq: i32,
    /// Highest seq of an "I can't reach that!" line this login session.
    cant_reach_seq: i32,
    ingame: bool,
    shop_open: bool,
    has_stock: bool,
    stock: Vec<Row>,
    /// `None` = the shop player pack was not decoded by the last rebuild.
    player: Option<Vec<Row>>,
    inv: Vec<Row>,
    /// The keeper name `Shop.open` asked for (empty for other calls).
    keeper: String,
}

impl NativeObservation {
    /// A logout forgets the session: only pages posted since login count.
    fn from_scene(scene: &Scene, keeper: &str) -> Self {
        let session = scene.since_login();
        let lines = session.chat_lines().map_or(&[][..], Vec::as_slice);
        let seq_of = |cant_reach: bool| {
            lines
                .iter()
                .filter(|line| !cant_reach || shop_open::is_cant_reach(&line.text))
                .map(|line| line.seq)
                .max()
                .unwrap_or(0)
        };
        Self {
            tick: scene.session_tick(),
            session: Session::new(scene.epoch(), scene.login_mark()),
            chat_seq: seq_of(false),
            cant_reach_seq: seq_of(true),
            ingame: session.ingame().unwrap_or(false),
            shop_open: session.shop_open().unwrap_or(false),
            has_stock: session.shop_stock().is_some(),
            stock: session
                .shop_stock()
                .map(|rows| rows_of(rows))
                .unwrap_or_default(),
            player: session
                .shop_player()
                .and_then(Option::as_ref)
                .map(|rows| rows_of(rows)),
            inv: session.inv().map(|rows| rows_of(rows)).unwrap_or_default(),
            keeper: keeper.to_string(),
        }
    }

    fn probe(&self) -> Probe<'_> {
        Probe {
            tick: self.tick,
            session: self.session,
            chat_seq: self.chat_seq,
            cant_reach_seq: self.cant_reach_seq,
            ingame: self.ingame,
            shop_open: self.shop_open,
            has_stock: self.has_stock,
            stock: &self.stock,
            player: self.player.as_deref(),
            inv: &self.inv,
            keeper: KeeperFact::Scene(&self.keeper),
        }
    }
}

/// The keeper `Shop.open` decides from. The live lookup runs only when a
/// decision needs it (a Trade or a walk), not on every waiting tick.
#[derive(Clone, Copy)]
enum KeeperFact<'a> {
    /// Look the named keeper up in the live scene.
    Scene(&'a str),
}

impl KeeperFact<'_> {
    fn resolve(self) -> Option<Keeper> {
        match self {
            Self::Scene(name) => observed::with(|scene| {
                let session = scene.since_login();
                let here = session.here().map(|t| WorldTile {
                    x: t.x,
                    z: t.z,
                    level: t.level,
                });
                let rows = session.npcs().map_or(&[][..], Vec::as_slice);
                crate::materialize::reach_query::with_view(|view| {
                    let live = here.and_then(|here| {
                        flood::live(Some(view), Some(here)).map(|view| (view, here))
                    });
                    choose_keeper(rows, name, live)
                })
            }),
        }
    }
}

/// The posted NPC rows named `name`, offered to the shared chooser
/// ([`shop_open::choose_keeper`]). Frozen `Shop.open` presses the `Trade`
/// op. The footprint is the network tile and size, the tile the client's
/// `tryMove` routes to (`client.rs:3988-3998`).
fn choose_keeper(
    rows: &[observed::EntityRow],
    name: &str,
    view: Option<(&api::query::ReachQueryView, WorldTile)>,
) -> Option<Keeper> {
    let (here, live) = match view {
        Some((view, here)) => (
            observed::Tile {
                x: here.x,
                z: here.z,
                level: here.level,
            },
            Some((view, here)),
        ),
        None => (observed::with(|scene| scene.since_login().here())?, None),
    };
    let name = name.trim();
    let candidates = rows
        .iter()
        .filter(|row| {
            row.name
                .as_deref()
                .is_some_and(|n| n.trim().eq_ignore_ascii_case(name))
        })
        .filter_map(|row| {
            let tile = row.network_tile()?;
            Some(shop_open::Candidate::new(
                row.name.as_deref().unwrap_or_default(),
                row.actions
                    .iter()
                    .find(|op| op.eq_ignore_ascii_case("trade"))
                    .map(|op| &**op),
                row.index,
                WorldTile {
                    x: tile.x,
                    z: tile.z,
                    level: tile.level,
                },
                row.size,
                observed::network_distance(here, tile),
            ))
        });
    shop_open::choose_keeper(candidates, live)
}

/// What the caller asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Open,
    Buy,
    Sell,
    SellAll,
    Close,
}

impl Kind {
    /// The frozen settle value: `open` a boolean, transfers the observed
    /// count, `close` void.
    fn value(self, result: bool, quantity: i32) -> Value {
        match self {
            Self::Open => json!(result),
            Self::Close => Value::Null,
            Self::Buy | Self::Sell | Self::SellAll => json!(quantity),
        }
    }
}

/// Transfer phase of the current operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Waiting for the posted open/close boundary.
    WaitBoundary,
    /// Calling `pick` on each same-name candidate in order.
    Pick,
    /// A batch of Buy/Sell ops is outstanding.
    WaitBatch,
    /// Waiting for a later server cycle before dispatching the next batch.
    ReadyBatch,
    /// Await posted stock after a zero buy, or wait only for the shop to
    /// close when stock was already present.
    WaitRestock { watch_stock: bool, deadline: u64 },
}

/// The caller's `Shop.sell` `pick` hook.
const PICK: usize = 0;

#[derive(Deserialize)]
pub(crate) struct ShopArgs {
    kind: Kind,
    #[serde(default)]
    name: String,
    /// A positive count or `"all"`; anything else is an invalid request.
    #[serde(default)]
    qty: Value,
    #[serde(default)]
    max_ticks: Option<f64>,
}

/// One frozen `Shop.open`/`buy`/`sell`/`sellAll`/`close` call.
pub(crate) struct Shop {
    phase: Phase,
    kind: Kind,
    /// The selected row's name (Shop.open: the keeper's posted name).
    name: String,
    /// Requested amount (`Buy`/`Sell`/`SellAll`; 0 for open/close).
    requested: i32,
    /// `qty: "all"` or `SellAll` under `pick`: resolve after choosing a row.
    all: bool,
    /// `Shop.sell` or `Shop.sellAll` was given a `pick`.
    pick: bool,
    /// Number of SellAll button clicks emitted so far (not transferred items).
    clicks: usize,
    /// Same-name shop player rows `pick` has not answered yet, in order.
    candidates: Vec<Row>,
    /// Amount observed to have moved so far.
    transferred: i32,
    /// Largest observed amount moved by the outstanding batch.
    batch_delta: i32,
    /// The observed held count when the outstanding batch was sent.
    batch_baseline: i32,
    /// The remaining one-shot restock wait, if the caller requested it.
    restock_ticks: Option<u64>,
    /// Last observed game tick in which this row emitted a shop batch.
    last_dispatch_tick: Option<u64>,
    /// The observed held count now (kept for the next batch baseline).
    held_now: i32,
    /// `Shop.open`'s shared core state.
    open: OpenCore,
    /// The nav walk to an unreachable keeper, while one is out.
    walk: Option<Box<Resilient>>,
}

impl Family for Shop {
    const NAME: &'static str = "shop";
    /// A new shop call replaces the one in flight.
    const EXCLUSIVE: bool = true;
    const SNAPSHOT_SENSITIVE: bool = true;
    const CALLBACKS: &'static [&'static str] = &["pick"];
    /// `pick` runs in the caller's tick, like the frozen `find(pick)`.
    const KICK_ON_START: bool = true;
    /// Frozen `matches.find(pick)` does not await: a promise is truthy.
    const SYNC_HOOKS: &'static [usize] = &[PICK];
    type Args = ShopArgs;
    type Output = Value;

    fn begin(args: ShopArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let kind = args.kind;
        let name = args.name.trim().to_string();
        let obs = observed::with(|scene| NativeObservation::from_scene(scene, &name));
        let probe = obs.probe();
        // Not in game: nothing is sent and the call settles empty.
        let refused = Begin::Done(kind.value(false, 0));
        if !probe.ingame {
            return refused;
        }
        let mut shop = Self::new(kind);
        if kind == Kind::Buy {
            shop.restock_ticks = args.max_ticks.map(|ticks| ticks.floor().max(0.0) as u64);
        }
        match kind {
            Kind::Open => {
                // The frozen `Shop.open` returns false when no posted NPC
                // offers that name with a Trade op: that is an absent world
                // object, not a missing host capability.
                let Some(keeper) = probe.keeper.resolve() else {
                    return refused;
                };
                shop.name = keeper.into_name();
                shop.phase = Phase::WaitBoundary;
                let facts = probe.facts();
                if probe.shop_open {
                    // The modal and its stock container can be published on
                    // adjacent snapshots. Keep this one await open until the
                    // page is usable so an immediate Shop.buy cannot observe
                    // a transient empty row set.
                    if shop.open.ready(&facts) {
                        return Begin::Done(kind.value(true, 0));
                    }
                    shop.open = OpenCore::awaiting_page(&facts);
                    return Begin::Run(shop);
                }
                let decision = shop.open.tick(&facts, || probe.keeper.resolve());
                match shop.act(decision, &probe, cx) {
                    Step::Done(value) => Begin::Done(value),
                    _ => Begin::Run(shop),
                }
            }
            Kind::Close => {
                if !probe.shop_open {
                    return Begin::Done(kind.value(true, 0));
                }
                shop.phase = Phase::WaitBoundary;
                cx.clock().arm(CLOSE_WAIT_MS);
                cx.emit(InteractReq::CloseModal);
                Begin::Run(shop)
            }
            Kind::Buy | Kind::Sell | Kind::SellAll => {
                if !probe.shop_open || name.is_empty() {
                    return refused;
                }
                let container = match kind {
                    Kind::Buy if !probe.has_stock && shop.restock_ticks.is_none() => {
                        return Begin::Refuse("missing shop stock".into());
                    }
                    Kind::Buy => probe.stock,
                    _ => match probe.player {
                        Some(player) => player,
                        None => return Begin::Refuse("missing shop player pack".into()),
                    },
                };
                if matches!(kind, Kind::Sell | Kind::SellAll) && cx.has(PICK) {
                    let candidates: Vec<Row> = container
                        .iter()
                        .filter(|row| row.name.eq_ignore_ascii_case(&name))
                        .cloned()
                        .collect();
                    let Some(first) = candidates.first() else {
                        return refused;
                    };
                    shop.all = kind == Kind::SellAll || args.qty == Value::String("all".into());
                    shop.requested = if shop.all {
                        0
                    } else {
                        match requested(&args.qty) {
                            Some(qty) => qty,
                            None => return refused,
                        }
                    };
                    shop.name = first.name.to_string();
                    shop.pick = true;
                    shop.candidates = candidates;
                    shop.phase = Phase::Pick;
                    return Begin::Run(shop);
                }
                let row = find_row(container, &name);
                if kind == Kind::Buy
                    && shop.restock_ticks.is_some()
                    && row.is_none_or(|row| row.count <= 0)
                {
                    shop.name = name;
                    shop.requested = requested(&args.qty).unwrap_or_default();
                    return if shop.requested > 0 && shop.begin_restock_wait(&probe, true) {
                        Begin::Run(shop)
                    } else {
                        refused
                    };
                }
                let Some(row) = row.cloned() else {
                    return refused;
                };
                // The frozen `Shop.buy` breaks out on a stock row already at zero.
                if kind == Kind::Buy && row.count <= 0 {
                    return refused;
                }
                let requested = match &args.qty {
                    _ if kind == Kind::SellAll => i32::MAX,
                    Value::String(all) if all == "all" => row.count,
                    qty => match requested(qty) {
                        Some(qty) => qty,
                        None => return refused,
                    },
                };
                if requested < 1 {
                    return refused;
                }
                shop.name = row.name.to_string();
                shop.requested = requested;
                shop.held_now = count_of(probe.inv, &row.name);
                match shop.send_batch(&row, cx) {
                    Step::Done(_) if shop.begin_restock_wait(&probe, false) => Begin::Run(shop),
                    Step::Done(value) => Begin::Done(value),
                    _ => Begin::Run(shop),
                }
            }
        }
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        let reply = cx.reply();
        if let Some(Reply::Threw(thrown)) = reply {
            return Step::Fail(thrown);
        }
        let obs = observed::with(|scene| NativeObservation::from_scene(scene, &self.name));
        let probe = obs.probe();
        if !probe.ingame {
            return Step::Done(self.kind.value(false, 0));
        }
        if self.phase == Phase::Pick {
            return self.pick_step(&probe, reply, cx);
        }
        match self.kind {
            Kind::Open => self.open_step(&probe, cx),
            Kind::Close => self.close_step(&probe, cx),
            Kind::Buy | Kind::Sell | Kind::SellAll => self.transfer_step(&probe, cx),
        }
    }

    fn snapshot_step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        let reply = cx.reply();
        if let Some(Reply::Threw(thrown)) = reply {
            return Step::Fail(thrown);
        }
        let obs = observed::with(|scene| NativeObservation::from_scene(scene, ""));
        let probe = obs.probe();
        if !probe.ingame {
            return Step::Done(self.kind.value(false, 0));
        }
        if self.phase == Phase::Pick {
            return self.pick_step(&probe, reply, cx);
        }
        if matches!(self.phase, Phase::WaitRestock { .. }) {
            return Step::Wait;
        }
        match self.kind {
            // A snapshot may confirm the page. Trades and attempt expiry are
            // owned by real ticks, so a snapshot never sends or fails.
            Kind::Open if self.open.ready(&probe.facts()) => self.open_settled(&probe),
            Kind::Open => Step::Wait,
            Kind::Close => self.close_step(&probe, cx),
            Kind::Buy | Kind::Sell | Kind::SellAll => self.transfer_step(&probe, cx),
        }
    }

    /// A nav walk to an unreachable keeper is stopped when the call ends
    /// early, like the other approach walks ([`Resilient::release`]).
    fn release(&self) -> Option<InteractReq> {
        self.walk.as_ref().and_then(|walk| walk.release())
    }
}

impl Shop {
    fn new(kind: Kind) -> Self {
        Self {
            phase: Phase::WaitBoundary,
            kind,
            name: String::new(),
            requested: 0,
            all: false,
            pick: false,
            candidates: Vec::new(),
            transferred: 0,
            batch_delta: 0,
            last_dispatch_tick: None,
            batch_baseline: 0,
            restock_ticks: None,
            held_now: 0,
            clicks: 0,
            open: OpenCore::default(),
            walk: None,
        }
    }

    // Shop.ts:13–24 makes at most one retry after a zero purchase. Stock
    // arrives on configured stockrate ticks (engine World.ts:1170–1200).
    fn begin_restock_wait(&mut self, probe: &Probe<'_>, watch_stock: bool) -> bool {
        let Some(ticks) = self.restock_ticks.take().filter(|ticks| *ticks > 0) else {
            return false;
        };
        let Some(tick) = probe.tick else {
            return false;
        };
        self.phase = Phase::WaitRestock {
            watch_stock,
            deadline: tick.saturating_add(ticks),
        };
        true
    }

    /// Ask `pick` about the next candidate; the first truthy answer is the
    /// row this batch sells from. No row accepted ends the sale.
    fn pick_step(
        &mut self,
        probe: &Probe<'_>,
        reply: Option<Reply>,
        cx: &mut Cx<'_>,
    ) -> Step<Value> {
        if let Some(Reply::Value(picked)) = reply {
            if crate::compat::trade::truthy(&picked) {
                let row = self.candidates.remove(0);
                self.candidates.clear();
                if self.all {
                    self.all = false;
                    self.requested = if self.kind == Kind::SellAll {
                        i32::MAX
                    } else {
                        row.count
                    };
                }
                self.held_now = count_of(probe.inv, &self.name);
                return self.send_batch(&row, cx);
            }
            self.candidates.remove(0);
        }
        if !probe.shop_open {
            return self.done(false);
        }
        let Some(row) = self.candidates.first() else {
            return self.done(false);
        };
        Step::Call(Call {
            hook: PICK,
            args: vec![json!({
                "id": row.id,
                "name": row.name.as_ref(),
                "count": row.count,
                "slot": row.slot,
                "comId": row.component,
            })],
        })
    }

    fn done(&self, result: bool) -> Step<Value> {
        Step::Done(self.kind.value(result, self.transferred))
    }

    /// `Shop.open` ends false with `reason` in the slot log.
    fn open_failed(&self, tick: Option<u64>, reason: std::fmt::Arguments<'_>) -> Step<Value> {
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Warn,
            "Shop.open('{}') failed at tick {tick:?}: {reason}",
            self.name
        );
        self.done(false)
    }

    /// Send the keeper's Trade and start its attempt in the core. The core
    /// never asks for one before the session's first tick or on a tick that
    /// already sent a Trade (`Facts::trade_taken`).
    fn press_trade(&mut self, probe: &Probe<'_>, keeper: &Keeper, cx: &mut Cx<'_>) {
        let Some(tick) = probe.tick else {
            return;
        };
        let epoch = observed::with(Scene::epoch);
        LAST_TRADE_TICK.with(|cell| cell.set(Some((epoch, tick))));
        self.open.traded(&probe.facts(), keeper);
        trace(
            "trade",
            Some(tick),
            format_args!(
                "npc={} index={} route={:?} deadline={:?}",
                keeper.name(),
                keeper.index(),
                keeper.route(),
                self.open.deadline()
            ),
        );
        cx.emit(InteractReq::Npc {
            name: keeper.name().to_owned(),
            action: keeper.action().to_owned(),
            index: Some(keeper.index()),
        });
    }

    /// This tick already sent a shop batch or a Trade: a button now would
    /// race the Trade's modal close (`OpNpcHandler.ts:47`).
    fn tick_spent(&self) -> bool {
        let (epoch, tick) = observed::with(|scene| (scene.epoch(), scene.tick().unwrap_or(0)));
        self.last_dispatch_tick == Some(tick) || trade_emitted_on(epoch, tick)
    }

    /// Emit the next batch of Buy/Sell ops for the outstanding remainder and
    /// arm the held-count settlement window.
    fn send_batch(&mut self, row: &Row, cx: &mut Cx<'_>) -> Step<Value> {
        if self.tick_spent() {
            self.phase = Phase::ReadyBatch;
            return Step::Wait;
        }
        let tick = observed::with(|scene| scene.tick().unwrap_or(0));
        if self.kind == Kind::SellAll && self.clicks >= SELL_ALL_CLICKS {
            return self.done(false);
        }
        let chunks = if self.kind == Kind::SellAll {
            // Frozen `Shop.ts:151-176`: one Sell 10 per settled click;
            // re-read the player pack and re-run `pick` before the next one.
            self.clicks += 1;
            None
        } else {
            Some(plan(self.requested - self.transferred))
        };
        if chunks.as_ref().is_some_and(Vec::is_empty) {
            return self.done(self.transferred >= self.requested);
        }
        let kind = if self.kind == Kind::Buy {
            "buy"
        } else {
            "sell"
        };
        self.last_dispatch_tick = Some(tick);
        trace(
            "button",
            Some(tick),
            format_args!("kind={kind} item={} chunks={chunks:?}", row.name),
        );
        for &chunk in chunks.as_deref().unwrap_or(&[10]) {
            cx.emit(InteractReq::ShopButton {
                kind: kind.into(),
                name: row.name.to_string(),
                id: row.id,
                slot: row.slot,
                component: row.component,
                chunk,
            });
        }
        self.batch_delta = 0;
        self.batch_baseline = self.held_now;
        self.phase = Phase::WaitBatch;
        cx.clock().arm(SETTLE_MS);
        Step::Wait
    }

    /// The core settles only on a usable page ([`OpenCore::ready`]). Modal
    /// and stock are separate packets (`IF_OPENMAIN_SIDE` in
    /// `NetworkPlayer.ts:155-182`, `UPDATE_INV_FULL` from `updateInvs`), so
    /// the modal alone is not usable.
    fn open_settled(&self, probe: &Probe<'_>) -> Step<Value> {
        trace("open", probe.tick, format_args!("settled=true"));
        self.done(true)
    }

    /// One real tick of `Shop.open`: drive the nav walk if one is out, else
    /// let the shared core decide ([`OpenCore::tick`]).
    fn open_step(&mut self, probe: &Probe<'_>, cx: &mut Cx<'_>) -> Step<Value> {
        if let Some(walk) = self.walk.as_mut() {
            let ended = walk.step(cx);
            while let Some(line) = walk.pop_log() {
                trace("walk", probe.tick, format_args!("{line}"));
            }
            let Some(arrived) = ended else {
                return Step::Wait;
            };
            self.walk = None;
            let decision = self.open.walked(arrived, || probe.keeper.resolve());
            return self.act(decision, probe, cx);
        }
        let decision = self.open.tick(&probe.facts(), || probe.keeper.resolve());
        self.act(decision, probe, cx)
    }

    /// Carry out one core decision.
    fn act(&mut self, decision: Decision, probe: &Probe<'_>, cx: &mut Cx<'_>) -> Step<Value> {
        match decision {
            Decision::Wait => Step::Wait,
            Decision::Opened => self.open_settled(probe),
            Decision::Failed(reason) => self.open_failed(probe.tick, format_args!("{reason}")),
            Decision::Trade(keeper) => {
                self.press_trade(probe, &keeper, cx);
                Step::Wait
            }
            Decision::Walk(tile) => {
                trace(
                    "walk",
                    probe.tick,
                    format_args!("unreachable keeper at {tile:?}"),
                );
                match Resilient::new(tile, 1, KEEPER_WALK_MS, Some(HOP_ATTEMPTS), false).start(cx) {
                    Ok(walk) => {
                        self.walk = Some(Box::new(walk));
                        Step::Wait
                    }
                    Err(arrived) => {
                        let decision = self.open.walked(arrived, || probe.keeper.resolve());
                        self.act(decision, probe, cx)
                    }
                }
            }
        }
    }

    fn close_step(&mut self, probe: &Probe<'_>, cx: &mut Cx<'_>) -> Step<Value> {
        if !probe.shop_open || cx.clock().bound_reached() {
            return self.done(!probe.shop_open);
        }
        Step::Wait
    }

    fn transfer_step(&mut self, probe: &Probe<'_>, cx: &mut Cx<'_>) -> Step<Value> {
        if !probe.shop_open {
            return self.done(false);
        }
        if let Phase::WaitRestock {
            watch_stock,
            deadline,
        } = self.phase
        {
            if watch_stock {
                // The final tick still checks the predicate before expiry
                // (Execution.ts:32–40).
                if let Some(row) = find_row(probe.stock, &self.name).filter(|row| row.count > 0) {
                    self.held_now = count_of(probe.inv, &self.name);
                    return self.send_batch(row, cx);
                }
            }
            return if probe.tick.is_some_and(|tick| tick >= deadline) {
                self.done(false)
            } else {
                Step::Wait
            };
        }
        let container = match self.kind {
            Kind::Buy if !probe.has_stock => return self.done(false),
            Kind::Buy => probe.stock,
            // The shop's player pack is our Sell identity: losing it stops
            // the transfer instead of falling back to the backpack.
            _ => match probe.player {
                Some(player) => player,
                None => return self.done(false),
            },
        };
        if self.phase == Phase::ReadyBatch {
            let held = count_of(probe.inv, &self.name);
            let delta = match self.kind {
                Kind::Buy => (held - self.held_now).max(0),
                _ => (self.held_now - held).max(0),
            };
            self.transferred = self.transferred.saturating_add(delta);
            self.held_now = held;
            if self.transferred >= self.requested {
                return self.done(true);
            }
        }
        // A successful last click can remove the row entirely. Count the
        // posted backpack change before checking for a row to click again.
        let row = find_row(container, &self.name).cloned();
        match self.phase {
            Phase::WaitBatch => {
                let delta = self.batch_delta(probe);
                self.batch_delta = self.batch_delta.max(delta);
                if self.batch_delta == 0 {
                    if !cx.clock().bound_reached() {
                        return Step::Wait;
                    }
                    if self.transferred == 0
                        && self.begin_restock_wait(
                            probe,
                            row.as_ref().is_none_or(|row| row.count <= 0),
                        )
                    {
                        return Step::Wait;
                    }
                    return self.done(false);
                }
                let transferred = self.transferred.saturating_add(self.batch_delta);
                if transferred >= self.requested {
                    self.transferred = transferred;
                    self.batch_delta = 0;
                    return self.done(true);
                }
                self.transferred = transferred;
                self.batch_delta = 0;
                self.held_now = count_of(probe.inv, &self.name);
                if self.pick {
                    // The frozen loop asks `pick` again before every batch.
                    self.candidates = container
                        .iter()
                        .filter(|row| row.name.eq_ignore_ascii_case(&self.name))
                        .cloned()
                        .collect();
                    if self.candidates.is_empty() {
                        return self.done(false);
                    }
                    if self.tick_spent() {
                        self.phase = Phase::ReadyBatch;
                        return Step::Wait;
                    }
                    self.phase = Phase::Pick;
                    return self.pick_step(probe, None, cx);
                }
                let Some(row) = row else {
                    return self.done(false);
                };
                // The frozen `Shop.buy` breaks out on a stock row already at zero.
                if self.kind == Kind::Buy && row.count <= 0 {
                    return self.done(false);
                }
                if self.tick_spent() {
                    self.phase = Phase::ReadyBatch;
                    return Step::Wait;
                }
                self.send_batch(&row, cx)
            }
            Phase::ReadyBatch => {
                if self.tick_spent() {
                    return Step::Wait;
                }
                if self.pick {
                    self.candidates = container
                        .iter()
                        .filter(|row| row.name.eq_ignore_ascii_case(&self.name))
                        .cloned()
                        .collect();
                    self.phase = Phase::Pick;
                    return self.pick_step(probe, None, cx);
                }
                let Some(row) = row else {
                    return self.done(false);
                };
                if self.kind == Kind::Buy && row.count <= 0 {
                    return self.done(false);
                }
                self.send_batch(&row, cx)
            }
            Phase::WaitBoundary | Phase::Pick | Phase::WaitRestock { .. } => self.done(false),
        }
    }

    /// The items this batch moved, read from the posted backpack counts: Buy
    /// adds to the pack, Sell takes from it.
    fn batch_delta(&self, probe: &Probe<'_>) -> i32 {
        let held = count_of(probe.inv, &self.name);
        match self.kind {
            Kind::Buy => (held - self.batch_baseline).max(0),
            _ => (self.batch_baseline - held).max(0),
        }
    }
}

pub fn configure(data: Option<Arc<api::game_data::SelectedGameData>>) {
    GAME_DATA.with(|slot| *slot.borrow_mut() = data);
}

/// In-isolate buyout helper request. Built from V8 args; never a host wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuyoutPlanRequest {
    pub inv: String,
    pub keeper: String,
    pub coins: i64,
    pub stock: Vec<(String, i32)>,
    pub chosen: Vec<String>,
}

/// One planned purchase row returned to JS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuyoutPlanItem {
    pub obj: String,
    pub name: String,
    pub units: i32,
    pub est_cost: i64,
}

/// In-isolate buyout helper result. Materialized into a V8 object; never a host wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuyoutPlanResult {
    pub ok: bool,
    pub reason: String,
    pub items: Vec<BuyoutPlanItem>,
}

/// Rust-owned buyout selection/ranking/stock-price/budget. JS only marshals
/// primitives into this in-isolate helper.
pub fn run_buyout_plan(
    req: &BuyoutPlanRequest,
) -> Result<BuyoutPlanResult, api::selected::FactError> {
    GAME_DATA.with(|slot| {
        let data = slot.borrow();
        let Some(data) = data.as_deref() else {
            return Ok(BuyoutPlanResult {
                ok: false,
                reason: "missing shop facts".into(),
                items: Vec::new(),
            });
        };
        let shop = if !req.inv.is_empty() {
            match api::shop_facts::shop_by_inv(data, &req.inv)? {
                Some(shop) => shop,
                None => {
                    return Ok(BuyoutPlanResult {
                        ok: false,
                        reason: format!("unsupported shop {}", req.inv),
                        items: Vec::new(),
                    });
                }
            }
        } else if !req.keeper.is_empty() {
            match api::shop_facts::shop_by_keeper(data, &req.keeper)? {
                Some(shop) => shop,
                None => {
                    return Ok(BuyoutPlanResult {
                        ok: false,
                        reason: "unknown shopkeeper".into(),
                        items: Vec::new(),
                    });
                }
            }
        } else {
            return Ok(BuyoutPlanResult {
                ok: false,
                reason: "missing shop identity".into(),
                items: Vec::new(),
            });
        };
        let stock: HashMap<String, i32> = req.stock.iter().cloned().collect();
        let chosen: HashSet<String> = req.chosen.iter().cloned().collect();
        let items = api::shop_facts::buyout_plan(&shop, &stock, req.coins, &chosen);
        Ok(BuyoutPlanResult {
            ok: true,
            reason: String::new(),
            items: items
                .into_iter()
                .map(|row| BuyoutPlanItem {
                    obj: row.obj,
                    name: row.name,
                    units: row.units,
                    est_cost: row.est_cost,
                })
                .collect(),
        })
    })
}

/// The compact view one decision is made from.
struct Probe<'a> {
    tick: Option<u64>,
    session: Session,
    chat_seq: i32,
    cant_reach_seq: i32,
    ingame: bool,
    shop_open: bool,
    has_stock: bool,
    stock: &'a [Row],
    player: Option<&'a [Row]>,
    inv: &'a [Row],
    keeper: KeeperFact<'a>,
}

impl Probe<'_> {
    /// The facts the shared open core decides from.
    fn facts(&self) -> Facts {
        Facts::new(
            self.tick,
            self.session,
            self.chat_seq,
            self.cant_reach_seq,
            self.shop_open && self.has_stock && !self.stock.is_empty(),
            self.tick
                .is_some_and(|tick| trade_emitted_on(observed::with(Scene::epoch), tick)),
        )
    }
}

fn find_row<'a>(rows: &'a [Row], name: &str) -> Option<&'a Row> {
    rows.iter().find(|row| row.name.eq_ignore_ascii_case(name))
}

fn count_of(rows: &[Row], name: &str) -> i32 {
    rows.iter()
        .filter(|row| row.name.eq_ignore_ascii_case(name))
        .map(|row| row.count)
        .sum()
}

/// A positive whole count; a JS number beyond int32 reaches Rust as a float.
fn requested(qty: &Value) -> Option<i32> {
    qty.as_i64()
        .or_else(|| qty.as_f64().filter(|n| n.fract() == 0.0).map(|n| n as i64))
        .filter(|qty| *qty >= 1)
        .map(|qty| qty as i32)
}

/// The frozen 10/5/1 decomposition, capped at one tick's packet bound.
fn plan(remaining: i32) -> Vec<i32> {
    let mut chunks = Vec::new();
    let mut left = remaining;
    while left >= 10 && chunks.len() < MAX_PACKETS_PER_TICK {
        chunks.push(10);
        left -= 10;
    }
    if left >= 5 && chunks.len() < MAX_PACKETS_PER_TICK {
        chunks.push(5);
        left -= 5;
    }
    while left >= 1 && chunks.len() < MAX_PACKETS_PER_TICK {
        chunks.push(1);
        left -= 1;
    }
    chunks
}
