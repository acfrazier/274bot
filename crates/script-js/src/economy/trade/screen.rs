//! The posted trade screen as `Trade` reads it: the offer/confirm screens,
//! the partner header, the side, mine and theirs rows, and the frozen
//! offer, accept and decline presses `driveActivePartnerTrade` reuses.

use super::{Kind, DECLINE_BUTTON_WAIT_MS, DECLINE_CLOSE_MS, OFFER_ALL, OFFER_X};
use crate::economy::scene::Pages;
use crate::economy::{with_scene, Host};
use crate::hunt::scene::ItemRef;
use script::interact::InteractReq;
use std::ops::ControlFlow;

/// One posted trade row's identity: what a press and `pick` need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Row {
    pub(super) id: i32,
    pub(super) slot: i32,
    pub(super) component: i32,
    pub(super) count: i32,
    pub(super) noted: bool,
}

impl Row {
    fn of(row: ItemRef<'_>) -> Self {
        Self {
            id: row.id,
            slot: row.slot_or_unset(),
            component: row.component_or_unset(),
            count: row.count,
            noted: row.noted,
        }
    }

    /// The row's interface press with option `operation`.
    pub(super) fn press(self, operation: i32) -> InteractReq {
        InteractReq::InvButton {
            id: self.id,
            slot: self.slot,
            component: self.component,
            operation,
            bank_generation: 0,
        }
    }

    pub(super) fn unaddressable(self) -> bool {
        self.component < 0 || self.slot < 0
    }
}

/// The posted trade facts one decision reads, borrowed since login.
pub(super) struct Probe<'a> {
    pub(super) pages: &'a dyn Pages,
    pub(super) ingame: bool,
    pub(super) offer_open: bool,
    pub(super) confirm_open: bool,
    pub(super) partner: Option<&'a str>,
    pub(super) count_dialog_open: bool,
}

impl<'a> Probe<'a> {
    /// A logout forgets the session: only pages posted since login count.
    pub(super) fn read(pages: &'a dyn Pages) -> Self {
        Self {
            pages,
            ingame: pages.ingame().unwrap_or(false),
            offer_open: pages.trade_offer_open().unwrap_or(false),
            confirm_open: pages.trade_confirm_open().unwrap_or(false),
            partner: pages
                .trade_partner()
                .map(str::trim)
                .filter(|name| !name.is_empty()),
            count_dialog_open: pages.count_dialog_open().unwrap_or(false),
        }
    }

    pub(super) fn active(&self) -> bool {
        self.offer_open || self.confirm_open
    }

    /// The side rows named `name`, in order.
    pub(super) fn named_side(&self, name: &str) -> Vec<Row> {
        let mut rows = Vec::new();
        self.pages.for_each_trade_side(&mut |row| {
            if matches_name(row, name) {
                rows.push(Row::of(row));
            }
            ControlFlow::Continue(())
        });
        rows
    }

    /// The side row named `name` with `chosen`'s id and slot.
    fn side_row(&self, name: &str, chosen: Row) -> Option<Row> {
        let mut found = None;
        self.pages.for_each_trade_side(&mut |row| {
            let row = Row::of(row).filter_same(chosen, matches_name(row, name));
            found = row;
            if found.is_some() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        found
    }

    /// The first row of our offer and how many rows it holds.
    pub(super) fn mine(&self) -> (Option<Row>, usize) {
        let mut first = None;
        let mut len = 0;
        self.pages.for_each_trade_mine(&mut |row| {
            first = first.or(Some(Row::of(row)));
            len += 1;
            ControlFlow::Continue(())
        });
        (first, len)
    }

    /// The units of `id` in our offer (each row at least 1).
    pub(super) fn offered_of(&self, id: i32) -> i32 {
        let mut total = 0;
        self.pages.for_each_trade_mine(&mut |row| {
            if row.id == id {
                total += row.count.max(1);
            }
            ControlFlow::Continue(())
        });
        total
    }
}

impl Row {
    fn filter_same(self, chosen: Row, named: bool) -> Option<Row> {
        (named && self.id == chosen.id && self.slot == chosen.slot).then_some(self)
    }
}

fn matches_name(row: ItemRef<'_>, name: &str) -> bool {
    !name.is_empty() && row.name_or_empty().eq_ignore_ascii_case(name)
}

/// The screen a call started on; a later read that differs is stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Screen {
    offer_open: bool,
    confirm_open: bool,
    partner: Option<String>,
}

impl Screen {
    pub(super) fn of(probe: &Probe<'_>) -> Self {
        Self {
            offer_open: probe.offer_open,
            confirm_open: probe.confirm_open,
            partner: probe.partner.map(str::to_string),
        }
    }

    pub(super) fn stale(&self, probe: &Probe<'_>) -> bool {
        if self.offer_open != probe.offer_open || self.confirm_open != probe.confirm_open {
            return true;
        }
        match (self.partner.as_deref(), probe.partner) {
            (Some(want), Some(have)) => !want.eq_ignore_ascii_case(have),
            (Some(_), None) => true,
            (None, _) => false,
        }
    }
}

/// The same-name side rows an offer chooses from, after the frozen
/// preconditions.
pub(super) fn offer_rows(
    probe: &Probe<'_>,
    kind: Kind,
    name: &str,
    n: i64,
) -> Result<Vec<Row>, &'static str> {
    if !probe.offer_open {
        return Err("missing-screen");
    }
    if kind == Kind::Offer && !name.is_empty() && n <= 0 {
        return Err("invalid");
    }
    let rows = probe.named_side(name);
    if rows.is_empty() {
        return Err("no-match");
    }
    Ok(rows)
}

/// One offer press: the name, the row `pick` chose and the amount.
pub(super) struct Offer<'a> {
    pub(super) name: &'a str,
    pub(super) chosen: Row,
    pub(super) kind: Kind,
    pub(super) amount: i32,
}

/// The chosen row, re-resolved on the current screen: the Offer-All or
/// Offer-X press to send.
pub(super) fn select(
    probe: &Probe<'_>,
    screen: &Screen,
    offer: &Offer<'_>,
) -> Result<InteractReq, &'static str> {
    if !probe.ingame {
        return Err("not-ingame");
    }
    if !probe.offer_open || screen.stale(probe) {
        return Err("stale-screen");
    }
    let row = probe
        .side_row(offer.name, offer.chosen)
        .ok_or("wrong-identity")?;
    if row.noted {
        return Err("noted");
    }
    if row.unaddressable() {
        return Err("no-identity");
    }
    match offer.kind {
        Kind::OfferAll => Ok(row.press(OFFER_ALL)),
        _ if offer.amount > row.count => Err("over-offer"),
        _ => Ok(row.press(OFFER_X)),
    }
}

/// Frozen `Trade.accept`: the posted accept button of the open screen.
/// `Err` is the refusal reason; nothing was sent.
pub fn accept(host: &mut dyn Host) -> Result<(), &'static str> {
    let button = with_scene(host, |scene| {
        let pages = scene.since_login();
        if !Probe::read(pages).active() {
            return Err("missing-screen");
        }
        let accept_id = pages.trade_accept_id().unwrap_or(-1);
        if accept_id < 0 {
            return Err("no-accept");
        }
        Ok(accept_id)
    })?;
    host.emit(InteractReq::IfButton {
        component_id: button,
    });
    Ok(())
}

/// Frozen `Trade.offerAll(name)` without `pick`: Offer-All on the first
/// side row named `name` (a noted row fails closed, as in `Trade`).
/// `Err` is the refusal reason; nothing was sent.
pub fn offer_all(name: &str, host: &mut dyn Host) -> Result<(), &'static str> {
    let pressed = with_scene(host, |scene| {
        let probe = Probe::read(scene.since_login());
        let rows = offer_rows(&probe, Kind::OfferAll, name, 0)?;
        let offer = Offer {
            name,
            chosen: rows[0],
            kind: Kind::OfferAll,
            amount: 0,
        };
        select(&probe, &Screen::of(&probe), &offer)
    })?;
    host.emit(pressed);
    Ok(())
}

/// Whether the offer or the confirm screen is up.
fn trade_active(host: &dyn Host) -> bool {
    with_scene(host, |scene| Probe::read(scene.since_login()).active())
}

/// One [`Decline::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Declining {
    Wait,
    /// The button left the screen up: close-modal went out now.
    Closing,
    /// Ended; `true` when the screen closed.
    Done(bool),
}

/// Frozen `Trade.decline`: the decline button, then close-modal if the
/// screen stayed up.
pub struct Decline {
    closing: bool,
}

impl Decline {
    /// `None`: no trade screen is up, nothing to decline.
    pub fn begin(host: &mut dyn Host) -> Option<Self> {
        let decline_id = with_scene(host, |scene| {
            let pages = scene.since_login();
            Probe::read(pages)
                .active()
                .then_some(pages.trade_decline_id().unwrap_or(-1))
        })?;
        if decline_id < 0 {
            host.clock().arm(DECLINE_CLOSE_MS);
            host.emit(InteractReq::CloseModal);
            return Some(Self { closing: true });
        }
        host.clock().arm(DECLINE_BUTTON_WAIT_MS);
        host.emit(InteractReq::IfButton {
            component_id: decline_id,
        });
        Some(Self { closing: false })
    }

    pub fn step(&mut self, host: &mut dyn Host) -> Declining {
        if !trade_active(host) {
            return Declining::Done(true);
        }
        if !host.clock().bound_reached() {
            return Declining::Wait;
        }
        if self.closing {
            return Declining::Done(false);
        }
        self.closing = true;
        host.clock().arm(DECLINE_CLOSE_MS);
        host.emit(InteractReq::CloseModal);
        Declining::Closing
    }
}
