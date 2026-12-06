use super::burst_types::{
    BankPickBurstGuest, BankPickBurstTrace, BANK_PICK_BURST_BANK, BANK_PICK_BURST_ORIGIN,
};
use super::teller_script::{observed_item_count, tile_tuple};
use super::teller_types::{TellerTrace, LAW_RUNE_ID};
use api::named_banks::BankPreferences;
use api::snapshot::WorldTile;
use parking_lot::Mutex;
use script::bank::{
    BankStandAccess, Close, Deposit, DepositArgs, Open, OpenArgs, PickKind, Select, SelectArgs,
    Withdraw, WithdrawArgs, Withdrawal,
};
use script::native::walk::Walk;
use script::native::{ActionHandle, NativeTick, Script, ScriptFailure, ScriptFlow};
use script::native_bank::SelectedBank;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BankPickBurstStep {
    Gate,
    Select,
    Walk,
    Open,
    Deposit,
    Withdraw,
    Close,
    Done,
}

pub(super) struct BankPickBurstScript {
    pub(super) account: String,
    pub(super) interaction_account: String,
    pub(super) facts: Arc<api::named_banks::NamedBankFacts>,
    pub(super) guest: Arc<Mutex<BankPickBurstGuest>>,
    pub(super) gate: Arc<AtomicBool>,
    pub(super) started: Instant,
    pub(super) step: BankPickBurstStep,
    pub(super) select: Option<ActionHandle<Select>>,
    pub(super) walk: Option<ActionHandle<Walk>>,
    pub(super) open: Option<ActionHandle<Open>>,
    pub(super) deposit: Option<ActionHandle<Deposit>>,
    pub(super) withdraw: Option<ActionHandle<Withdraw>>,
    pub(super) close: Option<ActionHandle<Close>>,
    pub(super) access: Option<Arc<BankStandAccess>>,
    pub(super) access_tile: Option<WorldTile>,
}

impl BankPickBurstScript {
    pub(super) fn new(
        account: String,
        interaction_account: String,
        facts: Arc<api::named_banks::NamedBankFacts>,
        guest: Arc<Mutex<BankPickBurstGuest>>,
        gate: Arc<AtomicBool>,
        started: Instant,
    ) -> Self {
        Self {
            account,
            interaction_account,
            facts,
            guest,
            gate,
            started,
            step: BankPickBurstStep::Gate,
            select: None,
            walk: None,
            open: None,
            deposit: None,
            withdraw: None,
            close: None,
            access: None,
            access_tile: None,
        }
    }

    pub(super) fn blocked(&self, message: impl Into<String>) -> ScriptFlow {
        let message = message.into();
        self.guest.lock().fail(message.clone(), self.started);
        ScriptFlow::Blocked(ScriptFailure {
            code: "bank-pick-ten-guest-live-proof".into(),
            message: message.into(),
        })
    }

    pub(super) fn query_complete(&self) {
        self.guest.lock().pass(self.started);
    }

    /// Leaves the gate step once the shared start gate opens. Returns `false`
    /// while the gate is still closed.
    fn pass_gate(&mut self) -> bool {
        if self.step != BankPickBurstStep::Gate {
            return true;
        }
        if !self.gate.load(Ordering::Acquire) {
            return false;
        }
        self.step = BankPickBurstStep::Select;
        true
    }
}

impl Script for BankPickBurstScript {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.step == BankPickBurstStep::Done {
            return Ok(ScriptFlow::Complete);
        }
        if !self.pass_gate() {
            return Ok(ScriptFlow::Continue);
        }
        let Some(here) = tick.cx.snapshot().here().map(|observed| observed.value) else {
            return Ok(ScriptFlow::Continue);
        };
        match self.step {
            BankPickBurstStep::Select => self.step_select(tick, here),
            BankPickBurstStep::Walk => self.step_walk(tick),
            BankPickBurstStep::Open => self.step_open(tick),
            BankPickBurstStep::Deposit => self.step_deposit(tick),
            BankPickBurstStep::Withdraw => self.step_withdraw(tick),
            BankPickBurstStep::Close => self.step_close(tick),
            BankPickBurstStep::Gate | BankPickBurstStep::Done => {
                unreachable!("bank-pick burst gate and terminal steps are handled above")
            }
        }
    }
}

/// The per-step bodies of the bank-pick burst script, one per production step.
impl BankPickBurstScript {
    fn step_select(
        &mut self,
        tick: &mut NativeTick<'_>,
        here: WorldTile,
    ) -> Result<ScriptFlow, ScriptFailure> {
        if self.select.is_none() {
            return Ok(self.begin_select(tick, here));
        }
        match tick
            .actions
            .poll(self.select.as_ref().expect("Select handle"), &mut tick.cx)
        {
            Poll::Pending => {
                self.note_select_submitted();
                Ok(ScriptFlow::Continue)
            }
            Poll::Ready(Err(error)) => {
                self.select = None;
                Ok(self.blocked(format!("native Select failed: {error:?}")))
            }
            Poll::Ready(Ok(selected)) => {
                self.select = None;
                Ok(self.finish_select(selected))
            }
        }
    }

    fn begin_select(&mut self, tick: &mut NativeTick<'_>, here: WorldTile) -> ScriptFlow {
        let args = SelectArgs {
            facts: Arc::clone(&self.facts),
            from: here,
            preferences: BankPreferences::default(),
            options: script::native::WalkOptions::default(),
            explicit: Some(Arc::from(BANK_PICK_BURST_BANK)),
            allow_air_fallback: false,
            return_to: None,
        };
        {
            let mut guest = self.guest.lock();
            guest.burst.query_started_at_ms = Some(self.started.elapsed().as_millis());
            guest.burst.query_from = Some(tile_tuple(here));
            guest.trace.started_at = Some(tile_tuple(here));
        }
        match tick.actions.begin::<Select>(args, &mut tick.cx) {
            Ok(handle) => {
                self.select = Some(handle);
                ScriptFlow::Continue
            }
            Err(error) => self.blocked(format!(
                "native Select begin failed for {}: {error:?}",
                self.account
            )),
        }
    }

    fn note_select_submitted(&self) {
        let mut guest = self.guest.lock();
        guest
            .burst
            .query_submitted_at
            .get_or_insert_with(Instant::now);
        guest
            .burst
            .query_submitted_at_ms
            .get_or_insert_with(|| self.started.elapsed().as_millis());
    }

    fn finish_select(&mut self, selected: SelectedBank) -> ScriptFlow {
        let Some(bank) = self.facts.banks().get(selected.bank_index as usize) else {
            return self.blocked(format!(
                "native Select returned invalid bank index {}",
                selected.bank_index
            ));
        };
        let Some(access) = selected.access.clone() else {
            return self.blocked(format!(
                "native Select returned no production access metadata for {}",
                bank.name
            ));
        };
        let operation = bank
            .definition
            .and_then(|definition| definition.npc)
            .map(|operation| operation.op.to_owned());
        self.record_select_trace(&bank.name, &selected, &access, operation);
        if bank.name != BANK_PICK_BURST_BANK || selected.kind != PickKind::Reachable {
            return self.blocked(format!(
                "native Select did not resolve a reachable {BANK_PICK_BURST_BANK} bank: bank={} kind={:?}",
                bank.name, selected.kind
            ));
        }
        if self.account != self.interaction_account {
            self.query_complete();
            self.step = BankPickBurstStep::Done;
            return ScriptFlow::Complete;
        }
        self.access_tile = Some(selected.access_tile);
        self.access = Some(access);
        self.step = BankPickBurstStep::Walk;
        ScriptFlow::Continue
    }

    fn record_select_trace(
        &self,
        bank_name: &str,
        selected: &SelectedBank,
        access: &BankStandAccess,
        operation: Option<String>,
    ) {
        let mut guest = self.guest.lock();
        guest.burst.query_completed_at_ms = Some(self.started.elapsed().as_millis());
        guest.burst.selected_index = Some(selected.bank_index);
        guest.trace.selected_bank = Some(bank_name.to_owned());
        guest.trace.selected_kind = Some(format!("{:?}", selected.kind));
        guest.trace.access_kind = Some(access.kind.as_str().to_owned());
        guest.trace.access_npc = access.name.as_deref().map(str::to_owned);
        guest.trace.access_choice = access.choose.as_deref().map(str::to_owned);
        guest.trace.access_operation = operation;
        guest.trace.access_op_code = Some(access.stand_op);
        guest.trace.access_tile = Some(tile_tuple(selected.access_tile));
    }

    fn step_walk(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.walk.is_none() {
            return Ok(self.begin_walk(tick));
        }
        match tick
            .actions
            .poll(self.walk.as_ref().expect("Walk handle"), &mut tick.cx)
        {
            Poll::Pending => Ok(ScriptFlow::Continue),
            Poll::Ready(Err(error)) => {
                self.walk = None;
                Ok(self.blocked(format!("native Walk failed: {error:?}")))
            }
            Poll::Ready(Ok(receipt)) => {
                self.walk = None;
                Ok(self.finish_walk(receipt, tick))
            }
        }
    }

    fn begin_walk(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        let Some(target) = self.access_tile else {
            return self.blocked("native Walk has no selected bank access tile");
        };
        let request = script::native::WalkRequest {
            target,
            candidate_goals: None,
            loc_id: None,
            radius: 0,
            arrival: nav_planner::arrival::ArrivalKind::Reach,
            options: script::native::WalkOptions::default(),
            required_after: tick.cx.evidence(),
            evidence: None,
            cross: Box::default(),
            avoid: Box::default(),
            protect: false,
            food_guard: false,
            cure_guard: false,
            allow: Default::default(),
            dialogue_prefer: Default::default(),
        };
        self.guest.lock().burst.walk_started_at_ms = Some(self.started.elapsed().as_millis());
        match tick.actions.begin::<Walk>(request, &mut tick.cx) {
            Ok(handle) => {
                self.walk = Some(handle);
                ScriptFlow::Continue
            }
            Err(error) => self.blocked(format!("native Walk begin failed: {error:?}")),
        }
    }

    fn finish_walk(
        &mut self,
        receipt: script::native::WalkReceipt,
        tick: &mut NativeTick<'_>,
    ) -> ScriptFlow {
        {
            let mut guest = self.guest.lock();
            guest.burst.walk_completed_at_ms = Some(self.started.elapsed().as_millis());
            guest.burst.walk_end = Some(format!("{:?}", receipt.end));
            guest.trace.final_tile = tick.cx.snapshot().here().map(|here| tile_tuple(here.value));
        }
        if receipt.end != script::native::WalkEnd::Arrived {
            return self.blocked(format!(
                "native Walk did not arrive at the selected access tile: {:?}",
                receipt.end
            ));
        }
        self.step = BankPickBurstStep::Open;
        ScriptFlow::Continue
    }

    fn step_open(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.open.is_none() {
            return Ok(self.begin_open(tick));
        }
        match tick
            .actions
            .poll(self.open.as_ref().expect("Open handle"), &mut tick.cx)
        {
            Poll::Pending => Ok(ScriptFlow::Continue),
            Poll::Ready(Err(error)) => {
                self.open = None;
                Ok(self.blocked(format!("native Open failed: {error:?}")))
            }
            Poll::Ready(Ok(())) => {
                self.open = None;
                Ok(self.finish_open(tick))
            }
        }
    }

    fn begin_open(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        let snapshot = tick.cx.snapshot();
        let inventory = observed_item_count(
            snapshot.inventory().map(|observed| observed.value),
            LAW_RUNE_ID,
        );
        if inventory != Some(1) {
            return self.blocked(format!(
                "selected bank interaction lacks its one seeded law rune: inventory={inventory:?}"
            ));
        }
        self.guest.lock().trace.inventory_law_before = inventory;
        let Some(access) = self.access.as_ref().cloned() else {
            return self.blocked("native Open has no selected bank access");
        };
        match tick
            .actions
            .begin::<Open>(OpenArgs { access }, &mut tick.cx)
        {
            Ok(handle) => {
                self.open = Some(handle);
                ScriptFlow::Continue
            }
            Err(error) => self.blocked(format!("native Open begin failed: {error:?}")),
        }
    }

    fn finish_open(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        let snapshot = tick.cx.snapshot();
        let loaded = snapshot.bank().is_some();
        let bank = observed_item_count(snapshot.bank().map(|observed| observed.value), LAW_RUNE_ID);
        let open = snapshot
            .bank_session()
            .is_some_and(|observed| observed.value.open);
        {
            let mut guest = self.guest.lock();
            guest.trace.open_loaded = loaded && open;
            guest.trace.bank_law_before = bank;
        }
        if !loaded || !open || bank.is_none() {
            return self.blocked(format!(
                "native Open returned without an observed loaded bank: loaded={loaded} open={open} law_rune={bank:?}"
            ));
        }
        self.step = BankPickBurstStep::Deposit;
        ScriptFlow::Continue
    }

    fn step_deposit(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.deposit.is_none() {
            return Ok(self.begin_deposit(tick));
        }
        match tick
            .actions
            .poll(self.deposit.as_ref().expect("Deposit handle"), &mut tick.cx)
        {
            Poll::Pending => Ok(ScriptFlow::Continue),
            Poll::Ready(Err(error)) => {
                self.deposit = None;
                Ok(self.blocked(format!("native Deposit failed: {error:?}")))
            }
            Poll::Ready(Ok(deposited)) => {
                self.deposit = None;
                Ok(self.finish_deposit(deposited, tick))
            }
        }
    }

    fn begin_deposit(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        match tick.actions.begin::<Deposit>(
            DepositArgs {
                products: Arc::from([LAW_RUNE_ID]),
                keep: Arc::from([]),
                access: None,
            },
            &mut tick.cx,
        ) {
            Ok(handle) => {
                self.deposit = Some(handle);
                ScriptFlow::Continue
            }
            Err(error) => self.blocked(format!("native Deposit begin failed: {error:?}")),
        }
    }

    fn finish_deposit(&mut self, deposited: u32, tick: &mut NativeTick<'_>) -> ScriptFlow {
        let snapshot = tick.cx.snapshot();
        let inventory = observed_item_count(
            snapshot.inventory().map(|observed| observed.value),
            LAW_RUNE_ID,
        );
        let bank = observed_item_count(snapshot.bank().map(|observed| observed.value), LAW_RUNE_ID);
        let before = self.guest.lock().trace.bank_law_before;
        {
            let mut guest = self.guest.lock();
            guest.trace.deposited = Some(deposited);
            guest.trace.inventory_law_after_deposit = inventory;
            guest.trace.bank_law_after_deposit = bank;
        }
        let expected_bank = before.and_then(|count| count.checked_add(1));
        if deposited != 1 || inventory != Some(0) || bank != expected_bank {
            return self.blocked(format!(
                "native Deposit transfer was not observed: deposited={deposited} inventory={inventory:?} bank={bank:?} expected_bank={expected_bank:?}"
            ));
        }
        self.step = BankPickBurstStep::Withdraw;
        ScriptFlow::Continue
    }

    fn step_withdraw(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.withdraw.is_none() {
            return Ok(self.begin_withdraw(tick));
        }
        match tick.actions.poll(
            self.withdraw.as_ref().expect("Withdraw handle"),
            &mut tick.cx,
        ) {
            Poll::Pending => Ok(ScriptFlow::Continue),
            Poll::Ready(Err(error)) => {
                self.withdraw = None;
                Ok(self.blocked(format!("native Withdraw failed: {error:?}")))
            }
            Poll::Ready(Ok(complete)) => {
                self.withdraw = None;
                Ok(self.finish_withdraw(complete, tick))
            }
        }
    }

    fn begin_withdraw(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        match tick.actions.begin::<Withdraw>(
            WithdrawArgs {
                withdrawals: Arc::from([Withdrawal {
                    id: LAW_RUNE_ID,
                    name: Arc::from("Law rune"),
                    target: 1,
                }]),
                access: None,
            },
            &mut tick.cx,
        ) {
            Ok(handle) => {
                self.withdraw = Some(handle);
                ScriptFlow::Continue
            }
            Err(error) => self.blocked(format!("native Withdraw begin failed: {error:?}")),
        }
    }

    fn finish_withdraw(&mut self, complete: bool, tick: &mut NativeTick<'_>) -> ScriptFlow {
        let snapshot = tick.cx.snapshot();
        let inventory = observed_item_count(
            snapshot.inventory().map(|observed| observed.value),
            LAW_RUNE_ID,
        );
        let bank = observed_item_count(snapshot.bank().map(|observed| observed.value), LAW_RUNE_ID);
        let before = self.guest.lock().trace.bank_law_before;
        {
            let mut guest = self.guest.lock();
            guest.trace.withdrew_complete = Some(complete);
            guest.trace.inventory_law_after_withdraw = inventory;
            guest.trace.bank_law_after_withdraw = bank;
        }
        if !complete || inventory != Some(1) || bank != before {
            return self.blocked(format!(
                "native Withdraw transfer was not observed: complete={complete} inventory={inventory:?} bank={bank:?} expected_bank={before:?}"
            ));
        }
        self.step = BankPickBurstStep::Close;
        ScriptFlow::Continue
    }

    fn step_close(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.close.is_none() {
            return Ok(self.begin_close(tick));
        }
        match tick
            .actions
            .poll(self.close.as_ref().expect("Close handle"), &mut tick.cx)
        {
            Poll::Pending => Ok(ScriptFlow::Continue),
            Poll::Ready(Err(error)) => {
                self.close = None;
                Ok(self.blocked(format!("native Close failed: {error:?}")))
            }
            Poll::Ready(Ok(())) => {
                self.close = None;
                Ok(self.finish_close(tick))
            }
        }
    }

    fn begin_close(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        match tick.actions.begin::<Close>((), &mut tick.cx) {
            Ok(handle) => {
                self.close = Some(handle);
                ScriptFlow::Continue
            }
            Err(error) => self.blocked(format!("native Close begin failed: {error:?}")),
        }
    }

    fn finish_close(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        let snapshot = tick.cx.snapshot();
        let final_open = snapshot.bank_session().map(|observed| observed.value.open);
        let final_tile = snapshot.here().map(|observed| tile_tuple(observed.value));
        let inventory = observed_item_count(
            snapshot.inventory().map(|observed| observed.value),
            LAW_RUNE_ID,
        );
        {
            let mut guest = self.guest.lock();
            guest.trace.closed_observed = final_open == Some(false);
            guest.trace.final_bank_open = final_open;
            guest.trace.final_tile = final_tile;
            guest.trace.final_inventory_law = inventory;
        }
        let guest = self.guest.lock();
        if let Err(error) = validate_bank_pick_burst_interaction(&guest.trace, &guest.burst) {
            drop(guest);
            return self.blocked(error);
        }
        drop(guest);
        self.query_complete();
        self.step = BankPickBurstStep::Done;
        ScriptFlow::Complete
    }
}

/// Whether the trace shows the seeded selection, the walk to the access tile and the open bank.
fn selected_and_routed(trace: &TellerTrace, burst: &BankPickBurstTrace) -> bool {
    let movement = trace
        .started_at
        .zip(trace.final_tile)
        .is_some_and(|(start, end)| start != end);
    trace.started_at == Some(tile_tuple(BANK_PICK_BURST_ORIGIN))
        && burst.initial_scene2_at_ms.is_some()
        && burst.ready_tile == Some(tile_tuple(BANK_PICK_BURST_ORIGIN))
        && burst.ready_law_runes == Some(1)
        && burst.query_from == Some(tile_tuple(BANK_PICK_BURST_ORIGIN))
        && burst.query_started_at_ms.is_some()
        && burst.query_submitted_at.is_some()
        && burst.query_completed_at_ms.is_some()
        && trace.selected_bank.as_deref() == Some(BANK_PICK_BURST_BANK)
        && trace.selected_kind.as_deref() == Some("Reachable")
        && trace.access_tile.is_some()
        && trace.final_tile == trace.access_tile
        && burst.walk_started_at_ms.is_some()
        && burst.walk_completed_at_ms.is_some()
        && burst.walk_end.as_deref() == Some("Arrived")
        && movement
        && trace.open_loaded
        && trace.inventory_law_before == Some(1)
        && trace.bank_law_before.is_some()
}

/// Whether the trace shows the deposit, the withdrawal and the closed session.
fn transferred_and_closed(trace: &TellerTrace) -> bool {
    let expected_bank = trace.bank_law_before.and_then(|count| count.checked_add(1));
    trace.deposited == Some(1)
        && trace.inventory_law_after_deposit == Some(0)
        && trace.bank_law_after_deposit == expected_bank
        && trace.withdrew_complete == Some(true)
        && trace.inventory_law_after_withdraw == Some(1)
        && trace.bank_law_after_withdraw == trace.bank_law_before
        && trace.closed_observed
        && trace.final_bank_open == Some(false)
        && trace.final_inventory_law == Some(1)
}

pub(super) fn validate_bank_pick_burst_interaction(
    trace: &TellerTrace,
    burst: &BankPickBurstTrace,
) -> Result<(), String> {
    if selected_and_routed(trace, burst) && transferred_and_closed(trace) {
        return Ok(());
    }
    Err(format!(
        "native bank selection did not cause an observed route, session, deposit, withdrawal and close: {trace:#?}; burst={burst:#?}"
    ))
}
