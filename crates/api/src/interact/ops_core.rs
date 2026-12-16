use super::approach::{op_reach, ApproachWatch, OpReach};
use super::dispatch::refuse;
use super::driver::Driver;
use super::identity::{component_visible, held_row_matches, still_present};
use super::labels::{offers_operation, operation_of};
use super::opcodes::{aim_bit, BUTTON_TARGET};
use super::wire::{ActionSpec, OpTarget, SendReason, SendResult, WireCommand};
use crate::snapshot::{GameSnapshot, ItemContainer, ItemView, ReadContext, WidgetView};

/// Whether the held item is a valid use-item source: it must be in the
/// inventory and still present in the snapshot.
fn item_source_gate(item: &ItemView, snapshot: &GameSnapshot) -> Option<SendReason> {
    if item.container != ItemContainer::Inventory {
        return Some(SendReason::UnsupportedTarget);
    }
    if !still_present(&OpTarget::Item(item), snapshot) {
        return Some(SendReason::StaleTarget);
    }
    None
}

/// Resolve the widget to aim and check the aim gate: the live component,
/// its BUTTON_TARGET type, visibility and the target-mask bit. Returns the
/// live component id to dispatch.
fn widget_aim_gate(
    snapshot: &GameSnapshot,
    widget_id: i32,
    target: &OpTarget<'_>,
) -> Result<i32, SendReason> {
    let ctx = ReadContext::new(snapshot);
    let Some(live) = ctx.component(widget_id) else {
        return Err(SendReason::StaleTarget);
    };
    if live.button_type != BUTTON_TARGET {
        return Err(SendReason::InvalidAction);
    }
    if !component_visible(live, snapshot) {
        return Err(SendReason::ComponentNotVisible);
    }
    if (live.target_mask & aim_bit(target)) == 0 {
        return Err(SendReason::TargetMaskMismatch);
    }
    Ok(live.component_id)
}

/// The orchestration layer above [`Driver`]: each method reads the
/// snapshot, runs the preconditions, re-checks the target identity and
/// dispatches the resolved [`WireCommand`] through the `Driver` calls.
/// Holds the snapshot + driver borrows, so callers pass views from the
/// same snapshot the `Interactions` was built with.
pub struct Interactions<'a> {
    pub(super) snapshot: &'a GameSnapshot,
    pub(super) driver: &'a mut dyn Driver,
    pub(super) last_reach: Option<OpReach>,
    pub(super) approach: Option<ApproachWatch>,
}

impl<'a> Interactions<'a> {
    pub fn new(snapshot: &'a GameSnapshot, driver: &'a mut dyn Driver) -> Self {
        Interactions {
            snapshot,
            driver,
            last_reach: None,
            approach: None,
        }
    }

    /// The reach class of the last world operation this value dispatched or
    /// refused. `None` before one.
    pub fn last_reach(&self) -> Option<OpReach> {
        self.last_reach
    }

    /// The watch armed by the last accepted world operation that needed an
    /// approach. Taking it leaves none. The owner feeds it later snapshots.
    pub fn take_approach_watch(&mut self) -> Option<ApproachWatch> {
        self.approach.take()
    }

    /// Forget the last world operation's reach class and any armed watch, so
    /// the next request's facts are not confused with it.
    pub fn clear_reach(&mut self) {
        self.last_reach = None;
        self.approach = None;
    }

    /// Refuse an owned world operation whose target no route can reach and no
    /// approach script can serve.
    fn reach_gate(&mut self, target: &OpTarget<'_>) -> Option<SendReason> {
        self.approach = None;
        let reach = op_reach(self.snapshot, target);
        self.last_reach = Some(reach);
        (reach == OpReach::Unreachable).then_some(SendReason::Unreachable)
    }

    /// Arm the stall watch for an accepted operation that must approach.
    fn note_dispatched(&mut self, result: &SendResult<'_>, target: &OpTarget<'_>) {
        if matches!(result, SendResult::Sent { .. })
            && matches!(
                self.last_reach,
                Some(OpReach::Routable | OpReach::ApproachScript | OpReach::Unknown)
            )
        {
            self.approach = ApproachWatch::arm(self.snapshot, target);
        }
    }

    /// Canvas amount-prompt digit/Enter through the existing single-character
    /// chat-branch body. Refuses while unread ring events make consumption
    /// ambiguous. Does not poll the frame, enqueue, or touch `key_held`.
    pub fn apply_amount_key(&mut self, down: bool, key: &str) -> bool {
        let Some(kc) = crate::domain::lookup_key(key) else {
            return false;
        };
        if !((48..=57).contains(&kc.ch) || kc.ch == 10) || !down {
            return false;
        }
        if self.driver.social_prompt_open()
            || !self.driver.count_dialog_open()
            || self.driver.unread_keys_pending()
        {
            return false;
        }
        self.driver.consume_chat_key(kc.ch);
        true
    }

    pub fn interact<'t>(&mut self, target: OpTarget<'t>, action: ActionSpec) -> SendResult<'t> {
        let snapshot = self.snapshot;
        let allow_count_dialog = matches!(
            &target,
            OpTarget::Item(item)
                if item.container == ItemContainer::Bank
                    || item.container == ItemContainer::BankSide
        );
        if let Some(reason) = self.precondition(snapshot, allow_count_dialog) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        let operation = match &action {
            ActionSpec::Operation(n) => offers_operation(&target, *n).then_some(*n),
            ActionSpec::Label(label) => operation_of(&target, label),
        };
        let Some(operation) = operation else {
            return refuse(snapshot, SendReason::InvalidAction);
        };
        if let Some(reason) = self.reach_gate(&target) {
            return refuse(snapshot, reason);
        }
        let watched = target.clone();
        let result = self.dispatch(
            WireCommand::Op { target, operation },
            snapshot.tick() as u64,
        );
        self.note_dispatched(&result, &watched);
        result
    }

    /// Wear or wield an inventory item by obj id.
    pub fn wear(&mut self, id: i32) -> SendResult<'a> {
        self.wear_at(id, None)
    }

    /// Wear or wield the exact held pack row: `slot` selects one row when
    /// several hold the same obj id, and `None` keeps the first row with
    /// that id.
    pub fn wear_at(&mut self, id: i32, slot: Option<i32>) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some(item) = snapshot
            .inventory()
            .iter()
            .find(|it| held_row_matches(it, id, slot))
        else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        let target = OpTarget::Item(item);
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        let operation = operation_of(&target, "Wear")
            .or_else(|| operation_of(&target, "Wield"))
            .or_else(|| operation_of(&target, "Equip"));
        let Some(operation) = operation else {
            return refuse(snapshot, SendReason::InvalidAction);
        };
        self.dispatch(
            WireCommand::Op { target, operation },
            snapshot.tick() as u64,
        )
    }

    /// Remove a worn item by obj id.
    pub fn unequip(&mut self, id: i32) -> SendResult<'a> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let Some(item) = snapshot.equipment().iter().find(|it| it.def.id == id) else {
            return refuse(snapshot, SendReason::StaleTarget);
        };
        let target = OpTarget::Item(item);
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        let Some(operation) = operation_of(&target, "Remove") else {
            return refuse(snapshot, SendReason::InvalidAction);
        };
        self.dispatch(
            WireCommand::Op { target, operation },
            snapshot.tick() as u64,
        )
    }

    pub fn use_item_on<'t>(&mut self, item: &'t ItemView, target: OpTarget<'t>) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = item_source_gate(item, snapshot) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = self.reach_gate(&target) {
            return refuse(snapshot, reason);
        }
        let watched = target.clone();
        let result = self.dispatch(
            WireCommand::UseItem {
                select: item,
                target,
            },
            snapshot.tick() as u64,
        );
        self.note_dispatched(&result, &watched);
        result
    }

    pub fn use_widget_on<'t>(
        &mut self,
        widget: &WidgetView,
        target: OpTarget<'t>,
    ) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.precondition(snapshot, false) {
            return refuse(snapshot, reason);
        }
        let component_id = match widget_aim_gate(snapshot, widget.component_id, &target) {
            Ok(id) => id,
            Err(reason) => return refuse(snapshot, reason),
        };
        self.dispatch_aimed(target, component_id)
    }

    /// Gate and dispatch a resolved widget aim: re-check the target, run the
    /// reach gate, dispatch the `UseWidget` command and arm the watch.
    fn dispatch_aimed<'t>(&mut self, target: OpTarget<'t>, component_id: i32) -> SendResult<'t> {
        let snapshot = self.snapshot;
        if let Some(reason) = self.check_target(&target, snapshot) {
            return refuse(snapshot, reason);
        }
        if let Some(reason) = self.reach_gate(&target) {
            return refuse(snapshot, reason);
        }
        let watched = target.clone();
        let result = self.dispatch(
            WireCommand::UseWidget {
                component_id,
                target,
            },
            snapshot.tick() as u64,
        );
        self.note_dispatched(&result, &watched);
        result
    }
}

/// Wire `Interactions` over the same snapshot + driver pair.
pub fn create_interactions<'a>(
    snapshot: &'a GameSnapshot,
    driver: &'a mut dyn Driver,
) -> Interactions<'a> {
    Interactions::new(snapshot, driver)
}
