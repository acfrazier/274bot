//! The `ChatDialog` make and option sequencing.
//!
//! Chat `make_products` already posts the Make/Smelt quantity buttons.
//! `ChatDialog.makeX` must click the posted Make-X control, wait the real
//! count-dialog latch, send one Answer-Count, wait the dialog closed, then
//! wait the make-menu to drop. `ChatDialog.make` presses the largest fixed
//! quantity and waits the modal to change; `chooseOption` answers the
//! matching option and `continue` presses Continue, each waiting the page to
//! move. The anvil panel is a distinct main-modal TYPE_INV with Make-N ops:
//! `makeFromPanelMax` presses the largest posted Make-N on the matched row
//! and `makeFromPanel` the named op (else the first posted one). JavaScript
//! starts one machine per call and awaits its boolean — it does not pick a
//! product, wait one tick and guess the count dialog is open.

mod plan;

use super::scene::{MakeProductRef, Pages, Scene};
use super::{with_scene, Host, Poll};
use crate::hunt::scene::ItemRef;
use crate::task::{Start, Tick};
use plan::plan;
use script::interact::InteractReq;
use script::production::{MakeXCore, MakeXProduct, MakeXStep};
use serde::Deserialize;
use serde_json::Value;
use std::ops::ControlFlow;

/// Frozen anvil panel modal-change wait.
pub const PANEL_WAIT_MS: u64 = 5_000;
/// Frozen `ChatDialog.make` / `chooseOption` modal-change wait.
pub const MODAL_WAIT_MS: u64 = 3_000;
/// Ten observed ticks cover the page change and delayed product receipt
/// without using a wall-clock timeout.
const MAKE_ONE_WAIT_TICKS: u64 = 10;
/// Make-X count-dialog open wait. Open compat-track wait debt: Make-X
/// retains 3s/3s/5s wall-clock waits, like the queued WaitChoiceAck and
/// Main-doc 3000ms waits. The compat track must count them in observed
/// ticks; this adapter proof does not fix them. Native Quester waits
/// already use observed ticks.
const COUNT_OPEN_MS: u64 = 3_000;
/// Make-X count-dialog close wait (the same open wait debt).
const COUNT_CLOSE_MS: u64 = 3_000;
/// Make-X make-menu close wait (the same open wait debt).
const MAKE_MENU_MS: u64 = 5_000;

impl MakeXProduct for MakeProductRef<'_> {
    fn object_id(&self) -> i32 {
        self.object_id
    }

    fn make_x_component_id(&self) -> Option<i32> {
        self.buttons
            .iter()
            .find(|button| button.qty == -1 && button.com_id >= 0)
            .map(|button| button.com_id)
    }

    fn fixed_quantity_component_id(&self, quantity: i32) -> Option<i32> {
        let component_id = self
            .buttons
            .iter()
            .find(|button| button.qty == quantity)?
            .com_id;
        (component_id >= 0).then_some(component_id)
    }
}

/// The `ChatDialog` method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Make,
    MakeOne,
    MakeX,
    MakeFromPanel,
    MakeFromPanelMax,
    ChooseOption,
    Continue,
}

/// The product a Make-1 waits to receive.
#[derive(Debug, PartialEq, Eq)]
struct Receipt {
    product_id: i32,
    product_name: String,
    before_count: i64,
    login_mark: u64,
    deadline_tick: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Phase {
    MakeX,
    /// Anvil Make-N sent; waiting the main modal identity to leave `before`.
    WaitPanel {
        before: i32,
    },
    /// Make-N button sent; waiting the chat (else main) modal to change.
    WaitModal {
        chat: bool,
        before: i32,
    },
    /// Make-1 sent; waiting for a changed page and exactly one product receipt.
    WaitMakeOne {
        chat: bool,
        before: i32,
        receipt: Receipt,
    },
    /// Option answered or Continue pressed; waiting the chat modal to change
    /// or offer Continue.
    WaitChoice {
        before: Option<i32>,
    },
}

#[derive(Deserialize)]
pub struct ChatArgs {
    kind: Kind,
    /// The product / option / panel row text; absent picks the first.
    #[serde(default, rename = "match")]
    match_name: Option<String>,
    #[serde(default)]
    count: Value,
    /// `makeFromPanel`'s op label; absent presses the first posted op.
    #[serde(default)]
    op: Option<String>,
}

/// One `ChatDialog` make or option call.
pub struct ChatDialog {
    phase: Phase,
    make_x: MakeXCore,
}

/// What a begin read decided: the op to send, the wait to arm and the row.
struct Plan {
    op: InteractReq,
    window: Option<u64>,
    row: ChatDialog,
}

type Planned = Result<Plan, Start<ChatDialog, bool>>;

impl ChatDialog {
    pub fn begin(args: ChatArgs, host: &mut dyn Host) -> Start<Self, bool> {
        let planned = with_scene(host, |scene| plan(scene, &args));
        match planned {
            Ok(plan) => {
                host.emit(plan.op);
                if let Some(window) = plan.window {
                    host.clock().arm(window);
                }
                Start::Run(plan.row)
            }
            Err(start) => start,
        }
    }

    pub fn step(&mut self, host: &mut dyn Host) -> Poll<bool> {
        let timed_out =
            !matches!(&self.phase, Phase::WaitMakeOne { .. }) && host.clock().bound_reached();
        let wait = Wait { timed_out };
        let facts = with_scene(host, |scene| Facts::read(scene, &self.phase));
        match &self.phase {
            Phase::WaitModal { chat, before } => wait.settle(facts.modal(*chat) != *before),
            Phase::WaitMakeOne {
                chat,
                before,
                receipt,
            } => make_one_step(&facts, *chat, *before, receipt),
            Phase::WaitChoice { before } => {
                wait.settle(facts.chat_modal_id != *before || facts.chat_continue)
            }
            _ if !facts.ingame => Tick::Done(false),
            Phase::MakeX => make_x_step(&mut self.make_x, &facts, timed_out, host),
            Phase::WaitPanel { before } => wait.settle(facts.main_modal_id != *before),
        }
    }
}

/// One Make-X step: the shared core's next action on this row's clock.
fn make_x_step(
    make_x: &mut MakeXCore,
    facts: &Facts,
    timed_out: bool,
    host: &mut dyn Host,
) -> Poll<bool> {
    let view = script::production::MakeXView {
        count_dialog_open: facts.count_dialog_open,
        make_menu_open: facts.make_menu_open,
        timed_out,
    };
    match make_x.step(view) {
        MakeXStep::Wait => Tick::Wait,
        MakeXStep::AnswerCount { value } => {
            host.clock().arm(COUNT_CLOSE_MS);
            host.emit(InteractReq::AnswerCount { value });
            Tick::Wait
        }
        MakeXStep::WaitMenuClose => {
            host.clock().arm(MAKE_MENU_MS);
            Tick::Wait
        }
        MakeXStep::Complete => Tick::Done(true),
        MakeXStep::TimedOut(_) => Tick::Done(false),
    }
}

/// The frozen modal waits read the modal ids only: a logout that clears
/// them ends the wait as a change.
fn make_one_step(facts: &Facts, chat: bool, before: i32, receipt: &Receipt) -> Poll<bool> {
    if !facts.ingame || facts.login_mark != receipt.login_mark {
        return Tick::Done(false);
    }
    let received = facts
        .receipt_count
        .is_some_and(|count| count.checked_sub(receipt.before_count) == Some(1));
    let timed_out = facts.tick.is_some_and(|tick| tick >= receipt.deadline_tick);
    Wait { timed_out }.settle(facts.modal(chat) != before && received)
}

/// The posted facts one step decides from, read since login.
struct Facts {
    ingame: bool,
    login_mark: u64,
    tick: Option<u64>,
    count_dialog_open: bool,
    main_modal_id: i32,
    /// `None` until a chat modal id was posted (the frozen `undefined`).
    chat_modal_id: Option<i32>,
    chat_continue: bool,
    make_menu_open: bool,
    /// The Make-1 product's pack count, `None` without a posted pack.
    receipt_count: Option<i64>,
}

impl Facts {
    fn read(scene: &dyn Scene, phase: &Phase) -> Self {
        let pages = scene.since_login();
        let receipt_count = match phase {
            Phase::WaitMakeOne { receipt, .. } => {
                inventory_count(pages, receipt.product_id, &receipt.product_name)
            }
            _ => None,
        };
        Self {
            ingame: pages.ingame().unwrap_or(false),
            login_mark: scene.login_mark(),
            tick: scene.tick(),
            count_dialog_open: pages.count_dialog_open().unwrap_or(false),
            main_modal_id: pages.main_modal_id().unwrap_or(-1),
            chat_modal_id: pages.chat_modal_id(),
            chat_continue: pages.chat_continue().unwrap_or(false),
            make_menu_open: any_product(pages),
            receipt_count,
        }
    }

    /// `reader.modals()`: the chat (else main) modal id, `-1` when unposted.
    fn modal(&self, chat: bool) -> i32 {
        if chat {
            self.chat_modal_id.unwrap_or(-1)
        } else {
            self.main_modal_id
        }
    }
}

/// Whether the chat Make menu posts any product.
fn any_product(pages: &dyn Pages) -> bool {
    let mut any = false;
    pages.for_each_make_product(&mut |_| {
        any = true;
        ControlFlow::Break(())
    });
    any
}

/// Match posted names when available: content can create a different
/// inventory id than the UI product row reports.
fn inventory_count(pages: &dyn Pages, object_id: i32, product_name: &str) -> Option<i64> {
    if !pages.has_inv() {
        return None;
    }
    let mut total = 0;
    pages.for_each_inv(&mut |row| {
        if receipt_row(row, object_id, product_name) {
            total += i64::from(row.count.max(0));
        }
        ControlFlow::Continue(())
    });
    Some(total)
}

fn receipt_row(row: ItemRef<'_>, object_id: i32, product_name: &str) -> bool {
    let name = row.name_or_empty();
    if name.is_empty() {
        row.id == object_id
    } else {
        name.eq_ignore_ascii_case(product_name)
    }
}

/// The frozen wait order: the condition, then this step's timeout.
#[derive(Clone, Copy)]
struct Wait {
    timed_out: bool,
}

impl Wait {
    fn settle(self, settled: bool) -> Poll<bool> {
        if settled {
            Tick::Done(true)
        } else if self.timed_out {
            Tick::Done(false)
        } else {
            Tick::Wait
        }
    }
}
