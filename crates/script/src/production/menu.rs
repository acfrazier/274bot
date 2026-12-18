//! Production menu decisions over the posted session's borrowed rows.
use super::{MakeXCore, MakeXProduct, MakeXSelection, MakeXStep, MakeXView};
use crate::bank::ops::BankRow;
use crate::interact::InteractReq;

/// One posted chat Make-menu quantity button (`qty == -1` is Make-X).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MakeButton {
    pub qty: i32,
    pub com_id: i32,
}

/// Frozen anvil panel modal-change wait.
pub const PANEL_WAIT_MS: u64 = 5_000;
/// Frozen `ChatDialog.make` / `chooseOption` modal-change wait.
pub const MODAL_WAIT_MS: u64 = 3_000;
/// Unlike the modal-only wait in `ChatDialog.ts:84-87`, ten observed ticks
/// cover both the page change and delayed product receipt without a wall clock.
const MAKE_ONE_WAIT_TICKS: u64 = 10;
/// Make-X keeps a 3s open wait for the delayed count dialog (`ChatDialog.ts:102-105`
/// uses 5s).
const COUNT_OPEN_MS: u64 = 3_000;
/// Make-X count-dialog close wait.
pub const COUNT_CLOSE_MS: u64 = 3_000;
/// Make-X make-menu close wait.
pub const MAKE_MENU_MS: u64 = 5_000;

pub trait Product: MakeXProduct {
    fn name(&self) -> &str;
    fn buttons(&self) -> &[MakeButton];
}

pub struct Menu<'a, R, P> {
    pub ingame: bool,
    pub tick: Option<u64>,
    pub login_mark: u64,
    pub main: i32,
    pub chat: Option<i32>,
    pub chat_continue: bool,
    pub count_open: bool,
    pub options: &'a [String],
    pub panel: Option<&'a [R]>,
    pub pack: Option<&'a [R]>,
    pub products: &'a [P],
}

pub enum Request<'a> {
    Make(&'a str),
    MakeOne(&'a str),
    MakeX(&'a str, Option<i32>),
    Panel(&'a str, Option<&'a str>),
    PanelMax(&'a str),
    Choose(&'a str),
    Continue,
}

pub enum Action {
    Wait,
    Done(bool),
    AnswerCount(i32),
    WaitMenuClose,
}

#[derive(Debug, thiserror::Error)]
pub enum Missing {
    #[error("missing Make-X button")]
    MakeX,
    #[error("missing anvil panel")]
    Panel,
}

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

    WaitPanel {
        before: i32,
    },

    WaitModal {
        chat: bool,
        before: i32,
    },

    WaitMakeOne {
        chat: bool,
        before: i32,
        receipt: Receipt,
    },

    WaitChoice {
        before: Option<i32>,
    },
}

pub struct Run {
    phase: Phase,
    make_x: MakeXCore,
}

pub struct Plan {
    pub op: InteractReq,
    pub run: Run,
}

impl Plan {
    fn new(op: InteractReq, phase: Phase) -> Self {
        Self {
            op,
            run: Run {
                phase,
                make_x: MakeXCore::new(),
            },
        }
    }
}

impl<R: BankRow, P: Product> Menu<'_, R, P> {
    pub fn plan(&self, request: Request<'_>) -> Result<Option<Plan>, Missing> {
        let plan = match request {
            Request::Make(name) => self.make(name),
            Request::MakeOne(name) => self.make_one(name),
            Request::Choose(name) => self.choose(name),
            Request::Continue => self
                .chat_continue
                .then(|| self.choice(InteractReq::ContinueDialog { component_id: None })),
            _ if !self.ingame => None,
            Request::MakeX(name, count) => return self.make_x(name.trim(), count),
            Request::Panel(name, op) => return self.panel(name, op, false),
            Request::PanelMax(name) => return self.panel(name.trim(), None, true),
        };
        Ok(plan)
    }

    fn page(&self) -> (bool, i32) {
        match self.chat.unwrap_or(-1) {
            -1 => (false, self.main),
            id => (true, id),
        }
    }
    fn modal(&self, chat: bool) -> i32 {
        if chat {
            self.chat.unwrap_or(-1)
        } else {
            self.main
        }
    }
    fn product(&self, name: &str) -> Option<&P> {
        let want = name.to_lowercase();
        self.products
            .iter()
            .find(|p| want.is_empty() || p.name().to_lowercase().contains(&want))
    }
    fn make(&self, name: &str) -> Option<Plan> {
        let product = self.product(name)?;
        let component_id = product
            .buttons()
            .iter()
            .filter(|b| b.qty > 0)
            .min_by_key(|b| -b.qty)?
            .com_id;
        let (chat, before) = self.page();
        Some(Plan::new(
            InteractReq::IfButton { component_id },
            Phase::WaitModal { chat, before },
        ))
    }
    fn make_one(&self, name: &str) -> Option<Plan> {
        let deadline_tick = self
            .tick
            .filter(|_| self.ingame)?
            .checked_add(MAKE_ONE_WAIT_TICKS)?;
        let product = self.product(name)?;
        let component_id = product.fixed_quantity_component_id(1)?;
        let before_count = self.inventory_count(product.object_id(), product.name())?;
        let receipt = Receipt {
            product_id: product.object_id(),
            product_name: product.name().to_owned(),
            before_count,
            login_mark: self.login_mark,
            deadline_tick,
        };
        let (chat, before) = self.page();
        Some(Plan::new(
            InteractReq::IfButton { component_id },
            Phase::WaitMakeOne {
                chat,
                before,
                receipt,
            },
        ))
    }
    fn inventory_count(&self, id: i32, name: &str) -> Option<i64> {
        Some(
            self.pack?
                .iter()
                .filter(|row| match row.name() {
                    None | Some("") => row.id() == id,
                    Some(have) => have.eq_ignore_ascii_case(name),
                })
                .map(|row| i64::from(row.count().max(0)))
                .sum(),
        )
    }
    fn choice(&self, op: InteractReq) -> Plan {
        Plan::new(op, Phase::WaitChoice { before: self.chat })
    }
    fn choose(&self, name: &str) -> Option<Plan> {
        let want = name.to_lowercase();
        let index = self
            .options
            .iter()
            .position(|option| want.is_empty() || option.to_lowercase().contains(&want))?;
        Some(self.choice(InteractReq::Answer {
            option: (index + 1) as i32,
        }))
    }
    fn make_x(&self, name: &str, count: Option<i32>) -> Result<Option<Plan>, Missing> {
        if name.is_empty() {
            return Ok(None);
        }
        let want = name.to_ascii_lowercase();
        let Some(row) = self
            .products
            .iter()
            .find(|p| p.name().to_ascii_lowercase().contains(&want))
        else {
            return Ok(None);
        };
        let mut make_x = MakeXCore::new();
        match make_x.select(Some(self.products), row.object_id(), count) {
            MakeXSelection::MissingButton => Err(Missing::MakeX),
            MakeXSelection::MenuMissing | MakeXSelection::InvalidCount => Ok(None),
            MakeXSelection::Click { component_id } => Ok(Some(Plan {
                op: InteractReq::IfButton { component_id },
                run: Run {
                    phase: Phase::MakeX,
                    make_x,
                },
            })),
        }
    }
    fn panel(&self, name: &str, op: Option<&str>, maximum: bool) -> Result<Option<Plan>, Missing> {
        let rows = self.panel.ok_or(Missing::Panel)?;
        let selected = if maximum {
            largest_panel(rows, name)
        } else {
            named_panel(rows, name, op)
        };
        Ok(selected.map(|(row, operation)| {
            Plan::new(
                InteractReq::MakePanel {
                    id: row.id(),
                    slot: row.slot().unwrap_or(-1),
                    component: row.component_id().unwrap_or(-1),
                    operation,
                },
                Phase::WaitPanel { before: self.main },
            )
        }))
    }
}

fn named_panel<'a, R: BankRow>(
    rows: &'a [R],
    name: &str,
    op: Option<&str>,
) -> Option<(&'a R, i32)> {
    let want = name.to_lowercase();
    let row = rows
        .iter()
        .find(|r| matches!(r.name(),Some(n) if n.to_lowercase().contains(&want)))?;
    let op = op.map(str::to_lowercase);
    let operation = (1..=row.op_len()).find(|&i| match op.as_deref() {
        Some(label) => row.op_label(i).unwrap_or_default().to_lowercase() == label,
        None => !row.op_label(i).unwrap_or_default().is_empty(),
    })?;
    Some((row, operation))
}
fn largest_panel<'a, R: BankRow>(rows: &'a [R], name: &str) -> Option<(&'a R, i32)> {
    if name.is_empty() {
        return None;
    }
    let want = name.to_ascii_lowercase();
    let row = rows
        .iter()
        .find(|r| matches!(r.name(),Some(n) if n.to_ascii_lowercase().contains(&want)))?;
    let labels = (1..=row.op_len()).filter_map(|i| Some((i, row.op_label(i)?)));
    let (_, operation) = super::largest_operation(labels, i32::MAX, make_quantity)?;
    Some((row, operation))
}

fn make_quantity(op: &str) -> Option<i32> {
    if !op.to_ascii_lowercase().contains("make") {
        return None;
    }
    let mut qty = 0_i32;
    for digit in op.bytes().filter(u8::is_ascii_digit) {
        let Some(value) = qty
            .checked_mul(10)
            .and_then(|n| n.checked_add(i32::from(digit - b'0')))
        else {
            return Some(1);
        };
        qty = value;
    }
    Some(qty.max(1))
}

impl Run {
    pub fn window_ms(&self) -> Option<u64> {
        match self.phase {
            Phase::WaitMakeOne { .. } => None,
            Phase::MakeX => Some(COUNT_OPEN_MS),
            Phase::WaitPanel { .. } => Some(PANEL_WAIT_MS),
            _ => Some(MODAL_WAIT_MS),
        }
    }
    pub fn step<R: BankRow>(&mut self, menu: &Menu<'_, R, impl Product>, expired: bool) -> Action {
        let wait = Wait { expired };
        match &self.phase {
            Phase::WaitModal { chat, before } => wait.settle(menu.modal(*chat) != *before),
            Phase::WaitMakeOne {
                chat,
                before,
                receipt,
            } => receipt.step(menu, *chat, *before),
            Phase::WaitChoice { before } => wait.settle(menu.chat != *before || menu.chat_continue),
            _ if !menu.ingame => Action::Done(false),
            Phase::MakeX => self.step_count(MakeXView {
                count_dialog_open: menu.count_open,
                make_menu_open: !menu.products.is_empty(),
                timed_out: expired,
            }),
            Phase::WaitPanel { before } => wait.settle(menu.main != *before),
        }
    }
    fn step_count(&mut self, view: MakeXView) -> Action {
        match self.make_x.step(view) {
            MakeXStep::Wait => Action::Wait,
            MakeXStep::AnswerCount { value } => Action::AnswerCount(value),
            MakeXStep::WaitMenuClose => Action::WaitMenuClose,
            MakeXStep::Complete => Action::Done(true),
            MakeXStep::TimedOut(_) => Action::Done(false),
        }
    }
}
impl Receipt {
    fn step<R: BankRow>(
        &self,
        menu: &Menu<'_, R, impl Product>,
        chat: bool,
        before: i32,
    ) -> Action {
        if !menu.ingame || menu.login_mark != self.login_mark {
            return Action::Done(false);
        }
        let received = menu
            .inventory_count(self.product_id, &self.product_name)
            .is_some_and(|count| count.checked_sub(self.before_count) == Some(1));
        Wait {
            expired: menu.tick.is_some_and(|tick| tick >= self.deadline_tick),
        }
        .settle(menu.modal(chat) != before && received)
    }
}
struct Wait {
    expired: bool,
}
impl Wait {
    fn settle(self, success: bool) -> Action {
        if success || self.expired {
            Action::Done(success)
        } else {
            Action::Wait
        }
    }
}
