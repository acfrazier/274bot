use super::teller_types::{
    TellerLive, TellerOutcome, TellerStep, TellerTrace, LAW_RUNE_ID, MAGE_BANK_CHOICE,
    MAGE_BANK_NAME, MAGE_CELLAR, MAGE_NPC_NAME,
};
use api::named_banks::{BankPreferences, NamedBank};
use api::snapshot::WorldTile;
use parking_lot::Mutex;
use script::bank::{
    AccessKind, Close, Deposit, DepositArgs, Open, OpenArgs, Select, SelectArgs, Withdraw,
    WithdrawArgs, Withdrawal,
};
use script::native::{ActionHandle, NativeTick, Script, ScriptFailure, ScriptFlow};
use script::native_bank::SelectedBank;
use std::sync::Arc;
use std::task::Poll;
use std::time::Instant;

pub(super) struct TellerScript {
    pub(super) facts: Arc<api::named_banks::NamedBankFacts>,
    pub(super) live: Arc<Mutex<TellerLive>>,
    pub(super) step: TellerStep,
    pub(super) select: Option<ActionHandle<Select>>,
    pub(super) open: Option<ActionHandle<Open>>,
    pub(super) deposit: Option<ActionHandle<Deposit>>,
    pub(super) withdraw: Option<ActionHandle<Withdraw>>,
    pub(super) close: Option<ActionHandle<Close>>,
    pub(super) access: Option<Arc<script::bank::BankStandAccess>>,
}

impl TellerScript {
    pub(super) fn new(
        facts: Arc<api::named_banks::NamedBankFacts>,
        live: Arc<Mutex<TellerLive>>,
    ) -> Self {
        Self {
            facts,
            live,
            step: TellerStep::Select,
            select: None,
            open: None,
            deposit: None,
            withdraw: None,
            close: None,
            access: None,
        }
    }

    pub(super) fn blocked(&self, message: impl Into<String>) -> ScriptFlow {
        let message = message.into();
        let mut live = self.live.lock();
        if live.trace.outcome.is_none() {
            live.trace.failure = Some(message.clone());
            live.trace.outcome = Some(TellerOutcome::Failed(message.clone()));
            live.terminal_at = Some(Instant::now());
        }
        ScriptFlow::Blocked(ScriptFailure {
            code: "mage-bank-live-proof".into(),
            message: message.into(),
        })
    }
    fn step_select(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.select.is_none() {
            return Ok(self.begin_select(tick));
        }
        let result = tick
            .actions
            .poll(self.select.as_ref().expect("Select handle"), &mut tick.cx);
        match result {
            Poll::Pending => Ok(ScriptFlow::Continue),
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

    fn begin_select(&mut self, tick: &mut NativeTick<'_>) -> ScriptFlow {
        let args = SelectArgs {
            facts: Arc::clone(&self.facts),
            from: MAGE_CELLAR,
            preferences: BankPreferences {
                use_mage_bank: true,
                use_zanaris_bank: false,
            },
            options: script::native::WalkOptions {
                allow_wilderness: script::native::WalkBit::Allow,
                ..Default::default()
            },
            explicit: Some(Arc::from(MAGE_BANK_NAME)),
            allow_air_fallback: false,
            return_to: None,
        };
        match tick.actions.begin::<Select>(args, &mut tick.cx) {
            Ok(handle) => {
                self.select = Some(handle);
                ScriptFlow::Continue
            }
            Err(error) => self.blocked(format!("native Select begin failed: {error:?}")),
        }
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
        if let Err(message) = self.record_mage_select(bank, &selected, &access) {
            return self.blocked(message);
        }
        self.access = Some(access);
        self.step = TellerStep::Open;
        ScriptFlow::Continue
    }

    /// Records the Select result into the live trace, then checks that it resolved
    /// the Mage Arena teller access.
    fn record_mage_select(
        &self,
        bank: &NamedBank,
        selected: &SelectedBank,
        access: &script::bank::BankStandAccess,
    ) -> Result<(), String> {
        let access_kind = access.kind.as_str().to_owned();
        let access_npc = access.name.as_deref().map(str::to_owned);
        let access_choice = access.choose.as_deref().map(str::to_owned);
        let access_operation = bank
            .definition
            .and_then(|definition| definition.npc)
            .map(|operation| operation.op.to_owned());
        let access_op_code = access.stand_op;
        let access_tile = tile_tuple(selected.access_tile);
        {
            let mut live = self.live.lock();
            live.trace.selected_bank = Some(bank.name.to_owned());
            live.trace.selected_kind = Some(format!("{:?}", selected.kind));
            live.trace.access_kind = Some(access_kind.clone());
            live.trace.access_npc.clone_from(&access_npc);
            live.trace.access_choice.clone_from(&access_choice);
            live.trace.access_operation.clone_from(&access_operation);
            live.trace.access_op_code = Some(access_op_code);
            live.trace.access_tile = Some(access_tile);
        }
        if bank.name != MAGE_BANK_NAME
            || selected.kind == script::bank::PickKind::NoCandidate
            || access.kind != AccessKind::Teller
            || access_npc.as_deref() != Some(MAGE_NPC_NAME)
            || access_choice.as_deref() != Some(MAGE_BANK_CHOICE)
            || access_operation.as_deref() != Some("Talk-to")
        {
            return Err(format!(
                "native Select did not resolve the Mage Arena teller metadata: bank={} kind={:?} access={access_kind:?} npc={access_npc:?} op={access_operation:?}/{access_op_code} choose={access_choice:?}",
                bank.name, selected.kind
            ));
        }
        Ok(())
    }

    fn step_open(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.open.is_none() {
            return Ok(self.begin_open(tick));
        }
        let result = tick
            .actions
            .poll(self.open.as_ref().expect("Open handle"), &mut tick.cx);
        match result {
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
                "Mage cellar Start lacks exactly one seeded law rune: inventory={inventory:?}"
            ));
        }
        self.live.lock().trace.inventory_law_before = inventory;
        let Some(access) = self.access.as_ref().cloned() else {
            return self.blocked("native Open has no selected Teller access");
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
            let mut live = self.live.lock();
            live.trace.open_loaded = loaded && open;
            live.trace.bank_law_before = bank;
        }
        if !loaded || !open || bank.is_none() {
            return self.blocked(format!(
                "native Open returned without an observed loaded bank: loaded={loaded} open={open} law_rune={bank:?}"
            ));
        }
        self.step = TellerStep::Deposit;
        ScriptFlow::Continue
    }

    fn step_deposit(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.deposit.is_none() {
            match tick.actions.begin::<Deposit>(
                DepositArgs {
                    products: Arc::from([LAW_RUNE_ID]),
                    keep: Arc::from([]),
                    access: None,
                },
                &mut tick.cx,
            ) {
                Ok(handle) => self.deposit = Some(handle),
                Err(error) => {
                    return Ok(self.blocked(format!("native Deposit begin failed: {error:?}")));
                }
            }
            return Ok(ScriptFlow::Continue);
        }
        let result = tick
            .actions
            .poll(self.deposit.as_ref().expect("Deposit handle"), &mut tick.cx);
        match result {
            Poll::Pending => Ok(ScriptFlow::Continue),
            Poll::Ready(Err(error)) => {
                self.deposit = None;
                Ok(self.blocked(format!("native Deposit failed: {error:?}")))
            }
            Poll::Ready(Ok(deposited)) => {
                self.deposit = None;
                let snapshot = tick.cx.snapshot();
                let inventory = observed_item_count(
                    snapshot.inventory().map(|observed| observed.value),
                    LAW_RUNE_ID,
                );
                let bank = observed_item_count(
                    snapshot.bank().map(|observed| observed.value),
                    LAW_RUNE_ID,
                );
                let before = self.live.lock().trace.bank_law_before;
                {
                    let mut live = self.live.lock();
                    live.trace.deposited = Some(deposited);
                    live.trace.inventory_law_after_deposit = inventory;
                    live.trace.bank_law_after_deposit = bank;
                }
                let expected_bank = before.and_then(|count| count.checked_add(1));
                if deposited != 1 || inventory != Some(0) || bank != expected_bank {
                    return Ok(self.blocked(format!(
                        "native Deposit transfer was not observed: deposited={deposited} inventory={inventory:?} bank={bank:?} expected_bank={expected_bank:?}"
                    )));
                }
                self.step = TellerStep::Withdraw;
                Ok(ScriptFlow::Continue)
            }
        }
    }

    fn step_withdraw(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.withdraw.is_none() {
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
                Ok(handle) => self.withdraw = Some(handle),
                Err(error) => {
                    return Ok(self.blocked(format!("native Withdraw begin failed: {error:?}")));
                }
            }
            return Ok(ScriptFlow::Continue);
        }
        let result = tick.actions.poll(
            self.withdraw.as_ref().expect("Withdraw handle"),
            &mut tick.cx,
        );
        match result {
            Poll::Pending => Ok(ScriptFlow::Continue),
            Poll::Ready(Err(error)) => {
                self.withdraw = None;
                Ok(self.blocked(format!("native Withdraw failed: {error:?}")))
            }
            Poll::Ready(Ok(complete)) => {
                self.withdraw = None;
                let snapshot = tick.cx.snapshot();
                let inventory = observed_item_count(
                    snapshot.inventory().map(|observed| observed.value),
                    LAW_RUNE_ID,
                );
                let bank = observed_item_count(
                    snapshot.bank().map(|observed| observed.value),
                    LAW_RUNE_ID,
                );
                let before = self.live.lock().trace.bank_law_before;
                {
                    let mut live = self.live.lock();
                    live.trace.withdrew_complete = Some(complete);
                    live.trace.inventory_law_after_withdraw = inventory;
                    live.trace.bank_law_after_withdraw = bank;
                }
                if !complete || inventory != Some(1) || bank != before {
                    return Ok(self.blocked(format!(
                        "native Withdraw transfer was not observed: complete={complete} inventory={inventory:?} bank={bank:?} expected_bank={before:?}"
                    )));
                }
                self.step = TellerStep::Close;
                Ok(ScriptFlow::Continue)
            }
        }
    }

    fn step_close(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.close.is_none() {
            match tick.actions.begin::<Close>((), &mut tick.cx) {
                Ok(handle) => self.close = Some(handle),
                Err(error) => {
                    return Ok(self.blocked(format!("native Close begin failed: {error:?}")));
                }
            }
            return Ok(ScriptFlow::Continue);
        }
        let result = tick
            .actions
            .poll(self.close.as_ref().expect("Close handle"), &mut tick.cx);
        match result {
            Poll::Pending => Ok(ScriptFlow::Continue),
            Poll::Ready(Err(error)) => {
                self.close = None;
                Ok(self.blocked(format!("native Close failed: {error:?}")))
            }
            Poll::Ready(Ok(())) => {
                self.close = None;
                let snapshot = tick.cx.snapshot();
                let final_open = snapshot.bank_session().map(|observed| observed.value.open);
                let final_tile = snapshot.here().map(|observed| tile_tuple(observed.value));
                let inventory = observed_item_count(
                    snapshot.inventory().map(|observed| observed.value),
                    LAW_RUNE_ID,
                );
                {
                    let mut live = self.live.lock();
                    live.trace.closed_observed = final_open == Some(false);
                    live.trace.final_bank_open = final_open;
                    live.trace.final_tile = final_tile;
                    live.trace.final_inventory_law = inventory;
                }
                let validation = validate_teller_trace(&self.live.lock().trace);
                if let Err(error) = validation {
                    return Ok(self.blocked(error));
                }
                self.live.lock().pass();
                self.step = TellerStep::Done;
                Ok(ScriptFlow::Complete)
            }
        }
    }
}

pub(super) fn count_item(items: &[api::snapshot::ItemView], id: i32) -> i32 {
    items
        .iter()
        .filter(|item| item.def.id == id)
        .map(|item| item.count)
        .sum()
}

pub(super) fn tile_tuple(tile: WorldTile) -> [i32; 3] {
    [tile.x, tile.z, tile.level]
}

pub(super) fn observed_item_count(
    items: Option<&[api::snapshot::ItemView]>,
    id: i32,
) -> Option<i32> {
    items.map(|items| count_item(items, id))
}

impl Script for TellerScript {
    fn tick(&mut self, tick: &mut NativeTick<'_>) -> Result<ScriptFlow, ScriptFailure> {
        if self.step == TellerStep::Done {
            return Ok(ScriptFlow::Complete);
        }
        let Some(here) = tick.cx.snapshot().here().map(|observed| observed.value) else {
            return Ok(ScriptFlow::Continue);
        };
        if self.live.lock().trace.started_at.is_none() {
            if here != MAGE_CELLAR {
                return Ok(self.blocked(format!(
                    "native teller proof started outside Mage cellar: {here:?}"
                )));
            }
            self.live.lock().trace.started_at = Some(tile_tuple(here));
        }
        match self.step {
            TellerStep::Select => self.step_select(tick),
            TellerStep::Open => self.step_open(tick),
            TellerStep::Deposit => self.step_deposit(tick),
            TellerStep::Withdraw => self.step_withdraw(tick),
            TellerStep::Close => self.step_close(tick),
            TellerStep::Done => Ok(ScriptFlow::Complete),
        }
    }
}

pub(super) fn validate_teller_trace(trace: &TellerTrace) -> Result<(), String> {
    let expected_deposit_bank = trace.bank_law_before.and_then(|count| count.checked_add(1));
    let valid = trace.started_at == Some(tile_tuple(MAGE_CELLAR))
        && trace.selected_bank.as_deref() == Some(MAGE_BANK_NAME)
        && trace.selected_kind.as_deref() != Some("NoCandidate")
        && trace.access_kind.as_deref() == Some("npc")
        && trace.access_npc.as_deref() == Some(MAGE_NPC_NAME)
        && trace.access_choice.as_deref() == Some(MAGE_BANK_CHOICE)
        && trace.access_operation.as_deref() == Some("Talk-to")
        && trace.open_loaded
        && trace.inventory_law_before == Some(1)
        && trace.bank_law_before.is_some()
        && trace.deposited == Some(1)
        && trace.inventory_law_after_deposit == Some(0)
        && trace.bank_law_after_deposit == expected_deposit_bank
        && trace.withdrew_complete == Some(true)
        && trace.inventory_law_after_withdraw == Some(1)
        && trace.bank_law_after_withdraw == trace.bank_law_before
        && trace.closed_observed
        && trace.final_tile.is_some()
        && trace.final_bank_open == Some(false)
        && trace.final_inventory_law == Some(1);
    if valid {
        Ok(())
    } else {
        Err(format!(
            "native Mage Arena bank receipt did not prove Select/Open/Deposit/Withdraw/Close: {trace:#?}"
        ))
    }
}

#[cfg(test)]
mod teller_oracle_tests {
    use super::*;

    fn complete_trace() -> TellerTrace {
        TellerTrace {
            started_at: Some(tile_tuple(MAGE_CELLAR)),
            selected_bank: Some(MAGE_BANK_NAME.to_owned()),
            selected_kind: Some("Candidate".to_owned()),
            access_kind: Some("npc".to_owned()),
            access_npc: Some(MAGE_NPC_NAME.to_owned()),
            access_choice: Some(MAGE_BANK_CHOICE.to_owned()),
            access_operation: Some("Talk-to".to_owned()),
            access_op_code: Some(1),
            access_tile: Some([2534, 4713, 0]),
            open_loaded: true,
            inventory_law_before: Some(1),
            bank_law_before: Some(5),
            deposited: Some(1),
            inventory_law_after_deposit: Some(0),
            bank_law_after_deposit: Some(6),
            withdrew_complete: Some(true),
            inventory_law_after_withdraw: Some(1),
            bank_law_after_withdraw: Some(5),
            closed_observed: true,
            final_tile: Some(tile_tuple(MAGE_CELLAR)),
            final_bank_open: Some(false),
            final_inventory_law: Some(1),
            live_tile: Some(tile_tuple(MAGE_CELLAR)),
            live_bank_open: Some(false),
            live_inventory_law: Some(1),
            failure: None,
            outcome: Some(TellerOutcome::Passed),
        }
    }

    fn assert_rejected(name: &str, trace: TellerTrace) {
        assert!(
            validate_teller_trace(&trace).is_err(),
            "teller oracle accepted {name}: {trace:#?}"
        );
    }

    #[test]
    fn mage_teller_oracle_accepts_content_choice_and_complete_receipt() {
        let trace = complete_trace();
        assert_eq!(trace.outcome, Some(TellerOutcome::Passed));
        assert_eq!(trace.live_tile, trace.final_tile);
        assert_eq!(trace.live_bank_open, Some(false));
        assert_eq!(trace.live_inventory_law, Some(1));
        validate_teller_trace(&trace).expect("correct Mage Arena teller receipt");
    }

    #[test]
    fn mage_teller_oracle_rejects_named_wrong_outcomes() {
        let mut trace = complete_trace();
        trace.selected_bank = Some("Falador East".to_owned());
        assert_rejected("wrong bank name", trace);

        let mut trace = complete_trace();
        trace.access_npc = Some("Banker".to_owned());
        assert_rejected("wrong NPC name", trace);

        let mut trace = complete_trace();
        trace.access_operation = Some("Bank".to_owned());
        assert_rejected("wrong NPC operation instead of Talk-to", trace);

        let mut trace = complete_trace();
        trace.access_choice = Some("I'd like to access my bank account".to_owned());
        assert_rejected("stale catalogue choice", trace);

        let mut trace = complete_trace();
        trace.started_at = Some([2534, 4714, 0]);
        assert_rejected("wrong session start", trace);

        let mut trace = complete_trace();
        trace.deposited = Some(0);
        assert_rejected("unsuccessful deposit", trace);

        let mut trace = complete_trace();
        trace.withdrew_complete = Some(false);
        assert_rejected("incomplete withdrawal", trace);

        let mut trace = complete_trace();
        trace.final_bank_open = Some(true);
        assert_rejected("bank left open", trace);

        let mut trace = complete_trace();
        trace.final_inventory_law = Some(0);
        assert_rejected("missing final law rune", trace);
    }
}
