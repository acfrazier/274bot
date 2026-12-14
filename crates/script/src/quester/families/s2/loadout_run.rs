//! Loadout observation wait and the loadout run machine.

use super::*;
use crate::combat::RaisedPrayers;
use api::snapshot::SnapshotView;
use std::time::Duration;

pub(super) struct LoadoutObservationWait {
    pub(super) plan: LoadoutStartPlan,
    pub(super) run: Option<LoadoutRun>,
    pub(super) deadline: Duration,
}

impl StepRun for LoadoutObservationWait {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if self.run.is_none() {
            let snapshot = cx.tick.cx.snapshot();
            if snapshot.inventory().is_none() || snapshot.equipment().is_none() {
                if cx.tick.cx.active_now() >= self.deadline {
                    return Poll::Ready(Err(ActionError::NeedsEvidence(Arc::from([]))));
                }
                return Poll::Pending;
            }
            match self.plan.begin_observed(cx) {
                Ok(run) => self.run = Some(run),
                Err(error) => return Poll::Ready(Err(error)),
            }
        }
        self.run.as_mut().expect("Loadout plan is ready").poll(cx)
    }

    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(run) = &mut self.run {
            run.cancel(actions);
        }
    }
    fn transfer_in_flight(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(LoadoutRun::transfer_in_flight)
    }

    fn interrupt_transfer(&mut self, actions: &mut NativeActions) {
        if let Some(run) = &mut self.run {
            run.interrupt_transfer(actions);
        }
    }

    fn prayer_cleanup(&self) -> RaisedPrayers {
        self.run
            .as_ref()
            .map_or_else(RaisedPrayers::empty, |run| run.prayer_cleanup())
    }

    fn needs_progress_read(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|run| run.needs_progress_read())
    }

    fn progress_read_completed(&mut self, now: Duration) {
        if let Some(run) = &mut self.run {
            run.progress_read_completed(now);
        }
    }

    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        match &self.run {
            Some(run) => run.waiting_for(),
            None => Some(("Loadout observation", loadout_observation_wait_detail())),
        }
    }

    fn in_flight_outcome(&self) -> Option<&StepOutcome> {
        self.run.as_ref().and_then(|run| run.in_flight_outcome())
    }
}

pub(super) struct LoadoutRun {
    pub(super) bank: Option<AcquireRun>,
    pub(super) worn: Arc<[Arc<[BankItem]>]>,
    pub(super) worn_index: usize,
    pub(super) equipment: Option<ActionHandle<EquipmentMachine>>,
    pub(super) keep_ids: Arc<[i32]>,
    pub(super) carried_ids: Arc<[i32]>,
    pub(super) equipment_slots: u16,
    pub(super) selected: Option<Arc<api::game_data::SelectedGameData>>,
    pub(super) strip: bool,
    pub(super) stripped: bool,
    pub(super) exclusive: bool,
    pub(super) removing: bool,
    pub(super) receipt: Option<Arc<dyn FamilyReceipt>>,
    pub(super) survival: Option<SurvivalLoadout>,
    pub(super) survival_attempted: Option<usize>,
}
impl LoadoutRun {
    fn begin_equipment(
        &mut self,
        request: EquipmentRequest,
        cx: &mut StepContext<'_, '_>,
    ) -> Result<(), ActionError> {
        self.removing = matches!(request, EquipmentRequest::Unequip { .. });
        self.equipment = Some(
            cx.tick
                .actions
                .begin::<EquipmentMachine>(request, &mut cx.tick.cx)?,
        );
        Ok(())
    }

    /// Acquire one missing piece, let the shared equipment machine observe it
    /// worn, and only then consider the next piece.
    fn poll_survival(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        loop {
            let Some(survival) = self.survival.as_ref() else {
                unreachable!("survival polling requires survival loadout state");
            };
            let Some(item) = survival.items.get(self.worn_index) else {
                return Poll::Ready(Ok(StepOutcome {
                    progress: None,
                    evidence: cx.tick.cx.evidence(),
                    receipt: self.receipt.take(),
                }));
            };
            let snapshot = cx.tick.cx.snapshot();
            let Some(equipment) = snapshot.equipment() else {
                return Poll::Pending;
            };
            let Some(inventory) = snapshot.inventory() else {
                return Poll::Pending;
            };
            if has_item(equipment.value, item.id)
                || !self.gear_allowed(snapshot, survival.protect_worn, item.id)
            {
                self.worn_index += 1;
                continue;
            }
            if has_item(inventory.value, item.id) {
                return self.wear_survival_piece(cx, item.id, Arc::clone(&item.name));
            }
            let stock = snapshot.stock();
            if stock.banked_origin() == Origin::Session
                && stock.banked(item.id).is_some_and(|count| count <= 0)
            {
                self.worn_index += 1;
                continue;
            }
            return self.withdraw_survival_batch(cx);
        }
    }

    /// Whether the compile-time gear rules allow the survival piece to be worn.
    fn gear_allowed(&self, snapshot: SnapshotView<'_>, protect_worn: bool, item_id: i32) -> bool {
        let selected = self
            .selected
            .as_deref()
            .expect("survival loadout retains selected equipment facts");
        let managed_ids: &[i32] = if protect_worn { &self.keep_ids } else { &[] };
        crate::quester::compile::inventory::gear_allowed(
            selected,
            item_id,
            snapshot.stock(),
            managed_ids,
            &self.carried_ids,
            self.equipment_slots,
        )
    }

    fn wear_survival_piece(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        id: i32,
        name: Arc<str>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        self.begin_equipment(EquipmentRequest::Wear { id, name }, cx)?;
        Poll::Pending
    }

    /// Acquires all missing survival pieces that fit in the pack in one bank session,
    /// depositing first when the pack has no free slot.
    fn withdraw_survival_batch(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<StepOutcome, ActionError>> {
        if self.survival_attempted == Some(self.worn_index) {
            return Poll::Ready(Err(ActionError::Failed(Arc::from(
                "withdrawn loadout tier is not held",
            ))));
        }
        let snapshot = cx.tick.cx.snapshot();
        let (Some(free_slots), Some(equipment), Some(inventory)) = (
            snapshot.stock().free_slots(),
            snapshot.equipment(),
            snapshot.inventory(),
        ) else {
            return Poll::Pending;
        };
        let Some(survival) = self.survival.as_ref() else {
            unreachable!("survival polling requires survival loadout state");
        };
        let (bank, bank_required) = (survival.bank, survival.bank_required);
        let batch = self.collect_survival_withdraw_batch(
            snapshot,
            equipment.value,
            inventory.value,
            usize::try_from(free_slots.max(1)).unwrap_or(1),
        );
        let mut request = AcquireRequest::bank_actions(
            bank,
            crate::acquire::BankSequence {
                required: bank_required,
                partial_ok: batch.len() > 1 || snapshot.stock().banked_origin() != Origin::Session,
            },
            Arc::from(batch),
            cx.required_after,
        );
        if free_slots < 1 {
            request.deposit = Some(DepositSpec::Capacity {
                keep: Arc::clone(&self.keep_ids),
                slots: 1,
            });
        }
        self.bank = Some(AcquireRun::new(
            request,
            AcquirePlan::authored(),
            cx.banks,
            &cx.tick.cx,
        ));
        self.survival_attempted = Some(self.worn_index);
        Poll::Pending
    }

    fn collect_survival_withdraw_batch(
        &self,
        snapshot: SnapshotView<'_>,
        equipment: &[api::snapshot::ItemView],
        inventory: &[api::snapshot::ItemView],
        limit: usize,
    ) -> Vec<BankAction> {
        let Some(survival) = self.survival.as_ref() else {
            return Vec::new();
        };
        let stock = snapshot.stock();
        let mut actions = Vec::new();
        for item in survival.items.iter().skip(self.worn_index) {
            if actions.len() >= limit {
                break;
            }
            if has_item(equipment, item.id)
                || has_item(inventory, item.id)
                || !self.gear_allowed(snapshot, survival.protect_worn, item.id)
                || stock.banked(item.id).is_some_and(|count| count <= 0)
            {
                continue;
            }
            actions.push(BankAction::Withdraw {
                item: item.clone(),
                qty: 1,
            });
        }
        actions
    }

    /// Polls the equipment action in flight; `Ready(Ok)` continues the pass.
    fn poll_equipment(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<(), ActionError>> {
        let Some(handle) = &self.equipment else {
            return Poll::Ready(Ok(()));
        };
        match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(_)) => {
                self.equipment = None;
                if self.removing {
                    self.removing = false;
                } else if self.strip {
                    self.stripped = true;
                } else {
                    self.worn_index += 1;
                }
                Poll::Ready(Ok(()))
            }
        }
    }

    /// Polls the bank trip in flight; `Ready(Ok)` continues the pass once it is done.
    fn poll_bank(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<(), ActionError>> {
        let Some(bank) = &mut self.bank else {
            return Poll::Ready(Ok(()));
        };
        match bank.poll(cx.tick, OpenGate::Open) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
            Poll::Ready(Ok(AcquireOutcome::Done(receipt))) => {
                let receipt = receipt.last_bank.unwrap_or(BankReceipt {
                    complete: receipt.complete,
                    deposited: receipt.deposited,
                });
                self.receipt = Some(Arc::new(receipt) as Arc<dyn FamilyReceipt>);
                self.bank = None;
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => Poll::Ready(Err(
                ActionError::Unavailable(Arc::from("authored bank stage requested a child")),
            )),
        }
    }

    /// Removes one worn item that the exclusive loadout does not list; `Ready(Ok)` when none is
    /// left to remove.
    fn poll_exclusive(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<(), ActionError>> {
        if !self.exclusive {
            return Poll::Ready(Ok(()));
        }
        let snapshot = cx.tick.cx.snapshot();
        let Some(equipment) = snapshot.equipment() else {
            return Poll::Pending;
        };
        let Some(extra) = equipment
            .value
            .iter()
            .find(|row| row.count > 0 && !is_planned(&self.worn, row.def.id))
        else {
            return Poll::Ready(Ok(()));
        };
        self.remove_extra(cx, snapshot, extra)
    }

    /// Unequips one worn item that the exclusive loadout does not list, once the pack has room.
    fn remove_extra(
        &mut self,
        cx: &mut StepContext<'_, '_>,
        snapshot: SnapshotView<'_>,
        extra: &api::snapshot::ItemView,
    ) -> Poll<Result<(), ActionError>> {
        let stock = snapshot.stock();
        let (Some(held), Some(free)) = (stock.held(extra.def.id), stock.free_slots()) else {
            return Poll::Pending;
        };
        let space = if extra.def.stackable && held > 0 {
            i64::from(held) + i64::from(extra.count) <= i64::from(i32::MAX)
        } else {
            free > 0
        };
        if !space {
            return Poll::Ready(Err(ActionError::Blocked(Arc::from(
                "exclusive loadout: inventory space required to remove worn items",
            ))));
        }
        let Some(name) = extra.def.name.as_deref() else {
            return Poll::Ready(Err(ActionError::Unavailable(Arc::from(
                "exclusive loadout: worn item name unavailable",
            ))));
        };
        self.begin_equipment(
            EquipmentRequest::Unequip {
                id: extra.def.id,
                name: Arc::from(name),
            },
            cx,
        )?;
        Poll::Pending
    }

    /// The next worn item of the loadout to equip; `Ready(Ok(None))` once every slot is worn.
    fn next_wear(
        &mut self,
        cx: &mut StepContext<'_, '_>,
    ) -> Poll<Result<Option<EquipmentRequest>, ActionError>> {
        loop {
            let Some(items) = self.worn.get(self.worn_index) else {
                return Poll::Ready(Ok(None));
            };
            let snapshot = cx.tick.cx.snapshot();
            let Some(equipment) = snapshot.equipment() else {
                return Poll::Pending;
            };
            if items
                .iter()
                .any(|candidate| has_item(equipment.value, candidate.id))
            {
                self.worn_index += 1;
                continue;
            }
            let Some(inventory) = snapshot.inventory() else {
                return Poll::Pending;
            };
            let Some(item) = items
                .iter()
                .find(|candidate| has_item(inventory.value, candidate.id))
                .cloned()
            else {
                return Poll::Ready(Err(ActionError::Failed(Arc::from(
                    "withdrawn loadout tier is not held",
                ))));
            };
            return Poll::Ready(Ok(Some(EquipmentRequest::Wear {
                id: item.id,
                name: Arc::clone(&item.name),
            })));
        }
    }
}

/// Whether an observed row of the item id is held with a positive count.
fn has_item(rows: &[api::snapshot::ItemView], id: i32) -> bool {
    rows.iter().any(|row| row.count > 0 && row.def.id == id)
}

/// Whether one of the loadout's worn slots lists the item id.
fn is_planned(worn: &[Arc<[BankItem]>], id: i32) -> bool {
    worn.iter()
        .flat_map(|items| items.iter())
        .any(|wanted| wanted.id == id)
}

impl StepRun for LoadoutRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        std::task::ready!(self.poll_equipment(cx))?;
        std::task::ready!(self.poll_bank(cx))?;
        if self.survival.is_some() {
            return self.poll_survival(cx);
        }
        std::task::ready!(self.poll_exclusive(cx))?;
        if self.strip && !self.stripped {
            self.begin_equipment(
                EquipmentRequest::Strip {
                    keep: Arc::clone(&self.keep_ids),
                },
                cx,
            )?;
            return Poll::Pending;
        }
        match std::task::ready!(self.next_wear(cx))? {
            Some(request) => {
                self.begin_equipment(request, cx)?;
                Poll::Pending
            }
            None => Poll::Ready(Ok(StepOutcome {
                progress: None,
                evidence: cx.tick.cx.evidence(),
                receipt: self.receipt.take(),
            })),
        }
    }
    fn cancel(&mut self, actions: &mut NativeActions) {
        if let Some(bank) = &mut self.bank {
            bank.cancel(actions);
        }
        if let Some(handle) = self.equipment.take() {
            actions.cancel(handle);
        }
    }

    fn transfer_in_flight(&self) -> bool {
        self.bank
            .as_ref()
            .is_some_and(AcquireRun::transfer_in_flight)
    }

    fn interrupt_transfer(&mut self, actions: &mut NativeActions) {
        if let Some(bank) = &mut self.bank {
            bank.interrupt_transfer(actions);
        }
    }
}
