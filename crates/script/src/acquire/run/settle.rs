//! Settlement of the active bank operation and live-count frame planning.

use super::*;
use crate::acquire_dag_steps::stations::effective_allow_wilderness;
use api::game_data::SelectedGameData;

pub(super) struct LiveCounts<'a> {
    pub(super) stock: Stock<'a>,
    pub(super) rows: &'a [ItemView],
}

#[derive(Clone, Copy)]
pub(super) enum CountMode {
    Remembered,
    LiveBank,
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

impl Counts for LiveCounts<'_> {
    fn held(&self, id: i32) -> Option<i32> {
        self.stock.held(id)
    }
    fn worn(&self, id: i32) -> Option<i32> {
        self.stock.worn(id)
    }
    fn banked(&self, id: i32) -> Option<i32> {
        Some(
            self.rows
                .iter()
                .filter(|row| row.def.id == id)
                .fold(0_i32, |count, row| count.saturating_add(row.count.max(0))),
        )
    }
    fn banked_origin(&self) -> Origin {
        Origin::Session
    }
    fn bank_seen(&self) -> Option<BankSeen> {
        let observed_at_unix = self
            .stock
            .bank
            .and_then(|bank| bank.observed_at())
            .map_or_else(now_unix_secs, |at| at.unix_secs);
        Some(BankSeen {
            origin: Origin::Session,
            observed_at_unix,
            rows: u16::try_from(self.rows.iter().filter(|row| row.count > 0).count())
                .unwrap_or(u16::MAX),
            count: 0,
        })
    }
    fn free_slots(&self) -> Option<i32> {
        self.stock.free_slots()
    }
}

/// An open bank is fresher than remembered rows when a consumer chains requests.
pub(crate) fn plan_current(
    request: &AcquireRequest,
    cx: &ActionContext<'_>,
) -> Result<AcquireVerdict, ActionError> {
    let mode = if bank_open(cx) {
        CountMode::LiveBank
    } else {
        CountMode::Remembered
    };
    plan_frame(request, cx, None, mode)
}

/// Plan from the pack and the bank memory alone, whatever the bank modal shows.
pub(crate) fn plan_fresh(
    request: &AcquireRequest,
    cx: &ActionContext<'_>,
) -> Result<AcquireVerdict, ActionError> {
    plan_frame(request, cx, None, CountMode::Remembered)
}

/// Replan during a tick, preferring the pinned `SelectedGameData` of the frame.
pub(super) fn plan_tick(
    request: &AcquireRequest,
    tick: &NativeTick<'_>,
    mode: CountMode,
) -> Result<AcquireVerdict, ActionError> {
    plan_frame(request, &tick.cx, tick.frame().compiled().selected, mode)
}

/// A parked consumer reads only observed inventory, stats and session bank memory.
pub(crate) fn resolved_current(
    block: &AcquireBlock,
    request: &AcquireRequest,
    cx: &ActionContext<'_>,
) -> bool {
    let snapshot = cx.snapshot();
    let data = api::game_data::for_revision(cx.revision()).ok();
    let quests = dag::SnapshotQuests {
        data: data.as_deref(),
        statuses: snapshot.quest_statuses().map(|rows| rows.value),
    };
    let world = WorldFacts {
        data: data.as_deref(),
        owned_data: data.as_ref(),
        members: snapshot.world().is_some_and(|w| w.value.members),
        allow_wilderness: effective_allow_wilderness(request.walk, cx),
        wilderness: cx.wilderness(),
        stats: snapshot.stats().map_or(&[][..], |rows| rows.value),
        quests: Some(&quests),
        ..WorldFacts::default()
    };
    plan::resolved(block, request, &snapshot.stock(), world, cx.evidence().tick)
}

fn plan_frame(
    request: &AcquireRequest,
    cx: &ActionContext<'_>,
    pinned: Option<&SelectedGameData>,
    mode: CountMode,
) -> Result<AcquireVerdict, ActionError> {
    let snapshot = cx.snapshot();
    let owned = api::game_data::for_revision(cx.revision()).ok();
    if pinned.is_none() && owned.is_none() {
        return Err(ActionError::Unavailable(Arc::from(
            "selected game data unavailable for acquire replan",
        )));
    }
    let data = pinned.or(owned.as_deref());
    let quests = dag::SnapshotQuests {
        data,
        statuses: snapshot.quest_statuses().map(|rows| rows.value),
    };
    let world = WorldFacts {
        data,
        owned_data: owned.as_ref(),
        recipes: None,
        gather: None,
        members: snapshot.world().is_some_and(|w| w.value.members),
        allow_wilderness: effective_allow_wilderness(request.walk, cx),
        wilderness: cx.wilderness(),
        stats: snapshot.stats().map_or(&[][..], |rows| rows.value),
        quests: Some(&quests),
        protected_slots: unbankable_pack_slots(data, snapshot.inventory().map(|r| r.value)),
    };
    plan_with_mode(request, &snapshot, world, mode)
}

fn plan_with_mode(
    request: &AcquireRequest,
    snapshot: &api::snapshot::SnapshotView<'_>,
    world: WorldFacts<'_>,
    mode: CountMode,
) -> Result<AcquireVerdict, ActionError> {
    let stock = snapshot.stock();
    match mode {
        CountMode::LiveBank => {
            let rows = snapshot.bank().ok_or_else(|| {
                ActionError::Unavailable(Arc::from("bank item table unavailable"))
            })?;
            plan::plan(
                request,
                &LiveCounts {
                    stock,
                    rows: rows.value,
                },
                world,
            )
        }
        CountMode::Remembered => plan::plan(request, &stock, world),
    }
}

fn unbankable_pack_slots(data: Option<&SelectedGameData>, inv: Option<&[ItemView]>) -> u8 {
    let (Some(data), Some(rows)) = (data, inv) else {
        return 0;
    };
    let count = rows
        .iter()
        .filter(|row| row.count > 0 && super::super::unbankable_index(data, row).is_some())
        .count();
    u8::try_from(count.min(28)).unwrap_or(28)
}

pub(crate) fn bank_open(cx: &ActionContext<'_>) -> bool {
    cx.snapshot()
        .bank_session()
        .is_some_and(|session| session.value.open)
}

pub(super) fn withdrawn_count(action: &BankAction, stock: &Stock<'_>) -> i64 {
    match action {
        BankAction::Withdraw { item, .. } => i64::from(stock.held(item.id).unwrap_or(0)),
        BankAction::WithdrawAny { items, .. } => items
            .iter()
            .map(|item| i64::from(stock.held(item.id).unwrap_or(0)))
            .sum(),
        BankAction::WithdrawTo { withdrawals } => withdrawals
            .iter()
            .map(|item| i64::from(stock.held(item.id).unwrap_or(0)))
            .sum(),
        _ => 0,
    }
}

impl AcquireRun {
    /// Poll the active operation and settle what it reports. The run has no
    /// active operation once the settlement leaves none pending.
    pub(super) fn poll_active(
        &mut self,
        tick: &mut NativeTick<'_>,
    ) -> Poll<Result<(), ActionError>> {
        match std::mem::take(&mut self.active) {
            Active::None => {}
            Active::Select(select) => self.poll_select(select, tick)?,
            Active::SelectOther(select) => self.poll_select_other(select, tick)?,
            Active::Walk(walk) => self.poll_walk(walk, tick)?,
            Active::Open(handle) => self.poll_open(handle, tick)?,
            Active::Deposit(handle) => self.poll_deposit(handle, tick)?,
            Active::Machine(handle) => self.poll_machine(handle, tick)?,
            Active::Close(handle) => self.poll_close(handle, tick)?,
            Active::Wear(handle) => self.poll_wear(handle, tick)?,
        }
        if matches!(self.active, Active::None) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn poll_select(
        &mut self,
        mut select: PrereqSelect,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        let no_candidate = select
            .inspect_in(&mut tick.cx, |select, cx| select.no_candidate(cx))
            .unwrap_or(false);
        match select.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => self.active = Active::Select(select),
            Poll::Ready(Err(ActionError::Failed(detail))) if no_candidate => {
                return Err(self.no_bank_candidate(Some(detail)));
            }
            Poll::Ready(Err(error)) => return Err(self.attach_last_access_reason(error)),
            Poll::Ready(Ok(selected)) => self.settle_pick(selected)?,
        }
        Ok(())
    }

    fn poll_select_other(
        &mut self,
        mut select: PrereqSelectOther,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match select.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => self.active = Active::SelectOther(select),
            Poll::Ready(Err(ActionError::Failed(_))) => self.no_alternate_bank(),
            Poll::Ready(Err(error)) => return Err(self.attach_last_access_reason(error)),
            Poll::Ready(Ok(selected)) => self.settle_pick(selected)?,
        }
        Ok(())
    }

    fn poll_walk(
        &mut self,
        mut walk: PrereqWalk,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match walk.poll(tick.actions, &mut tick.cx, tick.state) {
            Poll::Pending => self.active = Active::Walk(walk),
            Poll::Ready(Err(error)) => return Err(self.attach_last_access_reason(error)),
            Poll::Ready(Ok(receipt)) => {
                if let Some(state) = self.access_recovery.as_mut() {
                    if receipt.end != WalkEnd::Arrived {
                        state.last_reason = Some(receipt.failure_detail_or_fallback());
                    }
                }
                let retry = self
                    .walk_retry
                    .as_mut()
                    .expect("walk registered at submission");
                match retry.observe(receipt, WalkRecoveryFrame::new(&tick.cx), false) {
                    None => {}
                    Some(Err(error)) => return Err(error.into_action_error()),
                    Some(Ok(_)) => {
                        self.finish_walk_arrival();
                        self.phase = Phase::Open;
                    }
                }
            }
        }
        Ok(())
    }

    fn poll_open(
        &mut self,
        handle: ActionHandle<bank::Open>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Open(handle),
            Poll::Ready(Ok(())) => self.phase = Phase::Deposit,
            Poll::Ready(Err(ActionError::Failed(message)))
                if matches!(self.request.stage, BankStage::Planned)
                    && matches!(
                        message.as_ref(),
                        "bank did not open" | "bank item table unavailable"
                    ) =>
            {
                if let Some(state) = self.access_recovery.as_mut() {
                    state.last_reason = Some(message);
                }
                self.phase = Phase::Open
            }
            Poll::Ready(Err(error)) => return Err(error),
        }
        Ok(())
    }

    fn poll_deposit(
        &mut self,
        handle: ActionHandle<bank::Deposit>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Deposit(handle),
            Poll::Ready(_) if self.interrupted => {}
            Poll::Ready(Err(error)) => return Err(error),
            Poll::Ready(Ok(deposited)) => {
                self.deposited = self.deposited.saturating_add(deposited);
                self.deposit_done = true;
                self.phase = self.after_deposit();
            }
        }
        Ok(())
    }

    fn poll_machine(
        &mut self,
        handle: ActionHandle<BankMachine>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Machine(handle),
            Poll::Ready(_) if self.interrupted => {}
            Poll::Ready(Err(error)) => return Err(error),
            Poll::Ready(Ok(receipt)) => {
                self.complete &= receipt.complete;
                self.deposited = self.deposited.saturating_add(receipt.deposited);
                if self.phase == Phase::Deposit {
                    self.deposit_done = true;
                    self.phase = self.after_deposit();
                } else {
                    if let Some(action) = self.action() {
                        self.withdrew_any |= withdrawn_count(&action, &tick.cx.snapshot().stock())
                            > self.withdrawal_before;
                        if !matches!(action, BankAction::Close) {
                            self.last_bank = Some(receipt);
                        }
                    }
                    self.index += 1;
                }
            }
        }
        Ok(())
    }

    fn poll_close(
        &mut self,
        handle: ActionHandle<bank::Close>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Close(handle),
            Poll::Ready(Ok(())) => self.phase = Phase::Shop,
            Poll::Ready(Err(ActionError::Failed(message)))
                if message.as_ref() == "bank did not close" =>
            {
                if !bank_open(&tick.cx) {
                    self.phase = Phase::Shop;
                } else {
                    self.phase = Phase::Close;
                }
            }
            Poll::Ready(Err(error)) => return Err(error),
        }
        Ok(())
    }

    fn poll_wear(
        &mut self,
        handle: ActionHandle<OneOp>,
        tick: &mut NativeTick<'_>,
    ) -> Result<(), ActionError> {
        match tick.actions.poll(&handle, &mut tick.cx) {
            Poll::Pending => self.active = Active::Wear(handle),
            Poll::Ready(Err(error)) => return Err(error),
            Poll::Ready(Ok(false)) => {
                if self.wear_retries < MAX_WEAR_ATTEMPTS {
                    self.wear_retries = self.wear_retries.saturating_add(1);
                    api::host_log!(
                        api::hostlog::Category::ScriptLifecycle,
                        api::hostlog::Level::Info,
                        "acquire-wear-retry index={} attempt={}/{MAX_WEAR_ATTEMPTS}",
                        self.wear_index,
                        self.wear_retries,
                    );
                    return Ok(());
                }
                return Err(ActionError::Failed(Arc::from(
                    "the selected item was not equipped",
                )));
            }
            Poll::Ready(Ok(true)) => {
                self.wear_retries = 0;
                self.wear_index += 1;
            }
        }
        Ok(())
    }
}
