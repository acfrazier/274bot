//! One-verb native machines: each runs the shared [`BankMachine`] for its request.

use super::machine::BankMachine;
use super::request::{BankAction, BankReceipt, BankRequest, DepositArgs, OpenArgs, WithdrawArgs};
use crate::native::{ActionContext, ActionError, NativeMachine};
use std::task::Poll;

/// Maps a finished bank receipt to the verb's output, keeping the wait and error.
fn map_receipt<T>(
    poll: Poll<Result<BankReceipt, ActionError>>,
    output: impl FnOnce(BankReceipt) -> T,
) -> Poll<Result<T, ActionError>> {
    poll.map(|result| result.map(output))
}

pub struct Open {
    core: BankMachine,
}

impl NativeMachine for Open {
    type Args = OpenArgs;
    type Output = ();

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let bank = args.access.bank;
        let core = BankMachine::begin(
            BankRequest {
                bank: Some(bank),
                action: BankAction::OpenStand {
                    access: args.access,
                },
                partial_ok: false,
                access: None,
            },
            cx,
        )?;
        Ok(Self { core })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        map_receipt(self.core.poll(cx), |_| ())
    }

    fn cancel(&mut self) {
        self.core.cancel();
    }
}

pub struct Deposit {
    core: BankMachine,
}

impl NativeMachine for Deposit {
    type Args = DepositArgs;
    type Output = u32;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let core = BankMachine::begin(
            BankRequest {
                bank: None,
                action: BankAction::DepositProducts {
                    products: args.products,
                    keep: args.keep,
                },
                partial_ok: false,
                access: args.access,
            },
            cx,
        )?;
        Ok(Self { core })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        map_receipt(self.core.poll(cx), |receipt| receipt.deposited)
    }

    fn cancel(&mut self) {
        self.core.cancel();
    }
    fn interrupt(&mut self) {
        self.core.interrupt();
    }
}

impl Deposit {
    pub(crate) fn transfer_in_flight(&self) -> bool {
        self.core.transfer_in_flight()
    }
}

pub struct Withdraw {
    core: BankMachine,
}

impl NativeMachine for Withdraw {
    type Args = WithdrawArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let core = BankMachine::begin(
            BankRequest {
                bank: None,
                action: BankAction::WithdrawTo {
                    withdrawals: args.withdrawals,
                },
                partial_ok: false,
                access: args.access,
            },
            cx,
        )?;
        Ok(Self { core })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        map_receipt(self.core.poll(cx), |receipt| receipt.complete)
    }

    fn interrupt(&mut self) {
        self.core.interrupt();
    }

    fn cancel(&mut self) {
        self.core.cancel();
    }
}

pub struct Close {
    core: BankMachine,
}

impl NativeMachine for Close {
    type Args = ();
    type Output = ();

    fn begin(_: Self::Args, cx: &mut ActionContext<'_>) -> Result<Self, ActionError> {
        let core = BankMachine::begin(
            BankRequest {
                bank: None,
                action: BankAction::Close,
                partial_ok: false,
                access: None,
            },
            cx,
        )?;
        Ok(Self { core })
    }

    fn poll(&mut self, cx: &mut ActionContext<'_>) -> Poll<Result<Self::Output, ActionError>> {
        map_receipt(self.core.poll(cx), |_| ())
    }

    fn cancel(&mut self) {
        self.core.cancel();
    }
}
