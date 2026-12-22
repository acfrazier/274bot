//! Bank operation dispatch: builds the opening core for each operation and polls it.

use super::access::{default_access, AccessOpen};
use super::banking::{BankingOpen, BankingPhase};
use super::booth::{BoothMode, BoothOpen};
use super::npc_open::NpcOpen;
use super::object::ObjectOpen;
use super::selector::{no_candidate_selection, SelectionResult, SelectorCore};
use super::*;
use crate::bank::request::{BankSeatOperation, HOOK_LOG};
use crate::native::{ActionContext, ActionError, NativeMachine, PrereqAllow};
use std::sync::Arc;
use std::task::Poll;

pub(super) fn immediate_false() -> Core {
    Core::Immediate(OpeningValue::Bool(false))
}

pub(super) fn no_candidate_core() -> Core {
    Core::Immediate(OpeningValue::Selected {
        bank: None,
        selected: no_candidate_selection(),
    })
}

pub(super) fn select_core(
    args: &OpeningArgs,
    cx: &mut ActionContext<'_>,
) -> Result<Core, ActionError> {
    Ok(
        match SelectorCore::begin(
            Arc::clone(&args.facts),
            args.preferences,
            args.request.stand,
            args.request.allow_wilderness,
            true,
            cx,
        )? {
            Some(select) => Core::Select(Box::new(select)),
            None => no_candidate_core(),
        },
    )
}

pub(super) fn access_core(args: &mut OpeningArgs) -> Result<Core, ActionError> {
    let request = &mut args.request;
    Ok(match request.operation {
        BankSeatOperation::OpenBooth => Core::Booth(Box::new(BoothOpen::new(
            BoothMode::Booth,
            request.stand,
            request.object_access.take(),
        ))),
        BankSeatOperation::OpenNearest => match request.object_access.take() {
            Some(access) => Core::Booth(Box::new(BoothOpen::new(
                BoothMode::Named,
                None,
                Some(access),
            ))),
            None => immediate_false(),
        },
        BankSeatOperation::OpenNearestWorld | BankSeatOperation::Open => {
            Core::Banking(Box::new(banking_core(args)))
        }
        BankSeatOperation::OpenObject => open_object_core(request),
        BankSeatOperation::OpenNpc => open_npc_core(request),
        BankSeatOperation::OpenAccess => Core::Access(Box::new(request_access(request))),
        _ => return Err(unavailable_operation()),
    })
}

fn open_object_core(request: &mut BankSeatArgs) -> Core {
    request
        .object_access
        .take()
        .map_or_else(immediate_false, |access| {
            Core::Access(Box::new(AccessOpen::Object(ObjectOpen::new(access))))
        })
}

fn open_npc_core(request: &mut BankSeatArgs) -> Core {
    request
        .npc_access
        .take()
        .map_or_else(immediate_false, |access| {
            Core::Access(Box::new(AccessOpen::Npc(NpcOpen::new(access))))
        })
}

fn request_access(request: &mut BankSeatArgs) -> AccessOpen {
    let object = request
        .object_access
        .take()
        .or_else(|| request.fallback_access.take());
    AccessOpen::new(request.npc_access.take(), object, || {
        default_access(api::domain::BANK_BOOTH_NAME, api::domain::BANK_QUICK_ACTION)
    })
}

pub(super) fn unavailable_operation() -> ActionError {
    ActionError::Unavailable(Arc::from("bank opening operation unavailable"))
}

pub(super) fn banking_core(args: &mut OpeningArgs) -> BankingOpen {
    let mut open = BankingOpen::new(&mut args.request, args.preferences);
    if args.selection_refused {
        open.phase = BankingPhase::Access(open.default_access());
    }
    open
}

impl Opening {
    pub(super) fn poll_core(
        &mut self,
        cx: &mut ActionContext<'_>,
    ) -> Poll<Result<OpeningValue, ActionError>> {
        match &mut self.core {
            Core::Immediate(value) => Poll::Ready(Ok(value.clone())),
            Core::Booth(open) => map_bool(open.poll(cx, &mut self.log, self.log_enabled)),
            Core::Access(open) => map_bool(open.poll(cx, &mut self.log, self.log_enabled)),
            Core::Banking(open) => {
                map_bool(open.poll(cx, &self.facts, &mut self.log, self.log_enabled))
            }
            Core::Select(select) => select_output(select.poll(cx)),
        }
    }
}

pub(super) fn select_output(
    poll: Poll<Result<Option<SelectionResult>, ActionError>>,
) -> Poll<Result<OpeningValue, ActionError>> {
    match poll {
        Poll::Pending => Poll::Pending,
        Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        Poll::Ready(Ok(selection)) => {
            let (bank, selected) = selection.map_or_else(
                || (None, no_candidate_selection()),
                |selection| (Some(selection.bank), selection.selected),
            );
            Poll::Ready(Ok(OpeningValue::Selected { bank, selected }))
        }
    }
}

pub(super) fn map_bool(
    poll: Poll<Result<bool, ActionError>>,
) -> Poll<Result<OpeningValue, ActionError>> {
    match poll {
        Poll::Pending => Poll::Pending,
        Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        Poll::Ready(Ok(value)) => Poll::Ready(Ok(OpeningValue::Bool(value))),
    }
}

impl NativeMachine for Opening {
    type Args = OpeningArgs;
    type Output = OpeningValue;

    fn begin(mut args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let log_enabled = args.request.hooks_present & HOOK_LOG != 0;
        let core = match args.request.operation {
            BankSeatOperation::Select if args.selection_refused => no_candidate_core(),
            BankSeatOperation::Select => select_core(&args, cx)?,
            _ => access_core(&mut args)?,
        };
        Ok(Self {
            core,
            facts: args.facts,
            hooks: args.hooks,
            log: LogCall::default(),
            log_enabled,
        })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        match self.log.poll(&self.hooks) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(())) => self.poll_core(cx),
        }
    }
}

impl Opening {
    pub(crate) fn prereq_allow(&self, cx: &ActionContext<'_>) -> Option<PrereqAllow> {
        match &self.core {
            Core::Select(select) => select.prereq_allow(cx),
            Core::Banking(banking) => banking.prereq_allow(cx),
            Core::Immediate(_) | Core::Booth(_) | Core::Access(_) => None,
        }
    }
}
