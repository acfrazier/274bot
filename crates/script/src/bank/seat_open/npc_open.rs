//! NPC-dialogue opening: drives the shared `npc` step machine against the native snapshot.

use super::log::LogCall;
use super::timing::{bank_state, TickBound};
use super::*;
use crate::bank::npc;
use crate::interact::InteractReq;

pub(super) struct NpcOpen {
    pub(super) args: BankSeatNpcAccess,
    pub(super) core: npc::NpcAccess,
    pub(super) deadline: Option<TickBound>,
}

impl NpcOpen {
    pub(super) fn new(args: BankSeatNpcAccess) -> Self {
        Self {
            args,
            core: npc::NpcAccess::new(),
            deadline: None,
        }
    }

    pub(super) fn poll(
        &mut self,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<bool, ActionError>> {
        loop {
            let intent = npc::Intent {
                name: &self.args.name,
                op: npc::NpcOp::Name(&self.args.op),
                choose: self.args.choose.as_deref().unwrap_or_default(),
            };
            let mut context = NativeNpcContext {
                cx,
                deadline: &mut self.deadline,
            };
            match self.core.step(intent, &mut context) {
                Ok(npc::Step::Wait) => return Poll::Pending,
                Ok(npc::Step::Done(value)) => return Poll::Ready(Ok(value)),
                Ok(npc::Step::Note(note)) => {
                    if log_enabled {
                        log.queue(note.message(&self.args.name), true);
                        return Poll::Pending;
                    }
                }
                Err(ActionError::BudgetExhausted) => return Poll::Pending,
                Err(error) => return Poll::Ready(Err(error)),
            }
        }
    }
}

pub(super) struct NativeNpcContext<'a, 'frame> {
    pub(super) cx: &'a mut ActionContext<'frame>,
    pub(super) deadline: &'a mut Option<TickBound>,
}

impl npc::Context for NativeNpcContext<'_, '_> {
    type Error = ActionError;

    fn bank_open(&self) -> bool {
        bank_state(self.cx).0
    }

    fn bank_loaded(&self) -> bool {
        bank_state(self.cx).1
    }

    fn chat(&self) -> npc::Chat {
        let snapshot = self.cx.snapshot();
        npc::Chat {
            tick: self.cx.evidence().tick,
            modal: snapshot.chat_modal().map_or(-1, |modal| modal.value.root),
            can_continue: snapshot
                .chat_continue()
                .is_some_and(|continue_id| continue_id.value >= 0),
        }
    }

    fn banker(&self, name: &str, op: npc::NpcOp<'_>) -> Option<npc::Banker> {
        let snapshot = self.cx.snapshot();
        let here = snapshot.local_player()?.value.player.network;
        let npcs = snapshot.npcs()?.value;
        let (row, action) = npc::banker_scan(npcs, here, name, op)?;
        Some(npc::Banker {
            name: row.name.as_deref()?.to_owned(),
            action: action.to_owned(),
            index: i32::try_from(row.index).ok()?,
        })
    }

    fn choice(&self, choose: &str) -> Option<i32> {
        npc::choice_index(
            self.cx
                .snapshot()
                .chat_options()
                .map(|options| options.value),
            choose,
        )
    }

    fn arm(&mut self, millis: u64) {
        *self.deadline = Some(TickBound::new(self.cx, millis));
    }

    fn expired(&mut self) -> bool {
        self.deadline
            .is_some_and(|deadline| deadline.reached(self.cx))
    }

    fn emit(&mut self, request: InteractReq) -> Result<(), Self::Error> {
        self.cx.emit(request).map(|_| ())
    }
}
