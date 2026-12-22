//! One-time route-ranked bank scan for Quester preflight.
//!
//! Uses the exact `native_bank::Select` -> `Walk(access_tile, radius=0)` ->
//! `native_bank::Open` -> `native_bank::Close` sequence shared with `AcquireRun`.

use super::exec::walk_near;
use crate::native::walk::Walk;
use crate::native::{ActionError, ActionHandle, NativeTick, WalkBit, WalkOptions};
use crate::native_bank::{
    BankStandAccess, Close, Open, OpenArgs, Select, SelectArgs, SelectedBank,
};
use api::named_banks::{BankPreferences, NamedBankFacts};
use std::sync::Arc;
use std::task::Poll;

pub(super) enum ScanPoll {
    Working(&'static str),
    Done,
}

pub(super) enum BankScan {
    Select(ActionHandle<Select>),
    Walk {
        access: Arc<BankStandAccess>,
        walk: ActionHandle<Walk>,
    },
    ReadyOpen(Arc<BankStandAccess>),
    Open(ActionHandle<Open>),
    ReadyClose,
    Close(ActionHandle<Close>),
}

impl BankScan {
    pub(super) fn begin(
        banks: &Arc<NamedBankFacts>,
        walk_opts: WalkOptions,
        tick: &mut NativeTick<'_>,
    ) -> Result<Self, ActionError> {
        let Some(from) = tick.cx.snapshot().here().map(|h| h.value) else {
            return Err(ActionError::Unavailable(Arc::from(
                "player position unavailable for preflight bank scan",
            )));
        };
        let args = SelectArgs {
            facts: Arc::clone(banks),
            from,
            preferences: BankPreferences {
                use_mage_bank: walk_opts.allow_wilderness == WalkBit::Allow,
                use_zanaris_bank: false,
            },
            options: walk_opts,
            explicit: None,
            allow_air_fallback: false,
            return_to: None,
        };
        let handle = tick.actions.begin::<Select>(args, &mut tick.cx)?;
        Ok(Self::Select(handle))
    }

    pub(super) fn poll(
        &mut self,
        walk_opts: WalkOptions,
        tick: &mut NativeTick<'_>,
    ) -> Result<ScanPoll, ActionError> {
        match self {
            Self::Select(_) => self.poll_select(walk_opts, tick),
            Self::Walk { .. } => self.poll_walk(tick),
            Self::ReadyOpen(_) => self.try_begin_open(tick),
            Self::Open(_) => self.poll_open(tick),
            Self::ReadyClose => self.try_begin_close(tick),
            Self::Close(_) => self.poll_close(tick),
        }
    }

    fn poll_select(
        &mut self,
        walk_opts: WalkOptions,
        tick: &mut NativeTick<'_>,
    ) -> Result<ScanPoll, ActionError> {
        let Self::Select(handle) = self else {
            return Ok(ScanPoll::Done);
        };
        match tick.actions.poll(handle, &mut tick.cx) {
            Poll::Pending => Ok(ScanPoll::Working("Selecting nearest reachable bank...")),
            Poll::Ready(Ok(selected)) => self.enter_walk(selected, walk_opts, tick),
            Poll::Ready(Err(err)) => Err(err),
        }
    }

    fn poll_walk(&mut self, tick: &mut NativeTick<'_>) -> Result<ScanPoll, ActionError> {
        let Self::Walk { access, walk } = self else {
            return Ok(ScanPoll::Done);
        };
        match tick.actions.poll(walk, &mut tick.cx) {
            Poll::Pending => Ok(ScanPoll::Working(
                "Walking to bank for 1-time preflight scan...",
            )),
            Poll::Ready(Ok(_)) => {
                let access = Arc::clone(access);
                *self = Self::ReadyOpen(access);
                self.try_begin_open(tick)
            }
            Poll::Ready(Err(err)) => Err(err),
        }
    }

    fn poll_open(&mut self, tick: &mut NativeTick<'_>) -> Result<ScanPoll, ActionError> {
        let Self::Open(handle) = self else {
            return Ok(ScanPoll::Done);
        };
        match tick.actions.poll(handle, &mut tick.cx) {
            Poll::Pending => Ok(ScanPoll::Working("Scanning bank for preflight...")),
            Poll::Ready(Ok(())) => {
                *self = Self::ReadyClose;
                self.try_begin_close(tick)
            }
            Poll::Ready(Err(err)) => Err(err),
        }
    }

    fn poll_close(&mut self, tick: &mut NativeTick<'_>) -> Result<ScanPoll, ActionError> {
        let Self::Close(handle) = self else {
            return Ok(ScanPoll::Done);
        };
        match tick.actions.poll(handle, &mut tick.cx) {
            Poll::Pending => Ok(ScanPoll::Working("Closing bank after preflight scan...")),
            Poll::Ready(Ok(())) => Ok(ScanPoll::Done),
            Poll::Ready(Err(err)) => Err(err),
        }
    }

    fn try_begin_open(&mut self, tick: &mut NativeTick<'_>) -> Result<ScanPoll, ActionError> {
        if !tick.cx.may_continue_this_tick() {
            return Ok(ScanPoll::Working(
                "Opening bank for 1-time preflight scan...",
            ));
        }
        let Self::ReadyOpen(access) = self else {
            return Ok(ScanPoll::Working(
                "Opening bank for 1-time preflight scan...",
            ));
        };
        let access = Arc::clone(access);
        match tick
            .actions
            .begin::<Open>(OpenArgs { access }, &mut tick.cx)
        {
            Ok(open) => {
                *self = Self::Open(open);
                if tick.cx.may_continue_this_tick() {
                    return self.poll_open(tick);
                }
                Ok(ScanPoll::Working(
                    "Opening bank for 1-time preflight scan...",
                ))
            }
            Err(ActionError::BudgetExhausted) => Ok(ScanPoll::Working(
                "Opening bank for 1-time preflight scan...",
            )),
            Err(err) => Err(err),
        }
    }

    fn try_begin_close(&mut self, tick: &mut NativeTick<'_>) -> Result<ScanPoll, ActionError> {
        let bank_open = tick
            .cx
            .snapshot()
            .bank_session()
            .is_some_and(|s| s.value.open);
        if !bank_open {
            return Ok(ScanPoll::Done);
        }
        if !tick.cx.may_continue_this_tick() {
            return Ok(ScanPoll::Working("Closing bank after preflight scan..."));
        }
        match tick.actions.begin::<Close>((), &mut tick.cx) {
            Ok(close) => {
                *self = Self::Close(close);
                if tick.cx.may_continue_this_tick() {
                    return self.poll_close(tick);
                }
                Ok(ScanPoll::Working("Closing bank after preflight scan..."))
            }
            Err(ActionError::BudgetExhausted) => {
                Ok(ScanPoll::Working("Closing bank after preflight scan..."))
            }
            Err(err) => Err(err),
        }
    }

    fn enter_walk(
        &mut self,
        selected: SelectedBank,
        walk_opts: WalkOptions,
        tick: &mut NativeTick<'_>,
    ) -> Result<ScanPoll, ActionError> {
        let Some(access) = selected.access else {
            return Err(ActionError::Unavailable(Arc::from(
                "selected bank has no stand access",
            )));
        };
        let here = tick.cx.snapshot().here().map(|h| h.value);
        if here == Some(selected.access_tile) {
            *self = Self::ReadyOpen(access);
            return self.try_begin_open(tick);
        }
        let req = walk_near(selected.access_tile, 0, walk_opts, tick.cx.evidence());
        let walk = tick.actions.begin::<Walk>(req, &mut tick.cx)?;
        *self = Self::Walk { access, walk };
        Ok(ScanPoll::Working(
            "Walking to bank for 1-time preflight scan...",
        ))
    }
}

#[cfg(test)]
#[path = "bank_scan_tests.rs"]
mod tests;
