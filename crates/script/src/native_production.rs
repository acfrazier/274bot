//! Snapshot-driven production adapter shared with compat Make-X sequencing.
//! The caller triggers production first; this machine selects and settles its output.
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError, NativeMachine};
use crate::production::{
    MakeFixedAction, MakeFixedSelection, MakeXCore, MakeXPhase, MakeXProduct, MakeXSelection,
    MakeXStep,
};
use api::snapshot::{ItemActionFamily, ItemContainer, ItemView, MakeProductView};
use std::sync::Arc;
use std::task::Poll;

// These menus are opened directly by `skill_multi3` in
// `content/scripts/skill_fletching/scripts/cut_logs.rs2:38-47` and
// `content/scripts/skill_crafting/scripts/pottery/pottery.rs2:62-66`.
// Neither waits before publishing its menu.
const MENU_OBSERVATION_TICKS: u64 = 1;
// The engine reads the click on a later world tick, then sends the interface
// packet after that tick's update:
// `engine/src/engine/World.ts:350-355` and `NetworkPlayer.ts:171-177`.
const MENU_PACKET_ORDER_TICKS: u64 = 1;
// `skill_multi3` calls `p_countdialog` after a Make-X button selection
// (`content/scripts/interface_chat/scripts/chat.rs2:741-743`). The engine
// opens the input dialog and suspends the script (`engine/src/engine/script/handlers/PlayerOps.ts:369-371`).
// Allow two observed game ticks for the button and count-dialog signals.
const MAKE_X_SIGNAL_TICKS: u64 = 2;
// Make-X spinning adds one product every three game ticks, the first one
// included. The content queues the first spin with delay 3 and each later spin
// with delay 2 (`content/scripts/skill_crafting/scripts/spinning/spinning.rs2:87-110`).
// The engine runs a weak-queue entry when its old delay is 0 or less
// (`engine/src/engine/entity/Player.ts:916-925`), and a queue pass does not
// visit an entry added during that pass (`engine/src/datastruct/LinkList.ts:97-110`),
// so the delay-2 entry also takes three ticks. The wait is that interval, plus
// the one-tick packet-order margin, plus one tick because the deadline check
// uses `>=`: 3 + 1 + 1 = 5.
const MAKE_X_PRODUCT_PROGRESS_TICKS: u64 = 5;
// Smithing posts the product after its delay, then waits three ticks before it
// returns or starts its next item. Fletching and pottery use two-tick queues.
// Sources: `content/scripts/skill_smithing/scripts/smithing/smithing.rs2:269-286`,
// `content/scripts/skill_fletching/scripts/cut_logs.rs2:83-103`, and
// `content/scripts/skill_crafting/scripts/pottery/pottery.rs2:80-101`.
const PRODUCT_PROGRESS_TICKS: u64 = 3;
// Main-make waits three ticks before returning or starting its next item:
// `content/scripts/skill_smithing/scripts/smithing/smithing.rs2:269-286`.
const MAIN_MAKE_RETURN_TICKS: u64 = 3;

impl MakeXProduct for MakeProductView {
    fn object_id(&self) -> i32 {
        self.object_id
    }

    fn make_x_component_id(&self) -> Option<i32> {
        self.buttons
            .iter()
            .find(|button| button.quantity == -1 && button.component_id >= 0)
            .map(|button| button.component_id)
    }

    fn fixed_quantity_component_id(&self, quantity: i32) -> Option<i32> {
        self.buttons
            .iter()
            .find(|button| button.quantity == quantity && button.component_id >= 0)
            .map(|button| button.component_id)
    }
}

impl MakeXProduct for ItemView {
    fn object_id(&self) -> i32 {
        self.def.id
    }

    fn make_x_component_id(&self) -> Option<i32> {
        None
    }

    fn fixed_quantity_action(&self, quantity: i32) -> Option<MakeFixedAction> {
        main_make_action(self, quantity)
    }

    fn fixed_quantity_at_most_action(&self, maximum: i32) -> Option<MakeFixedAction> {
        if self.container != ItemContainer::MainMake
            || self.action_family != ItemActionFamily::Component
        {
            return None;
        }
        let mut selected: Option<(i32, i32)> = None;
        for (index, action) in self.actions.iter().enumerate() {
            let Some(quantity) = action.as_deref().and_then(main_make_quantity) else {
                continue;
            };
            if quantity > maximum || selected.is_some_and(|(best, _)| quantity <= best) {
                continue;
            }
            let Ok(operation) = i32::try_from(index + 1) else {
                continue;
            };
            selected = Some((quantity, operation));
        }
        let (quantity, operation) = selected?;
        Some(MakeFixedAction::MainMake {
            item_id: self.def.id,
            slot: self.slot,
            component_id: self.component_id,
            operation,
            quantity,
        })
    }
}

fn main_make_action(item: &ItemView, quantity: i32) -> Option<MakeFixedAction> {
    if item.container != ItemContainer::MainMake
        || item.action_family != ItemActionFamily::Component
    {
        return None;
    }
    item.actions.iter().enumerate().find_map(|(index, action)| {
        if action.as_deref().and_then(main_make_quantity) != Some(quantity) {
            return None;
        }
        let operation = i32::try_from(index + 1).ok()?;
        Some(MakeFixedAction::MainMake {
            item_id: item.def.id,
            slot: item.slot,
            component_id: item.component_id,
            operation,
            quantity,
        })
    })
}

fn main_make_quantity(action: &str) -> Option<i32> {
    let prefix = action.get(..4)?;
    if !prefix.eq_ignore_ascii_case("make") {
        return None;
    }
    // Column5's posted set labels still dispatch one/five/ten processes:
    // content/scripts/skill_smithing/interfaces/smithing.if:1245-1254 and
    // content/scripts/skill_smithing/scripts/smithing/smithing.rs2:25-30.
    let mut words = action.get(4..)?.split_whitespace();
    let quantity = match (words.next(), words.next(), words.next()) {
        (None, None, None) => 1,
        (Some(unit), None, None) if unit.eq_ignore_ascii_case("set") => 1,
        (Some(value), None, None) => value.parse().ok()?,
        (Some(value), Some(unit), None) if unit.eq_ignore_ascii_case("sets") => {
            value.parse().ok()?
        }
        _ => return None,
    };
    (quantity > 0).then_some(quantity)
}

#[derive(Debug, Clone)]
pub struct MakeRequest {
    pub product_id: i32,
    /// Object represented by the menu row; it may be the input, not the output.
    pub menu_id: i32,
    /// Desired held count after this run.
    pub qty: i32,
    /// Product items yielded by one menu process, as authored in content.
    pub items_per_process: i32,
    /// Whether a production trigger was accepted before this menu opened.
    pub after_trigger: bool,
    pub make_x: bool,
    /// Whether a product timeout settles with `MakeReceipt { shortfall: true }`
    /// instead of failing, so chance or partial-input callers inspect progress.
    pub allow_shortfall: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MakeReceipt {
    pub held: i32,
    pub shortfall: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    MakeX,
    FixedMenu,
    Product,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface {
    Chat,
    MainMake,
    MakeX,
}

pub struct MakeMachine {
    request: MakeRequest,
    phase: Phase,
    make_x: MakeXCore,
    deadline_tick: u64,
    last_held: i32,
    active_target: i32,
    main_make_ready_tick: u64,
    surface: Option<Surface>,
}

impl NativeMachine for MakeMachine {
    type Args = MakeRequest;
    type Output = MakeReceipt;

    fn begin(request: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        if request.qty < 1 || request.items_per_process < 1 {
            return Err(ActionError::Unavailable(Arc::from(
                "make quantity and process yield must be positive",
            )));
        }
        let tick = cx.evidence().tick;
        let packet_order_ticks = if request.after_trigger {
            MENU_PACKET_ORDER_TICKS
        } else {
            0
        };
        let last_held = held(cx, request.product_id).unwrap_or(0);
        let make_x = MakeXCore::new();
        let phase = Phase::FixedMenu;
        Ok(Self {
            request,
            phase,
            make_x,
            deadline_tick: tick
                .saturating_add(MENU_OBSERVATION_TICKS)
                .saturating_add(packet_order_ticks),
            last_held,
            active_target: 0,
            main_make_ready_tick: tick,
            surface: None,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        let now_held = held(cx, self.request.product_id);
        let current = now_held.unwrap_or(0);
        loop {
            if self.target_reached(now_held, cx.evidence().tick) {
                return Poll::Ready(Ok(MakeReceipt {
                    held: current,
                    shortfall: false,
                }));
            }
            let step = match self.phase {
                Phase::MakeX => self.make_x_step(cx, now_held, current),
                Phase::FixedMenu => self.fixed_menu_step(cx, current),
                Phase::Product => self.product_step(cx, now_held, current),
            };
            if let Some(poll) = step {
                return poll;
            }
        }
    }

    fn cancel(&mut self) {}
}

impl MakeMachine {
    fn remaining_processes(&self, current: i32) -> i32 {
        process_count_for_items(
            self.request.qty.saturating_sub(current),
            self.request.items_per_process,
        )
    }

    /// Whether the held target is met and no Make-X or main-make work is pending.
    fn target_reached(&self, now_held: Option<i32>, tick: u64) -> bool {
        if !now_held.is_some_and(|count| count >= self.request.qty) {
            return false;
        }
        let make_x_pending =
            self.phase == Phase::MakeX && self.make_x.phase() != MakeXPhase::Select;
        let main_make_pending = self.phase == Phase::Product
            && self.surface == Some(Surface::MainMake)
            && (tick < self.main_make_ready_tick
                || now_held.is_some_and(|count| count > self.last_held));
        !make_x_pending && !main_make_pending
    }

    /// One Make-X step: selects the menu row, answers the count, or waits.
    fn make_x_step(
        &mut self,
        cx: &mut ActionContext<'_>,
        now_held: Option<i32>,
        current: i32,
    ) -> Step {
        if let Some(step) = self.make_x_select(cx, current) {
            return Some(step);
        }
        let tick = cx.evidence().tick;
        let snapshot = cx.snapshot();
        let count_dialog_open = snapshot.count_dialog_open().is_some_and(|open| open.value);
        let make_menu_open = snapshot
            .make_products()
            .is_some_and(|rows| !rows.value.is_empty());
        let mut next_core = self.make_x;
        let outcome = next_core.step(crate::production::MakeXView {
            count_dialog_open,
            make_menu_open,
            timed_out: tick >= self.deadline_tick,
        });
        self.make_x_outcome(cx, now_held, current, next_core, outcome)
    }

    /// Applies one Make-X core outcome: wait, answer the count, or hand over.
    fn make_x_outcome(
        &mut self,
        cx: &mut ActionContext<'_>,
        now_held: Option<i32>,
        current: i32,
        next_core: MakeXCore,
        outcome: MakeXStep,
    ) -> Step {
        let tick = cx.evidence().tick;
        match outcome {
            MakeXStep::Wait => Some(Poll::Pending),
            MakeXStep::AnswerCount { value } => {
                match crate::native::defer_budget(cx.emit(InteractReq::AnswerCount { value })) {
                    Poll::Pending => Some(Poll::Pending),
                    Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
                    Poll::Ready(Ok(_)) => {
                        self.make_x = next_core;
                        self.deadline_tick = tick.saturating_add(MAKE_X_SIGNAL_TICKS);
                        Some(Poll::Pending)
                    }
                }
            }
            MakeXStep::WaitMenuClose => {
                self.make_x = next_core;
                self.deadline_tick = tick.saturating_add(MAKE_X_SIGNAL_TICKS);
                Some(Poll::Pending)
            }
            MakeXStep::Complete => self.make_x_complete(cx, now_held, current),
            MakeXStep::TimedOut(phase) => Some(failed(Self::make_x_timeout_reason(phase))),
        }
    }

    fn make_x_timeout_reason(phase: MakeXPhase) -> &'static str {
        match phase {
            MakeXPhase::Select => "make menu did not expose the product",
            MakeXPhase::WaitCountOpen => "Make-X count dialog did not open",
            MakeXPhase::WaitCountClose => "Make-X count dialog did not close",
            MakeXPhase::WaitMenuClose => "Make-X menu did not close",
        }
    }

    /// Selects the product row while Make-X is at its Select phase. `None` when
    /// the core is past Select or the menu is missing; `Some` ends the step.
    fn make_x_select(
        &mut self,
        cx: &mut ActionContext<'_>,
        current: i32,
    ) -> Option<Poll<Result<MakeReceipt, ActionError>>> {
        if self.make_x.phase() != MakeXPhase::Select {
            return None;
        }
        let remaining = self.remaining_processes(current);
        let snapshot = cx.snapshot();
        let products = snapshot.make_products();
        let mut next_core = self.make_x;
        let selection = next_core.select(
            products.as_ref().map(|rows| rows.value),
            self.request.menu_id,
            Some(remaining),
        );
        match selection {
            MakeXSelection::MenuMissing => None,
            MakeXSelection::MissingButton => Some(failed("make menu has no Make-X button")),
            MakeXSelection::InvalidCount => Some(failed("make quantity must be positive")),
            MakeXSelection::Click { component_id } => {
                Some(self.make_x_click(cx, component_id, next_core, current))
            }
        }
    }

    /// Presses the selected Make-X row's button and waits for the count dialog.
    fn make_x_click(
        &mut self,
        cx: &mut ActionContext<'_>,
        component_id: i32,
        next_core: MakeXCore,
        current: i32,
    ) -> Poll<Result<MakeReceipt, ActionError>> {
        let tick = cx.evidence().tick;
        std::task::ready!(crate::native::defer_budget(
            cx.emit(InteractReq::IfButton { component_id })
        ))?;
        self.make_x = next_core;
        self.surface = Some(Surface::Chat);
        self.active_target = item_target(
            current,
            self.remaining_processes(current),
            self.request.items_per_process,
        );
        self.last_held = current;
        self.deadline_tick = tick.saturating_add(MAKE_X_SIGNAL_TICKS);
        Poll::Pending
    }

    /// The Make-X run produced its quantity: the product phase takes over.
    fn make_x_complete(
        &mut self,
        cx: &ActionContext<'_>,
        now_held: Option<i32>,
        current: i32,
    ) -> Step {
        self.make_x = MakeXCore::new();
        self.phase = Phase::Product;
        self.surface = Some(Surface::MakeX);
        self.active_target = item_target(
            current,
            self.remaining_processes(current),
            self.request.items_per_process,
        );
        self.last_held = current;
        if now_held.is_some_and(|count| count >= self.request.qty) {
            return Some(Poll::Ready(Ok(MakeReceipt {
                held: current,
                shortfall: false,
            })));
        }
        self.deadline_tick = cx
            .evidence()
            .tick
            .saturating_add(MAKE_X_PRODUCT_PROGRESS_TICKS);
        None
    }

    /// The fixed-quantity menus: the chat make menu or the main make panel.
    fn fixed_menu_step(&mut self, cx: &mut ActionContext<'_>, current: i32) -> Step {
        let tick = cx.evidence().tick;
        let snapshot = cx.snapshot();
        let chat = snapshot.make_products();
        let main_make = snapshot.main_make();
        if chat.is_none() && main_make.is_none() {
            if tick >= self.deadline_tick {
                return Some(failed("production menu did not expose the product"));
            }
            return Some(Poll::Pending);
        }
        let chat_has_row = chat
            .as_ref()
            .map(|rows| rows.value)
            .unwrap_or(&[])
            .iter()
            .any(|row| row.object_id == self.request.menu_id);
        let main_make_has_row = main_make
            .as_ref()
            .map(|rows| rows.value)
            .unwrap_or(&[])
            .iter()
            .any(|row| row.def.id == self.request.menu_id);
        if chat_has_row && main_make_has_row {
            return Some(failed("production product is ambiguous across open menus"));
        }
        let fixed = if chat_has_row {
            self.chat_fixed(cx, current)
        } else if main_make_has_row {
            self.main_make_fixed(cx, current)
        } else {
            None
        };
        if fixed.is_some() {
            return fixed;
        }
        if tick >= self.deadline_tick {
            return Some(failed("production menu did not expose the product"));
        }
        Some(Poll::Pending)
    }

    /// The chat make menu's fixed-quantity row. `None` when the menu is missing.
    fn chat_fixed(&mut self, cx: &mut ActionContext<'_>, current: i32) -> Step {
        let snapshot = cx.snapshot();
        let chat = snapshot.make_products();
        let chat_rows = chat.as_ref().map(|rows| rows.value).unwrap_or(&[]);
        let remaining = self.remaining_processes(current);
        match self
            .make_x
            .select_fixed(Some(chat_rows), self.request.menu_id, remaining)
        {
            MakeFixedSelection::Select {
                action:
                    MakeFixedAction::ChatButton {
                        component_id,
                        quantity,
                    },
            } => Some(self.chat_button(cx, component_id, quantity, current)),
            MakeFixedSelection::Select {
                action: MakeFixedAction::MainMake { .. },
            } => Some(failed("chat make row exposed a main-make operation")),
            MakeFixedSelection::MenuMissing => None,
            MakeFixedSelection::InvalidCount => Some(failed("make quantity must be positive")),
            MakeFixedSelection::MissingButton => Some(self.make_x_fallback(cx, current)),
        }
    }

    /// Presses a chat row's fixed-quantity button and starts the product phase.
    fn chat_button(
        &mut self,
        cx: &mut ActionContext<'_>,
        component_id: i32,
        quantity: i32,
        current: i32,
    ) -> Poll<Result<MakeReceipt, ActionError>> {
        let tick = cx.evidence().tick;
        std::task::ready!(crate::native::defer_budget(
            cx.emit(InteractReq::IfButton { component_id })
        ))?;
        self.phase = Phase::Product;
        self.surface = Some(Surface::Chat);
        self.active_target = item_target(current, quantity, self.request.items_per_process);
        self.last_held = current;
        self.deadline_tick = tick.saturating_add(PRODUCT_PROGRESS_TICKS);
        Poll::Pending
    }

    /// The chat row lacks an exact fixed-quantity button: Make-X takes the rest.
    fn make_x_fallback(
        &mut self,
        cx: &mut ActionContext<'_>,
        current: i32,
    ) -> Poll<Result<MakeReceipt, ActionError>> {
        if !self.request.make_x {
            return failed("make menu has no fixed-quantity button for remaining target");
        }
        let tick = cx.evidence().tick;
        let remaining = self.remaining_processes(current);
        let snapshot = cx.snapshot();
        let chat = snapshot.make_products();
        let mut next_core = MakeXCore::new();
        match next_core.select(
            chat.as_ref().map(|rows| rows.value),
            self.request.menu_id,
            Some(remaining),
        ) {
            MakeXSelection::Click { component_id } => {
                std::task::ready!(crate::native::defer_budget(
                    cx.emit(InteractReq::IfButton { component_id })
                ))?;
                self.phase = Phase::MakeX;
                self.make_x = next_core;
                self.surface = Some(Surface::Chat);
                self.active_target =
                    item_target(current, remaining, self.request.items_per_process);
                self.last_held = current;
                self.deadline_tick = tick.saturating_add(MAKE_X_SIGNAL_TICKS);
                Poll::Pending
            }
            MakeXSelection::MenuMissing
            | MakeXSelection::MissingButton
            | MakeXSelection::InvalidCount => {
                failed("make menu has no exact fixed-quantity or Make-X action")
            }
        }
    }

    /// The main make panel's fixed operation at or below the remaining target.
    fn main_make_fixed(&mut self, cx: &mut ActionContext<'_>, current: i32) -> Step {
        let tick = cx.evidence().tick;
        let remaining = self.remaining_processes(current);
        let snapshot = cx.snapshot();
        let main_make = snapshot.main_make();
        let rows = main_make.as_ref().map(|rows| rows.value).unwrap_or(&[]);
        match self
            .make_x
            .select_fixed_at_most(Some(rows), self.request.menu_id, remaining)
        {
            MakeFixedSelection::Select {
                action:
                    MakeFixedAction::MainMake {
                        item_id,
                        slot,
                        component_id,
                        operation,
                        quantity,
                    },
            } => {
                match crate::native::defer_budget(cx.emit(InteractReq::MakePanel {
                    id: item_id,
                    slot,
                    component: component_id,
                    operation,
                })) {
                    Poll::Pending => Some(Poll::Pending),
                    Poll::Ready(Err(error)) => Some(Poll::Ready(Err(error))),
                    Poll::Ready(Ok(_)) => {
                        self.phase = Phase::Product;
                        self.surface = Some(Surface::MainMake);
                        self.active_target =
                            item_target(current, quantity, self.request.items_per_process);
                        self.deadline_tick = tick.saturating_add(PRODUCT_PROGRESS_TICKS);
                        Some(Poll::Pending)
                    }
                }
            }
            MakeFixedSelection::Select {
                action: MakeFixedAction::ChatButton { .. },
            } => Some(failed("main-make row exposed a chat button")),
            MakeFixedSelection::MenuMissing => None,
            MakeFixedSelection::MissingButton => Some(failed(
                "main-make row has no fixed operation at or below remaining process target",
            )),
            MakeFixedSelection::InvalidCount => Some(failed("make quantity must be positive")),
        }
    }

    /// Waits for the product count to move, then checks the held target.
    fn product_step(
        &mut self,
        cx: &mut ActionContext<'_>,
        now_held: Option<i32>,
        current: i32,
    ) -> Step {
        let tick = cx.evidence().tick;
        if current > self.last_held {
            self.last_held = current;
            self.deadline_tick = tick.saturating_add(if self.surface == Some(Surface::MakeX) {
                MAKE_X_PRODUCT_PROGRESS_TICKS
            } else {
                PRODUCT_PROGRESS_TICKS
            });
            if self.surface == Some(Surface::MainMake) {
                self.main_make_ready_tick = tick.saturating_add(MAIN_MAKE_RETURN_TICKS);
            }
        }
        if now_held.is_some_and(|count| count >= self.request.qty) {
            if self.surface == Some(Surface::MainMake) && tick < self.main_make_ready_tick {
                return Some(Poll::Pending);
            }
            return Some(Poll::Ready(Ok(MakeReceipt {
                held: current,
                shortfall: false,
            })));
        }
        if self.surface == Some(Surface::MainMake)
            && current >= self.active_target
            && tick >= self.main_make_ready_tick
        {
            return Some(Poll::Ready(Ok(MakeReceipt {
                held: current,
                shortfall: current < self.request.qty && self.request.allow_shortfall,
            })));
        }
        if tick >= self.deadline_tick {
            if self.request.allow_shortfall {
                return Some(Poll::Ready(Ok(MakeReceipt {
                    held: current,
                    shortfall: true,
                })));
            }
            return Some(failed("production did not reach the held target"));
        }
        Some(Poll::Pending)
    }
}

fn process_count_for_items(remaining_items: i32, items_per_process: i32) -> i32 {
    let remaining_items = remaining_items.max(0);
    if remaining_items == 0 {
        0
    } else {
        1 + (remaining_items - 1) / items_per_process
    }
}

fn item_target(current: i32, processes: i32, items_per_process: i32) -> i32 {
    current.saturating_add(processes.saturating_mul(items_per_process))
}

fn held(cx: &ActionContext<'_>, id: i32) -> Option<i32> {
    cx.snapshot().stock().held(id)
}

/// One step of the make poll: `None` re-enters the phase loop.
type Step = Option<Poll<Result<MakeReceipt, ActionError>>>;

fn failed(reason: &'static str) -> Poll<Result<MakeReceipt, ActionError>> {
    Poll::Ready(Err(ActionError::Failed(Arc::from(reason))))
}

#[cfg(test)]
#[path = "native_production_tests.rs"]
mod native_production_tests;
