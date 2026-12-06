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

pub(super) fn object_access(access: &BankSeatObjectAccess) -> ObjectAccess {
    ObjectAccess {
        name: access.name.clone(),
        op: access.op.clone(),
        open_first: match (&access.open_first_name, &access.open_first_op) {
            (Some(name), Some(op)) => Some((name.clone(), op.clone())),
            _ => None,
        },
    }
}

pub(super) fn object_selector(access: &BankSeatObjectAccess) -> ObjectAccess {
    ObjectAccess {
        name: access.name.clone(),
        op: access.op.clone(),
        open_first: None,
    }
}

pub(super) fn npc_access(access: &BankSeatNpcAccess) -> NpcAccessArgs {
    NpcAccessArgs {
        name: access.name.clone(),
        op: access.op.clone(),
        choose: access.choose.clone().unwrap_or_default(),
    }
}

pub(super) fn default_access(name: &str, op: &str) -> ObjectAccess {
    ObjectAccess {
        name: name.to_owned(),
        op: op.to_owned(),
        open_first: None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ObjectAccess {
    pub(super) name: String,
    pub(super) op: String,
    pub(super) open_first: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NpcAccessArgs {
    pub(super) name: String,
    pub(super) op: String,
    pub(super) choose: String,
}

pub(super) struct AccessOpen {
    pub(super) inner: AccessMachine,
}

pub(super) enum AccessMachine {
    Object(ObjectOpen),
    Npc(NpcOpen),
}

impl AccessOpen {
    pub(super) fn new(
        npc: Option<NpcAccessArgs>,
        object: Option<ObjectAccess>,
        fallback: Option<ObjectAccess>,
        default: ObjectAccess,
    ) -> Self {
        let inner = match npc {
            Some(npc) => AccessMachine::Npc(NpcOpen::new(npc)),
            None => AccessMachine::Object(ObjectOpen::new(object.or(fallback).unwrap_or(default))),
        };
        Self { inner }
    }

    pub(super) fn poll(
        &mut self,
        cx: &mut ActionContext<'_>,
        log: &mut LogCall,
        log_enabled: bool,
    ) -> Poll<Result<bool, ActionError>> {
        match &mut self.inner {
            AccessMachine::Object(open) => open.poll(cx, log, log_enabled),
            AccessMachine::Npc(open) => open.poll(cx, log, log_enabled),
        }
    }
}
