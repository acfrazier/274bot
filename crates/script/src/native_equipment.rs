//! Observed wear/remove core shared by compiled cards.
use crate::interact::InteractReq;
use crate::native::{defer_budget, ActionContext, ActionError, NativeMachine};
use api::snapshot::ItemView;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

const SETTLE_BOUND: Duration = Duration::from_secs(5);
const MAX_ATTEMPTS: u8 = 3;

#[derive(Debug, Clone)]
pub enum EquipmentRequest {
    Wear { id: i32, name: Arc<str> },
    Unequip { id: i32, name: Arc<str> },
    Strip { keep: Arc<[i32]> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EquipmentReceipt {
    pub changed: u8,
}

pub struct EquipmentMachine {
    request: EquipmentRequest,
    pending_id: Option<i32>,
    deadline: Duration,
    changed: u8,
    attempts: u8,
}

impl NativeMachine for EquipmentMachine {
    type Args = EquipmentRequest;
    type Output = EquipmentReceipt;

    fn begin(request: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        Ok(Self {
            request,
            pending_id: None,
            deadline: cx.active_now().saturating_add(SETTLE_BOUND),
            changed: 0,
            attempts: 0,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        let snapshot = cx.snapshot();
        let Some(worn) = snapshot.equipment() else {
            return Poll::Pending;
        };
        if let Some(id) = self.pending_id {
            if let Some(settled) = self.settle_pending(id, worn.value, cx) {
                return settled;
            }
        }
        let requested = match self.request_change(worn.value, cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
            Poll::Ready(Ok(requested)) => requested,
        };
        let Some(id) = requested else {
            return Poll::Ready(Ok(self.receipt()));
        };
        self.pending_id = Some(id);
        self.deadline = cx.active_now().saturating_add(SETTLE_BOUND);
        Poll::Pending
    }

    fn cancel(&mut self) {}
}

impl EquipmentMachine {
    fn receipt(&self) -> EquipmentReceipt {
        EquipmentReceipt {
            changed: self.changed,
        }
    }

    /// Clears the pending change once it shows in the worn list. `Some` ends the
    /// poll: `Pending` while the change is unsettled, or a failure past the bound.
    fn settle_pending(
        &mut self,
        id: i32,
        worn: &[ItemView],
        cx: &ActionContext<'_>,
    ) -> Option<Poll<Result<EquipmentReceipt, ActionError>>> {
        let landed = match self.request {
            EquipmentRequest::Wear { .. } => worn.iter().any(|row| row.def.id == id),
            EquipmentRequest::Unequip { .. } | EquipmentRequest::Strip { .. } => {
                !worn.iter().any(|row| row.def.id == id)
            }
        };
        if landed {
            self.pending_id = None;
            self.attempts = 0;
            self.changed = self.changed.saturating_add(1);
            None
        } else if cx.active_now() >= self.deadline {
            if self.attempts < MAX_ATTEMPTS {
                self.attempts = self.attempts.saturating_add(1);
                self.pending_id = None;
                api::host_log!(
                    api::hostlog::Category::ScriptLifecycle,
                    api::hostlog::Level::Info,
                    "equipment-retry id={id} attempt={}/{MAX_ATTEMPTS}",
                    self.attempts,
                );
                None
            } else {
                Some(Poll::Ready(Err(ActionError::Failed(Arc::from(
                    "equipment change did not settle",
                )))))
            }
        } else {
            Some(Poll::Pending)
        }
    }

    /// Starts the change the request asks for. `Ready(Ok(None))` means the worn
    /// state already matches; `Ready(Ok(Some(id)))` means the change was emitted
    /// and must settle.
    fn request_change(
        &self,
        worn: &[ItemView],
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<Option<i32>, ActionError>> {
        match &self.request {
            EquipmentRequest::Wear { id, name } => {
                if worn.iter().any(|row| row.def.id == *id) {
                    return Poll::Ready(Ok(None));
                }
                // 289 accepts inventory OPHELD with the bank open: OpHeldHandler.ts:54-56
                // runs content/scripts/interface_bank/scripts/bank.rs2:16, then
                // content/scripts/player/scripts/equip.rs2:1 equips on that same packet.
                let held_slot = held_slot(cx, *id);
                let Some(held_slot) = held_slot else {
                    return Poll::Ready(Err(ActionError::Failed(Arc::from(
                        "equipment item is not held",
                    ))));
                };
                std::task::ready!(defer_budget(cx.emit(InteractReq::Wear {
                    name: name.to_string(),
                    id: Some(*id),
                    slot: Some(held_slot),
                })))?;
                Poll::Ready(Ok(Some(*id)))
            }
            EquipmentRequest::Unequip { id, name } => {
                if !worn.iter().any(|row| row.def.id == *id) {
                    return Poll::Ready(Ok(None));
                }
                std::task::ready!(defer_budget(cx.emit(InteractReq::Unequip {
                    name: name.to_string(),
                })))?;
                Poll::Ready(Ok(Some(*id)))
            }
            EquipmentRequest::Strip { keep } => {
                let Some(row) = worn
                    .iter()
                    .find(|row| row.count > 0 && !keep.contains(&row.def.id))
                else {
                    return Poll::Ready(Ok(None));
                };
                let Some(name) = row.def.name.clone() else {
                    return Poll::Ready(Ok(None));
                };
                std::task::ready!(defer_budget(cx.emit(InteractReq::Unequip { name })))?;
                Poll::Ready(Ok(Some(row.def.id)))
            }
        }
    }
}

/// The inventory slot of a held copy of item `id`, if one is held.
fn held_slot(cx: &ActionContext<'_>, id: i32) -> Option<i32> {
    let rows = cx.snapshot().inventory()?;
    rows.value
        .iter()
        .find(|row| row.def.id == id && row.count > 0)
        .map(|row| row.slot)
}
