//! Starting a bank row's transaction and its after-open steps.

use super::*;
use crate::bank::ops::NoteIntent;
use crate::bank::request::{
    BankSeatArgs, BankSeatOperation, BANK_NEAREST_HOOK_DEPOSIT, DEPOSIT_MATCH_HOOK_MATCH, HOOK_LOG,
};
use crate::bank::seat_transfer::{TransferArgs, TransferValue};
use crate::native::{ActionContext, ActionError};
use serde_json::{json, Value};

impl BankRow {
    pub(super) fn transfer_args(
        &self,
        request: BankSeatArgs,
        note_intent: NoteIntent,
        common_casket_id: Option<i32>,
    ) -> TransferArgs {
        TransferArgs {
            request,
            hooks: Arc::clone(&self.hooks),
            note_intent,
            matcher_hook: if self.trip.is_some() {
                "deposit"
            } else {
                "match"
            },
            matcher_with_id: self.trip.is_none(),
            common_junk: self.trip.as_ref().is_some_and(|trip| trip.common_junk),
            common_casket_id,
        }
    }

    pub(super) fn after_open(&mut self, ready: bool) -> Option<Value> {
        if let Some(Task::Purge(purge)) = &mut self.task {
            if purge.stage == PurgeStage::Opening {
                if !ready {
                    let log = purge.log;
                    self.job = log_then(
                        log,
                        "start purge: could not open bank — leaving pack as-is".into(),
                        Job::Settled(json!(false)),
                    );
                    return None;
                }
                purge.stage = PurgeStage::Depositing;
                let mut request = BankSeatArgs::new(BankSeatOperation::DepositKeep);
                request.keep_names.clone_from(&purge.keep);
                self.job = Job::Start(request);
                return None;
            }
        }
        let Some(trip) = self.trip.as_ref().filter(|_| ready) else {
            return Some(json!(ready));
        };
        let operation = if trip.hooks_present & BANK_NEAREST_HOOK_DEPOSIT != 0 {
            Some(BankSeatOperation::DepositMatch)
        } else if trip.deposit_all {
            Some(BankSeatOperation::DepositAll)
        } else {
            None
        };
        self.job = match operation {
            Some(operation) => {
                let mut request = BankSeatArgs::new(operation);
                request.hooks_present = if operation == BankSeatOperation::DepositMatch {
                    DEPOSIT_MATCH_HOOK_MATCH
                } else {
                    0
                };
                Job::Start(request)
            }
            None => Job::AfterDeposit { asked: false },
        };
        None
    }

    /// The first poll of a bank task: decide from the posted facts, then hand
    /// the shared open/transfer jobs their typed requests.
    pub(super) fn start_task(&mut self, request: BankSeatArgs, cx: &ActionContext<'_>) -> Job {
        let log = request.hooks_present & HOOK_LOG != 0;
        match request.operation {
            BankSeatOperation::PurgePack => self.start_purge(request, cx, log),
            BankSeatOperation::WithdrawCoins => self.start_withdraw_coins(request, cx, log),
            BankSeatOperation::Pace => Job::Pace { accepted: None },
            BankSeatOperation::BackpackReady => Job::Backpack(BackpackWait {
                expected: request.expected_pack,
                log,
                matching: false,
                started_tick: None,
            }),
            _ => Job::Start(request),
        }
    }

    /// `PurgePack`: bank every junk stack, keeping the named ones.
    fn start_purge(&mut self, request: BankSeatArgs, cx: &ActionContext<'_>, log: bool) -> Job {
        let snapshot = cx.snapshot();
        let junk = purge_junk(snapshot, &request.keep_names);
        if junk == 0 {
            return Job::Settled(json!(true));
        }
        let keep = if request.keep_names.is_empty() {
            "none".to_owned()
        } else {
            request.keep_names.join(", ")
        };
        let message = format!("start purge: banking {junk} stack(s) (keep: {keep})");
        let mut open = BankSeatArgs::new(BankSeatOperation::Open);
        open.stand = request.stand;
        open.destination = request.destination;
        open.object_access = request.object_access;
        open.prefer_nearby = request.prefer_nearby;
        open.obstacles = request.obstacles;
        open.hooks_present = if log { HOOK_LOG } else { 0 };
        self.task = Some(Task::Purge(Purge {
            keep: request.keep_names,
            log,
            stage: PurgeStage::Opening,
        }));
        log_then(log, message, Job::Start(open))
    }

    /// `WithdrawCoins`: top the pack up to the wanted coin count from the bank.
    fn start_withdraw_coins(
        &mut self,
        request: BankSeatArgs,
        cx: &ActionContext<'_>,
        log: bool,
    ) -> Job {
        let snapshot = cx.snapshot();
        let coin = request.item_name.unwrap_or_else(|| "Coins".into());
        let need = request.quantity.unwrap_or(0);
        let held = i64::from(count_named(
            snapshot.inventory().map_or(&[][..], |pack| pack.value),
            &coin,
        ));
        let take = need.saturating_sub(held).max(0);
        if take <= 0 {
            return Job::Settled(json!(true));
        }
        let open = snapshot
            .bank_session()
            .is_some_and(|session| session.value.open);
        if !open {
            return Job::Settled(json!(false));
        }
        let banked = i64::from(
            snapshot
                .bank()
                .map_or(0, |rows| count_named(rows.value, &coin)),
        );
        if banked <= 0 {
            return log_then(
                log,
                format!("acquire: no coins in bank (need {need}gp)"),
                Job::Settled(json!(false)),
            );
        }
        let amount = take.min(banked).min(i64::from(i32::MAX));
        self.begin_coin_withdraw(coin, need, held, amount, log)
    }

    /// Records the coin task and starts the bank withdrawal of `amount`.
    fn begin_coin_withdraw(
        &mut self,
        coin: String,
        need: i64,
        held: i64,
        amount: i64,
        log: bool,
    ) -> Job {
        let mut withdraw = BankSeatArgs::new(BankSeatOperation::WithdrawDelta);
        withdraw.item_name = Some(coin.clone());
        withdraw.quantity = Some(amount);
        self.task = Some(Task::Coins(Coins {
            target: need.min(held.saturating_add(amount)),
            coin,
        }));
        log_then(
            log,
            format!("acquire: withdraw {amount}gp"),
            Job::Start(withdraw),
        )
    }

    /// A finished transfer inside a task: continue the transaction, or
    /// `None` when this row has no task.
    pub(super) fn task_transfer_done(
        &mut self,
        result: Result<TransferValue, ActionError>,
        cx: &ActionContext<'_>,
    ) -> Option<Result<Job, ActionError>> {
        match self.task.as_mut()? {
            Task::Purge(purge) => match purge.stage {
                PurgeStage::Opening => Some(Err(ActionError::Stale)),
                PurgeStage::Depositing => {
                    if let Err(error) = result {
                        return Some(Err(error));
                    }
                    // Upstream ignores the close result (`Banking.ts:101`).
                    purge.stage = PurgeStage::Closing;
                    Some(Ok(Job::Start(BankSeatArgs::new(BankSeatOperation::Close))))
                }
                PurgeStage::Closing => {
                    let left = purge_junk(cx.snapshot(), &purge.keep);
                    let (message, clean) = if left > 0 {
                        (
                            format!(
                                "start purge: still holding {left} junk stack(s) after deposit"
                            ),
                            false,
                        )
                    } else {
                        ("start purge: pack cleared".to_owned(), true)
                    };
                    Some(Ok(log_then(purge.log, message, Job::Settled(json!(clean)))))
                }
            },
            Task::Coins(coins) => match result {
                Err(error) => Some(Err(error)),
                Ok(TransferValue::Bool(true)) => {
                    let held = cx
                        .snapshot()
                        .inventory()
                        .map_or(0, |pack| count_named(pack.value, &coins.coin));
                    Some(Ok(Job::Settled(json!(i64::from(held) >= coins.target))))
                }
                Ok(_) => Some(Ok(Job::Settled(json!(false)))),
            },
        }
    }
}
