//! Loadout observation wait and the loadout run machine.

use super::*;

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
            if equipment
                .value
                .iter()
                .any(|row| row.count > 0 && row.def.id == item.id)
            {
                self.worn_index += 1;
                continue;
            }
            let selected = self
                .selected
                .as_deref()
                .expect("survival loadout retains selected equipment facts");
            let managed_ids: &[i32] = if survival.protect_worn {
                &self.keep_ids
            } else {
                &[]
            };
            if !crate::quester::compile::inventory::gear_allowed(
                selected,
                item.id,
                snapshot.stock(),
                managed_ids,
                &self.carried_ids,
                self.equipment_slots,
            ) {
                self.worn_index += 1;
                continue;
            }
            if inventory
                .value
                .iter()
                .any(|row| row.count > 0 && row.def.id == item.id)
            {
                self.begin_equipment(
                    EquipmentRequest::Wear {
                        id: item.id,
                        name: Arc::clone(&item.name),
                    },
                    cx,
                )?;
                return Poll::Pending;
            }
            let stock = snapshot.stock();
            // Session memory is authoritative: the caller can report this
            // optional kit piece as unmet instead of blocking provisioning.
            if stock.banked_origin() == Origin::Session
                && stock.banked(item.id).is_some_and(|count| count <= 0)
            {
                self.worn_index += 1;
                continue;
            }
            if self.survival_attempted == Some(self.worn_index) {
                return Poll::Ready(Err(ActionError::Failed(Arc::from(
                    "withdrawn loadout tier is not held",
                ))));
            }
            let Some(free_slots) = stock.free_slots() else {
                return Poll::Pending;
            };
            let mut request = AcquireRequest::bank_actions(
                survival.bank,
                survival.bank_required,
                Arc::from([BankAction::Withdraw {
                    item: item.clone(),
                    qty: 1,
                }]),
                false,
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
            return Poll::Pending;
        }
    }
}
impl StepRun for LoadoutRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        if let Some(handle) = &self.equipment {
            match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(_)) => {
                    self.equipment = None;
                    if self.removing {
                        self.removing = false;
                    } else if self.strip {
                        self.stripped = true;
                    } else {
                        self.worn_index += 1;
                    }
                }
            }
        }
        if let Some(bank) = &mut self.bank {
            match bank.poll(cx.tick, OpenGate::Open) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Ready(Ok(AcquireOutcome::Done(receipt))) => {
                    let receipt = receipt.last_bank.unwrap_or(BankReceipt {
                        complete: receipt.complete,
                        deposited: receipt.deposited,
                    });
                    self.receipt = Some(Arc::new(receipt) as Arc<dyn FamilyReceipt>);
                    self.bank = None;
                }
                Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => {
                    return Poll::Ready(Err(ActionError::Unavailable(Arc::from(
                        "authored bank stage requested a child",
                    ))));
                }
            }
        }
        if self.survival.is_some() {
            return self.poll_survival(cx);
        }
        // Exclusive stripping follows the trip without a separate Close. On
        // 289, Unequip/Strip is accepted while open and closes the bank itself.
        if self.exclusive {
            let snapshot = cx.tick.cx.snapshot();
            let Some(equipment) = snapshot.equipment() else {
                return Poll::Pending;
            };
            if let Some(extra) = equipment.value.iter().find(|row| {
                row.count > 0
                    && !self
                        .worn
                        .iter()
                        .any(|items| items.iter().any(|wanted| wanted.id == row.def.id))
            }) {
                let stock = snapshot.stock();
                let (Some(held), Some(free)) = (stock.held(extra.def.id), stock.free_slots())
                else {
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
                return Poll::Pending;
            }
        }
        let request = loop {
            if self.strip && !self.stripped {
                break Some(EquipmentRequest::Strip {
                    keep: Arc::clone(&self.keep_ids),
                });
            }
            let Some(items) = self.worn.get(self.worn_index) else {
                break None;
            };
            let snapshot = cx.tick.cx.snapshot();
            let Some(equipment) = snapshot.equipment() else {
                return Poll::Pending;
            };
            if equipment.value.iter().any(|row| {
                row.count > 0 && items.iter().any(|candidate| candidate.id == row.def.id)
            }) {
                self.worn_index += 1;
                continue;
            }
            let Some(inventory) = snapshot.inventory() else {
                return Poll::Pending;
            };
            let Some(item) = items
                .iter()
                .find(|candidate| {
                    inventory
                        .value
                        .iter()
                        .any(|row| row.count > 0 && row.def.id == candidate.id)
                })
                .cloned()
            else {
                return Poll::Ready(Err(ActionError::Failed(Arc::from(
                    "withdrawn loadout tier is not held",
                ))));
            };
            break Some(EquipmentRequest::Wear {
                id: item.id,
                name: Arc::clone(&item.name),
            });
        };
        if let Some(request) = request {
            self.begin_equipment(request, cx)?;
            return Poll::Pending;
        }
        Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: self.receipt.take(),
        }))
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
