//! The NPC dialogue context a bank access drives its teller and object chats
//! through, and the teller's NPC intent it reads from the stand.

use crate::bank::npc;
use crate::bank::ops;
use crate::interact::InteractReq;
use crate::native::{ActionContext, ActionError};
use crate::native_bank::deadline::BankDeadline;
use crate::native_bank::stand::BankStandAccess;
use std::sync::Arc;

pub(super) struct NativeNpcContext<'a, 'frame> {
    pub(super) cx: &'a mut ActionContext<'frame>,
    pub(super) deadline: &'a mut Option<BankDeadline>,
    /// The core emitted a request in this step.
    pub(super) sent: bool,
}

impl npc::Context for NativeNpcContext<'_, '_> {
    type Error = ActionError;

    fn bank_open(&self) -> bool {
        self.cx
            .snapshot()
            .bank_session()
            .is_some_and(|session| session.value.open)
    }

    fn bank_loaded(&self) -> bool {
        self.cx.snapshot().bank().is_some()
    }

    fn chat(&self) -> npc::Chat {
        let snapshot = self.cx.snapshot();
        let tick = self.cx.evidence().tick;
        match snapshot.chat_modal() {
            Some(chat) => npc::Chat {
                tick,
                modal: chat.value.root,
                can_continue: chat.value.continue_component_id >= 0,
            },
            None => npc::Chat {
                tick,
                modal: -1,
                can_continue: false,
            },
        }
    }

    fn banker(&self, name: &str, op: npc::NpcOp<'_>) -> Option<npc::Banker> {
        let snapshot = self.cx.snapshot();
        let here = snapshot.local_player()?.value.player.network;
        let npcs = snapshot.npcs()?;
        let (banker, action) = npc::banker_scan(npcs.value, here, name, op)?;
        Some(npc::Banker {
            name: banker.name.as_ref()?.clone(),
            action: action.to_owned(),
            index: i32::try_from(banker.index).ok()?,
        })
    }

    fn choice(&self, choose: &str) -> Option<i32> {
        self.cx
            .snapshot()
            .chat_options()?
            .value
            .iter()
            .position(|option| npc::option_matches(&option.text, choose))
            .and_then(|index| i32::try_from(index + 1).ok())
    }

    fn arm(&mut self, millis: u64) {
        let ticks = ops::observed_ticks_for_millis(millis);
        *self.deadline = Some(BankDeadline::after(self.cx.evidence().tick, ticks));
    }

    fn expired(&mut self) -> bool {
        (*self.deadline).is_some_and(|deadline| deadline.reached(self.cx.evidence().tick))
    }

    fn emit(&mut self, request: InteractReq) -> Result<(), Self::Error> {
        self.cx.emit(request)?;
        self.sent = true;
        Ok(())
    }
}

pub(super) fn npc_intent(access: &BankStandAccess) -> Result<npc::Intent<'_>, ActionError> {
    let declared = access.bank.definition.and_then(|definition| definition.npc);
    let name: &str = match declared {
        Some(npc) => npc.name,
        None => access.name.as_deref().unwrap_or(""),
    };
    if name.trim().is_empty() {
        return Err(ActionError::Unavailable(Arc::from(
            "bank teller has no declared or packed NPC name",
        )));
    }
    let op = match declared {
        Some(npc) if !npc.op.trim().is_empty() => npc::NpcOp::Name(npc.op),
        Some(_) => {
            return Err(ActionError::Unavailable(Arc::from(
                "bank teller has no declared NPC operation",
            )));
        }
        None if access.stand_op > 0 => npc::NpcOp::Index(access.stand_op),
        None => {
            return Err(ActionError::Unavailable(Arc::from(
                "bank teller has no packed NPC action index",
            )));
        }
    };
    let choose: &str = match access
        .bank
        .definition
        .and_then(|definition| definition.choose)
    {
        Some(choose) => choose,
        None => access.choose.as_deref().unwrap_or(""),
    };
    Ok(npc::Intent { name, op, choose })
}
