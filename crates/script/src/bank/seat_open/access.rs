//! Access descriptors for bank objects and NPC openers, and the access machine.

use super::log::LogCall;
use super::npc_open::NpcOpen;
use super::object::ObjectOpen;
use super::*;

pub(super) fn lower_eq(left: &str, right: &str) -> bool {
    left.chars()
        .flat_map(char::to_lowercase)
        .eq(right.chars().flat_map(char::to_lowercase))
}

pub(super) fn default_access(name: &str, op: &str) -> BankSeatObjectAccess {
    BankSeatObjectAccess::new(name.into(), op.into(), None, None)
}

pub(super) enum AccessOpen {
    Object(ObjectOpen),
    Npc(NpcOpen),
}

impl AccessOpen {
    pub(super) fn new(
        npc: Option<BankSeatNpcAccess>,
        object: Option<BankSeatObjectAccess>,
        default: impl FnOnce() -> BankSeatObjectAccess,
    ) -> Self {
        match npc {
            Some(npc) => Self::Npc(NpcOpen::new(npc)),
            None => Self::Object(ObjectOpen::new(object.unwrap_or_else(default))),
        }
    }

    pub(super) fn poll(
        &mut self,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<bool, ActionError>> {
        match self {
            Self::Object(open) => open.poll(cx, log, log_enabled),
            Self::Npc(open) => open.poll(cx, log, log_enabled),
        }
    }
}
