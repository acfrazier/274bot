//! A `ChatDialog` call's begin: which posted product, option, Continue or
//! panel row it presses, read from the scene posted since login, and the
//! wait it arms.

use super::{
    inventory_count, ChatArgs, ChatDialog, Kind, Phase, Plan, Planned, Receipt, COUNT_OPEN_MS,
    MAKE_ONE_WAIT_TICKS, MODAL_WAIT_MS, PANEL_WAIT_MS,
};
use crate::economy::js::whole;
use crate::economy::scene::{MakeProductRef, Pages, Scene};
use crate::hunt::scene::ItemRef;
use crate::task::Start;
use script::interact::InteractReq;
use script::production::{MakeXCore, MakeXProduct, MakeXSelection};
use serde_json::Value;
use std::ops::ControlFlow;
use std::rc::Rc;

/// The posted modal ids a begin read records.
struct Modals {
    ingame: bool,
    main: i32,
    chat: Option<i32>,
}

impl Modals {
    fn read(pages: &dyn Pages) -> Self {
        Self {
            ingame: pages.ingame().unwrap_or(false),
            main: pages.main_modal_id().unwrap_or(-1),
            chat: pages.chat_modal_id(),
        }
    }

    /// The chat modal when one is up, else the main modal.
    fn page(&self) -> (bool, i32) {
        match self.chat.unwrap_or(-1) {
            -1 => (false, self.main),
            chat => (true, chat),
        }
    }
}

/// Plan one call from the scene posted since login. Make-X and the anvil
/// panel stop at once when not in game.
pub(super) fn plan(scene: &dyn Scene, args: &ChatArgs) -> Planned {
    let pages = scene.since_login();
    let modals = Modals::read(pages);
    let match_name = args.match_name.as_deref().unwrap_or_default();
    match args.kind {
        Kind::Make => plan_make(pages, &modals, match_name),
        Kind::MakeOne => plan_make_one(scene, &modals, match_name),
        Kind::ChooseOption => plan_choose(pages, &modals, match_name),
        Kind::Continue => plan_continue(pages, &modals),
        _ if !modals.ingame => Err(Start::Done(false)),
        Kind::MakeX => plan_make_x(pages, match_name.trim(), &args.count),
        Kind::MakeFromPanel => plan_panel(pages, &modals, match_name, args.op.as_deref()),
        Kind::MakeFromPanelMax => plan_panel_max(pages, &modals, match_name.trim()),
    }
}

fn run(op: InteractReq, phase: Phase, window: Option<u64>) -> Planned {
    Ok(Plan {
        op,
        window,
        row: ChatDialog {
            phase,
            make_x: MakeXCore::new(),
        },
    })
}

/// Frozen JS `a.toLowerCase().includes(b)`.
fn contains_ci(hay: &str, want: &str) -> bool {
    hay.to_lowercase().contains(want)
}

/// The first posted product containing `want` (lowercase; empty: the
/// first product), mapped by `read`.
fn with_product<T>(
    pages: &dyn Pages,
    want: &str,
    mut read: impl FnMut(MakeProductRef<'_>) -> T,
) -> Option<T> {
    let mut found = None;
    pages.for_each_make_product(&mut |product| {
        if !want.is_empty() && !contains_ci(product.name, want) {
            return ControlFlow::Continue(());
        }
        found = Some(read(product));
        ControlFlow::Break(())
    });
    found
}

/// The largest fixed quantity button (first of equals).
fn largest_button(product: MakeProductRef<'_>) -> Option<i32> {
    let mut best: Option<(i32, i32)> = None;
    for button in product.buttons.iter().filter(|button| button.qty > 0) {
        if best.is_none_or(|(qty, _)| qty < button.qty) {
            best = Some((button.qty, button.com_id));
        }
    }
    best.map(|(_, component_id)| component_id)
}

/// Frozen `ChatDialog.make`: the product containing `match` (else the
/// first), its largest fixed quantity (first of equals), then the modal
/// change.
fn plan_make(pages: &dyn Pages, modals: &Modals, match_name: &str) -> Planned {
    let want = match_name.to_lowercase();
    let Some(component_id) = with_product(pages, &want, largest_button).flatten() else {
        return Err(Start::Done(false));
    };
    let (chat, before) = modals.page();
    run(
        InteractReq::IfButton { component_id },
        Phase::WaitModal { chat, before },
        Some(MODAL_WAIT_MS),
    )
}

/// The Make-1 product: its id, name and Make-1 button.
fn make_one_product(product: MakeProductRef<'_>) -> Option<(i32, String, i32)> {
    let component_id = product.fixed_quantity_component_id(1)?;
    Some((product.object_id, product.name.to_string(), component_id))
}

/// Frozen `ChatDialog.makeOne`: choose the first matching product's Make-1
/// control and wait for both a page change and its product inventory receipt.
fn plan_make_one(scene: &dyn Scene, modals: &Modals, match_name: &str) -> Planned {
    let pages = scene.since_login();
    let deadline_tick = scene
        .tick()
        .filter(|_| modals.ingame)
        .and_then(|tick| tick.checked_add(MAKE_ONE_WAIT_TICKS));
    let want = match_name.to_lowercase();
    let product = deadline_tick.and(with_product(pages, &want, make_one_product).flatten());
    let (Some(deadline_tick), Some((product_id, product_name, component_id))) =
        (deadline_tick, product)
    else {
        return Err(Start::Done(false));
    };
    let Some(before_count) = inventory_count(pages, product_id, &product_name) else {
        return Err(Start::Done(false));
    };
    let (chat, before) = modals.page();
    let receipt = Receipt {
        product_id,
        product_name,
        before_count,
        login_mark: scene.login_mark(),
        deadline_tick,
    };
    let phase = Phase::WaitMakeOne {
        chat,
        before,
        receipt,
    };
    run(InteractReq::IfButton { component_id }, phase, None)
}

/// The 1-based position of the first option containing `want`.
fn option_position(pages: &dyn Pages, want: &str) -> Option<i32> {
    let mut index = 0;
    let mut found = None;
    pages.for_each_chat_option(&mut |option| {
        index += 1;
        if want.is_empty() || contains_ci(option, want) {
            found = Some(index);
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    found
}

/// Frozen `ChatDialog.chooseOption`: the option containing `match` (else
/// the first), answered by its 1-based position.
fn plan_choose(pages: &dyn Pages, modals: &Modals, match_name: &str) -> Planned {
    let want = match_name.to_lowercase();
    let Some(option) = option_position(pages, &want) else {
        return Err(Start::Done(false));
    };
    let phase = Phase::WaitChoice {
        before: modals.chat,
    };
    run(InteractReq::Answer { option }, phase, Some(MODAL_WAIT_MS))
}

/// Frozen `ChatDialog.continue` (`api/ui/dialogue/ChatDialog.ts:175-182`):
/// no posted Continue button sends nothing and answers false (`:177`, the
/// adapter's `continueDialog`, `ClientAdapter.ts:1747-1754`); else press it
/// and wait the chat modal to change or offer Continue again (`:181`).
fn plan_continue(pages: &dyn Pages, modals: &Modals) -> Planned {
    if !pages.chat_continue().unwrap_or(false) {
        return Err(Start::Done(false));
    }
    let phase = Phase::WaitChoice {
        before: modals.chat,
    };
    let op = InteractReq::ContinueDialog { component_id: None };
    run(op, phase, Some(MODAL_WAIT_MS))
}

/// The first posted product named like `want` (ASCII lowercase).
fn make_x_object(pages: &dyn Pages, want: &str) -> Option<i32> {
    let mut found = None;
    pages.for_each_make_product(&mut |product| {
        if !product.name.to_ascii_lowercase().contains(want) {
            return ControlFlow::Continue(());
        }
        found = Some(product.object_id);
        ControlFlow::Break(())
    });
    found
}

/// [`MakeXCore::select`] over the first posted product with `object_id`.
fn select_make_x(
    pages: &dyn Pages,
    make_x: &mut MakeXCore,
    object_id: i32,
    count: Option<i32>,
) -> MakeXSelection {
    let mut selection = None;
    pages.for_each_make_product(&mut |product| {
        if product.object_id != object_id {
            return ControlFlow::Continue(());
        }
        selection = Some(make_x.select(Some(std::slice::from_ref(&product)), object_id, count));
        ControlFlow::Break(())
    });
    selection.unwrap_or_else(|| make_x.select::<MakeProductRef<'_>>(None, object_id, count))
}

fn plan_make_x(pages: &dyn Pages, match_name: &str, count: &Value) -> Planned {
    let want = match_name.to_ascii_lowercase();
    let object_id = if want.is_empty() {
        None
    } else {
        make_x_object(pages, &want)
    };
    let Some(object_id) = object_id else {
        return Err(Start::Done(false));
    };
    let count = whole(count)
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n >= 0);
    let mut make_x = MakeXCore::new();
    let component_id = match select_make_x(pages, &mut make_x, object_id, count) {
        MakeXSelection::MissingButton => {
            return Err(Start::Refuse("missing Make-X button".into()));
        }
        MakeXSelection::MenuMissing | MakeXSelection::InvalidCount => {
            return Err(Start::Done(false));
        }
        MakeXSelection::Click { component_id } => component_id,
    };
    Ok(Plan {
        op: InteractReq::IfButton { component_id },
        window: Some(COUNT_OPEN_MS),
        row: ChatDialog {
            phase: Phase::MakeX,
            make_x,
        },
    })
}

/// The `MakePanel` press of op `index` (0-based) on `row`.
fn make_panel(row: ItemRef<'_>, index: usize) -> InteractReq {
    InteractReq::MakePanel {
        id: row.id,
        slot: row.slot_or_unset(),
        component: row.component_or_unset(),
        operation: (index + 1) as i32,
    }
}

/// The press `pick` chose on the first panel row `matches` accepts; `None`
/// when no row matches or it has no op to press.
fn panel_press(
    pages: &dyn Pages,
    matches: impl Fn(ItemRef<'_>) -> bool,
    pick: impl Fn(&[Rc<str>]) -> Option<usize>,
) -> Option<InteractReq> {
    let mut press = None;
    pages.for_each_main_make(&mut |row| {
        if !matches(row) {
            return ControlFlow::Continue(());
        }
        if let Some(index) = pick(row.ops) {
            press = Some(make_panel(row, index));
        }
        ControlFlow::Break(())
    });
    press
}

/// Whether a panel row's name, ASCII-lowercased, contains `want`.
fn named_like(row: ItemRef<'_>, want: &str) -> bool {
    row.name_or_empty().to_ascii_lowercase().contains(want)
}

/// The op index of the largest posted Make-N.
fn max_make_index(ops: &[Rc<str>]) -> Option<usize> {
    largest_make_op(ops).map(|(index, _)| index)
}

fn plan_panel_max(pages: &dyn Pages, modals: &Modals, match_name: &str) -> Planned {
    if !pages.has_main_make() {
        return Err(Start::Refuse("missing anvil panel".into()));
    }
    let want = match_name.to_ascii_lowercase();
    let press = if want.is_empty() {
        None
    } else {
        panel_press(pages, |row| named_like(row, &want), max_make_index)
    };
    panel_planned(press, modals)
}

/// The first posted op equal to `op` (case-folded), else the first posted
/// op when no label was named.
fn named_op(ops: &[Rc<str>], op: Option<&str>) -> Option<usize> {
    ops.iter().position(|posted| match op {
        Some(op) => posted.to_lowercase() == op,
        None => !posted.is_empty(),
    })
}

/// Whether a panel row posts a name containing `want` (lowercase).
fn name_contains(row: ItemRef<'_>, want: &str) -> bool {
    row.name.is_some_and(|name| contains_ci(name, want))
}

/// Frozen `ChatDialog.makeFromPanel(match, op?)`: the first named row whose
/// name contains `match`, the op equal to `op` (case-folded) or else the first
/// posted op, then the main modal change.
fn plan_panel(pages: &dyn Pages, modals: &Modals, match_name: &str, op: Option<&str>) -> Planned {
    if !pages.has_main_make() {
        return Err(Start::Refuse("missing anvil panel".into()));
    }
    let want = match_name.to_lowercase();
    let op = op.map(str::to_lowercase);
    let press = panel_press(
        pages,
        |row| name_contains(row, &want),
        |ops| named_op(ops, op.as_deref()),
    );
    panel_planned(press, modals)
}

fn panel_planned(press: Option<InteractReq>, modals: &Modals) -> Planned {
    let Some(op) = press else {
        return Err(Start::Done(false));
    };
    let phase = Phase::WaitPanel {
        before: modals.main,
    };
    run(op, phase, Some(PANEL_WAIT_MS))
}

/// The 0-based op index and parsed quantity of the largest posted Make-N
/// label. A Make op without digits counts as 1. Missing Make controls
/// refuse rather than inventing an index.
fn largest_make_op(ops: &[Rc<str>]) -> Option<(usize, i32)> {
    let mut best: Option<(usize, i32)> = None;
    for (index, op) in ops.iter().enumerate() {
        if op.is_empty() || !op.to_ascii_lowercase().contains("make") {
            continue;
        }
        let qty = make_quantity(op);
        if best.is_none_or(|(_, best_qty)| qty > best_qty) {
            best = Some((index, qty));
        }
    }
    best
}

/// The digits of a Make-N label as its quantity, at least 1.
fn make_quantity(op: &str) -> i32 {
    op.chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
        .parse::<i32>()
        .unwrap_or(1)
        .max(1)
}
