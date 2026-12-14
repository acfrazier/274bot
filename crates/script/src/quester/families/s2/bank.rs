//! Bank and bank-memory compiled steps.

use super::*;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(super) enum BankOp {
    Scan,
    Withdraw,
    Deposit,
    DepositAll,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(in crate::quester::families) struct BankArgs {
    /// Bank action to perform.
    pub(super) op: BankOp,
    /// Bank selector: `quest_bank` or `nearest`; omitted uses the Path bank.
    #[serde(default)]
    pub(super) at: Option<String>,
    /// Item quantities for withdraw/deposit operations.
    #[serde(default)]
    pub(super) items: Vec<ItemQty>,
    /// Symbolic items to retain on `deposit_all`.
    #[serde(default)]
    pub(super) keep: Vec<String>,
    /// Raw item ids to retain on `deposit_all`.
    #[serde(default)]
    pub(super) keep_ids: Vec<i32>,
    /// Allow a partial result when requested bank operations cannot complete.
    #[serde(default)]
    pub(super) partial_ok: bool,
}

pub(in crate::quester::families) fn compile_bank(
    args: BankArgs,
    cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if args
        .at
        .as_deref()
        .is_some_and(|at| at != "quest_bank" && at != "nearest")
    {
        return Err(CompileError::code("invalid-bank-target"));
    }
    let mut actions = Vec::new();
    match args.op {
        BankOp::Scan => actions.push(BankAction::Scan),
        BankOp::Withdraw => {
            if args.items.is_empty() {
                return Err(CompileError::code("bank-items-empty"));
            }
            for row in args.items {
                if row.qty < 1 {
                    return Err(CompileError::code("invalid-bank-quantity"));
                }
                actions.push(BankAction::Withdraw {
                    item: item(cx, &row.obj)?,
                    qty: row.qty,
                });
            }
        }
        BankOp::Deposit => {
            if args.items.is_empty() {
                return Err(CompileError::code("bank-items-empty"));
            }
            for row in args.items {
                actions.push(BankAction::Deposit {
                    item: item(cx, &row.obj)?,
                });
            }
        }
        BankOp::DepositAll => {
            actions.push(BankAction::DepositAll {
                keep: compile_deposit_keep(args.keep_ids, args.keep, cx)?,
            });
        }
    }
    let (bank, bank_required) = resolve_bank_target(args.at.as_deref(), cx);
    Ok(Arc::new(BankPlan {
        bank,
        bank_required,
        actions: Arc::from(actions),
        partial_ok: args.partial_ok,
    }))
}

fn compile_deposit_keep(
    keep_ids: Vec<i32>,
    keep_aliases: Vec<String>,
    cx: &CompileContext<'_>,
) -> Result<Arc<[i32]>, CompileError> {
    let mut keep = cx.keep_ids.to_vec();
    for id in keep_ids {
        if !keep.contains(&id) {
            keep.push(id);
        }
    }
    for alias in keep_aliases {
        let id = item(cx, &alias)?.id;
        if !keep.contains(&id) {
            keep.push(id);
        }
    }
    Ok(Arc::from(keep))
}

pub(super) struct BankPlan {
    pub(super) bank: Option<api::named_banks::NamedBank>,
    pub(super) bank_required: bool,
    pub(super) actions: Arc<[BankAction]>,
    pub(super) partial_ok: bool,
}
impl StepPlan for BankPlan {
    fn anchor(&self) -> Option<WorldTile> {
        self.bank.map(|bank| bank.tile)
    }

    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        if self
            .actions
            .iter()
            .all(|action| matches!(action, BankAction::Scan))
            && cx.tick.cx.snapshot().stock().banked_origin() != Origin::Unknown
        {
            return Ok(Box::new(KnownScan));
        }
        let request = AcquireRequest::bank_actions(
            self.bank,
            crate::acquire::BankSequence {
                required: self.bank_required,
                partial_ok: self.partial_ok,
            },
            Arc::clone(&self.actions),
            cx.required_after,
        );
        Ok(Box::new(BankStepRun {
            run: AcquireRun::new(request, AcquirePlan::authored(), cx.banks, &cx.tick.cx),
        }))
    }
    fn settle_timeout(&self) -> Duration {
        Duration::from_secs(12)
    }
}

/// `bank {op: scan}` with a known memory: nothing to learn, no trip.
pub(super) struct KnownScan;
impl StepRun for KnownScan {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: Some(Arc::new(BankReceipt {
                complete: true,
                deposited: 0,
            }) as Arc<dyn FamilyReceipt>),
        }))
    }
    fn cancel(&mut self, _actions: &mut NativeActions) {}
}

pub(super) struct BankStepRun {
    pub(super) run: AcquireRun,
}
impl StepRun for BankStepRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        match self.run.poll(cx.tick, OpenGate::Open) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(AcquireOutcome::Done(receipt))) => {
                let bank = receipt.last_bank.unwrap_or(BankReceipt {
                    complete: receipt.complete,
                    deposited: receipt.deposited,
                });
                Poll::Ready(Ok(StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: Some(Arc::new(bank) as Arc<dyn FamilyReceipt>),
                }))
            }
            Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => Poll::Ready(Err(
                ActionError::Unavailable(Arc::from("authored bank stage requested a child")),
            )),
        }
    }
    fn cancel(&mut self, actions: &mut NativeActions) {
        self.run.cancel(actions);
    }
    fn transfer_in_flight(&self) -> bool {
        self.run.transfer_in_flight()
    }

    fn interrupt_transfer(&mut self, actions: &mut NativeActions) {
        self.run.interrupt_transfer(actions);
    }
}
