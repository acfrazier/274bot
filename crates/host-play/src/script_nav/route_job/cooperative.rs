use super::*;

impl CooperativeJob for RouteJob {
    type Output = RouteJobOutput;
    type Error = RouteJobError;
    type Phase = nav_planner::contract::RoutePhase;

    fn step(
        &mut self,
        ctx: &mut StepContext<'_, Self::Phase>,
    ) -> StepOutcome<Self::Output, Self::Error> {
        match ctx.checkpoint() {
            Checkpoint::Continue => {}
            Checkpoint::Yield | Checkpoint::Cancel(_) => return StepOutcome::Yielded,
        }
        loop {
            match ctx.checkpoint() {
                Checkpoint::Continue => {}
                Checkpoint::Yield | Checkpoint::Cancel(_) => return StepOutcome::Yielded,
            }
            match self.stage {
                RouteJobStage::Targets => {
                    let finished = self.advance_targets();
                    if finished {
                        if let Err(error) = self.start_arrival_filter() {
                            return StepOutcome::Failed(error);
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::Arrival => {
                    let Some(future) = self.arrival_future.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let mut poll_context = Context::from_waker(Waker::noop());
                    match future.as_mut().poll(&mut poll_context) {
                        Poll::Ready(targets) => {
                            self.targets = targets;
                            self.arrival_future = None;
                            if let Err(error) = self.prepare_search_targets() {
                                return StepOutcome::Failed(error);
                            }
                        }
                        Poll::Pending => match ctx.consume_unit() {
                            Checkpoint::Continue => {}
                            Checkpoint::Yield | Checkpoint::Cancel(_) => {
                                return StepOutcome::Yielded;
                            }
                        },
                    }
                }
                RouteJobStage::CopyTargets => {
                    if self.advance_goal_copy() {
                        continue;
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::CopyAvoid => {
                    if let Some(&avoid) = self.request.avoid().get(self.search_avoid_index) {
                        self.search_avoid.push(avoid);
                        self.search_avoid_index += 1;
                    } else {
                        self.stage = RouteJobStage::Search;
                        continue;
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::PlanRows => {
                    let done = {
                        let Some(cursor) = self.planning_cursor.as_mut() else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        let Some(missing) = self.missing_requirements.as_ref() else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        cursor.advance(&self.request.bank, missing)
                    };
                    if done {
                        let Some(rows) = self
                            .planning_cursor
                            .take()
                            .and_then(|mut cursor| cursor.take_rows())
                        else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        if self.search_purpose == RouteSearchPurpose::MissingTargets {
                            self.fetchable_rows = Some(rows);
                            self.fetchable_rows_planned = true;
                            if let Err(error) = self.start_fetchable_overlay() {
                                return StepOutcome::Failed(error);
                            }
                        } else {
                            self.planned_rows = Some(rows);
                            if let Err(error) = self.start_bank_cursor() {
                                return StepOutcome::Failed(error);
                            }
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::BankPlan => {
                    let done = {
                        let Some(cursor) = self.bank_cursor.as_mut() else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        let bank = self
                            .planned_rows
                            .as_deref()
                            .unwrap_or(self.request.bank.as_slice());
                        let Some(missing) = self.missing_requirements.as_ref() else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        cursor.advance(
                            missing,
                            &self.state,
                            bank,
                            self.request.world.banks(),
                            self.request.from,
                            &self.request.world.collision,
                        )
                    };
                    if done {
                        let has_access = self
                            .bank_cursor
                            .as_ref()
                            .and_then(BankFetchCursor::planned_access)
                            .is_some();
                        if has_access {
                            self.schedule_search(RouteSearchPurpose::BankAccess);
                        } else if let Some(plan) = self
                            .bank_cursor
                            .take()
                            .and_then(|mut cursor| cursor.take_plan())
                        {
                            self.bank_plan = Some(plan);
                            self.bank_plan_capture_step = 0;
                            self.stage = RouteJobStage::ApplyBankPlan;
                        } else {
                            self.bank_cursor = None;
                            self.advance_target_after_bank_failure();
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::FetchableEdges => {
                    if !self.fetchable_overlay_ready {
                        let captured = {
                            let Some(edges) = self.fetchable_edges.as_mut() else {
                                return StepOutcome::Failed(RouteJobError::ResultShape);
                            };
                            edges.capture_strict(&self.request.world.graph, &self.state)
                        };
                        if captured {
                            self.stage = RouteJobStage::FetchableState;
                        }
                    } else {
                        let opened = {
                            let Some(edges) = self.fetchable_edges.as_mut() else {
                                return StepOutcome::Failed(RouteJobError::ResultShape);
                            };
                            edges.opens_next(&self.request.world.graph, &self.state)
                        };
                        match opened {
                            Some(true) => {
                                if let Err(error) = self.prepare_goal_copy(
                                    RouteGoalCopy::Fetchable,
                                    RouteSearchPurpose::FetchableFirst,
                                ) {
                                    return StepOutcome::Failed(error);
                                }
                            }
                            Some(false) => {
                                let next = if let Some(route) = self.strict_fallback.take() {
                                    self.outcome = Some(RouteJobOutcome::Route(route));
                                    RouteRestoreNext::AssessRoute
                                } else {
                                    RouteRestoreNext::Diagnostics
                                };
                                if let Err(error) = self.start_restore_fetchable(next) {
                                    return StepOutcome::Failed(error);
                                }
                            }
                            None => {}
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::FetchableState => {
                    let Some(cursor) = self.fetchable_cursor.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let Some(state) = Arc::get_mut(&mut self.state) else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    match cursor.advance(state) {
                        Ok(true) => {
                            self.fetchable_overlay_ready = true;
                            self.stage = RouteJobStage::FetchableEdges;
                        }
                        Ok(false) => {}
                        Err(_) => return StepOutcome::Failed(RouteJobError::Allocation),
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::RestoreFetchable => {
                    let Some(cursor) = self.fetchable_cursor.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let Some(state) = Arc::get_mut(&mut self.state) else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let restored = cursor.restore_next(state);
                    if restored {
                        if let Err(error) = self.finish_fetchable_restore() {
                            return StepOutcome::Failed(error);
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::ApplyBankPlan => {
                    if !self.bank_undo_reserved {
                        let missing_capacity = self.submission.plan_item_rows;
                        let Some(capacity) = missing_capacity.checked_mul(2) else {
                            return StepOutcome::Failed(RouteJobError::Budget);
                        };
                        if self.bank_undo.try_reserve_exact(capacity).is_err() {
                            return StepOutcome::Failed(RouteJobError::Allocation);
                        }
                        self.bank_undo_reserved = true;
                    }
                    let Some(plan) = self.bank_plan.as_ref() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    if let Some(step) = plan.steps().get(self.bank_plan_capture_step) {
                        let id = match step {
                            BankStep::Withdraw { id, .. }
                            | BankStep::WithdrawXAmount { id, .. }
                            | BankStep::Wear { id } => Some(*id),
                            _ => None,
                        };
                        if let Some(id) = id {
                            self.bank_undo.push(RouteBankUndo {
                                id,
                                inventory: self.state.inv.get(&id).copied(),
                                worn: self.state.worn.contains(&id),
                            });
                        }
                        self.bank_plan_capture_step += 1;
                        match ctx.consume_unit() {
                            Checkpoint::Continue => {}
                            Checkpoint::Yield | Checkpoint::Cancel(_) => {
                                return StepOutcome::Yielded;
                            }
                        }
                        continue;
                    }
                    if !self.bank_apply_reserved {
                        let missing_capacity = self.submission.plan_item_rows;
                        let Some(state) = Arc::get_mut(&mut self.state) else {
                            return StepOutcome::Failed(RouteJobError::ResultShape);
                        };
                        if state.inv.try_reserve(missing_capacity).is_err()
                            || state.worn.try_reserve(missing_capacity).is_err()
                        {
                            return StepOutcome::Failed(RouteJobError::Allocation);
                        }
                        self.bank_apply_reserved = true;
                    }
                    let Some(state) = Arc::get_mut(&mut self.state) else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let Some(plan) = self.bank_plan.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    if plan.apply_next(state) {
                        self.schedule_search(RouteSearchPurpose::PostBank);
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::RollbackBankState => {
                    if self.bank_rollback_index == 0 {
                        self.bank_undo.clear();
                        self.bank_plan = None;
                        self.bank_apply_reserved = false;
                        self.bank_undo_reserved = false;
                        self.bank_plan_capture_step = 0;
                        self.bank_plan_apply_step = 0;
                        self.finish_bank_failure();
                        continue;
                    }
                    self.bank_rollback_index -= 1;
                    let undo = self.bank_undo[self.bank_rollback_index];
                    let Some(state) = Arc::get_mut(&mut self.state) else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    if let Some(count) = undo.inventory {
                        state.inv.insert(undo.id, count);
                    } else {
                        state.inv.remove(&undo.id);
                    }
                    if undo.worn {
                        state.worn.insert(undo.id);
                    } else {
                        state.worn.remove(&undo.id);
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::CopyBankAvoid => {
                    if let Some(&avoid) = self.request.avoid().get(self.bank_avoid_index) {
                        self.bank_avoid_copy.push(avoid);
                        self.bank_avoid_index += 1;
                    } else {
                        self.stage = RouteJobStage::Assess;
                        continue;
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::BeginDiagnostics => {
                    // A concrete item shortfall is the most actionable cause.
                    // Look for it before mainland-wide policy checks.
                    if let Err(error) = self.schedule_carry_diagnostics() {
                        return StepOutcome::Failed(error);
                    }
                    continue;
                }
                RouteJobStage::Diagnostics => {
                    let Some(missing) = self.missing_requirements.as_ref() else {
                        self.stage = RouteJobStage::Assess;
                        continue;
                    };
                    match missing.requirement_at(self.missing_diag_index) {
                        Some(MissingReqView::Carry { id, count }) => {
                            if let Err(error) =
                                self.record_missing_carry(MissingCarry { id, count })
                            {
                                return StepOutcome::Failed(error);
                            }
                            self.missing_diag_index += 1;
                        }
                        // A worn alternative is not a carry row; the refusal
                        // text reads it, and later carry rows still need
                        // recording.
                        Some(MissingReqView::WearAny { .. }) => self.missing_diag_index += 1,
                        None => {
                            self.stage = RouteJobStage::Assess;
                            continue;
                        }
                    }
                    match ctx.consume_unit() {
                        Checkpoint::Continue => {}
                        Checkpoint::Yield | Checkpoint::Cancel(_) => {
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::Search => {
                    if self.search_cursor.is_none() {
                        if let Err(error) = self.start_search() {
                            return StepOutcome::Failed(error);
                        }
                        continue;
                    }
                    let step = self
                        .search_cursor
                        .as_mut()
                        .expect("search cursor is present")
                        .advance(ctx);
                    match step {
                        CursorStep::Yielded => {
                            if self.diagnostics_started
                                && self.diagnostic_settled.saturating_add(
                                    self.search_cursor
                                        .as_ref()
                                        .expect("search cursor is present")
                                        .forward_settled(),
                                ) >= self.diagnostic_budget()
                            {
                                self.finish_diagnostics_at_budget();
                                continue;
                            }
                            return StepOutcome::Yielded;
                        }
                        CursorStep::Cancelled(_) => return StepOutcome::Yielded,
                        CursorStep::Failed(_) => return StepOutcome::Failed(RouteJobError::Search),
                        CursorStep::Complete(completion) => {
                            if self.diagnostics_started {
                                self.diagnostic_settled = self
                                    .diagnostic_settled
                                    .saturating_add(completion.forward_settled());
                            }
                            self.search_cursor = None;
                            let settled = completion.forward_settled();
                            let (search, _state) = completion.into_parts();
                            if let Err(error) = self.handle_search(search, settled) {
                                return StepOutcome::Failed(error);
                            }
                            if self.diagnostics_started
                                && self.diagnostic_settled >= self.diagnostic_budget()
                                && self.stage != RouteJobStage::Diagnostics
                            {
                                self.finish_diagnostics_at_budget();
                            }
                            self.boundary_ready = true;
                            return StepOutcome::Yielded;
                        }
                    }
                }
                RouteJobStage::Assess => {
                    if self.assessment_future.is_none() {
                        if let Err(error) = self.start_assessment() {
                            return StepOutcome::Failed(error);
                        }
                    }
                    let Some(future) = self.assessment_future.as_mut() else {
                        return StepOutcome::Failed(RouteJobError::ResultShape);
                    };
                    let mut poll_context = Context::from_waker(Waker::noop());
                    match future.as_mut().poll(&mut poll_context) {
                        Poll::Ready(Ok((outcome, assessment, permitted))) => {
                            self.assessment_future = None;
                            self.outcome = Some(if permitted {
                                outcome
                            } else {
                                RouteJobOutcome::NoPath
                            });
                            self.assessment = assessment;
                            if !permitted {
                                self.refusal = Some(
                                    if self
                                        .request
                                        .admission
                                        .escape
                                        .is_some_and(crate::admission::escape_live)
                                    {
                                        script::native::WalkRefusal::EscapeInProgress
                                    } else if let Some(assessment) = self.assessment.as_ref() {
                                        crate::admission::verdict_refusal(assessment.verdict)
                                    } else {
                                        script::native::WalkRefusal::NoRouteWithinBounds {
                                            tried: 0,
                                            last: None,
                                        }
                                    },
                                );
                            }
                            self.stage = RouteJobStage::Complete;
                        }
                        Poll::Ready(Err(error)) => return StepOutcome::Failed(error),
                        Poll::Pending => match ctx.consume_unit() {
                            Checkpoint::Continue => {}
                            Checkpoint::Yield | Checkpoint::Cancel(_) => {
                                return StepOutcome::Yielded;
                            }
                        },
                    }
                }
                RouteJobStage::Complete => match ctx.checkpoint() {
                    Checkpoint::Continue => {
                        return StepOutcome::Completed(self.finish());
                    }
                    Checkpoint::Yield | Checkpoint::Cancel(_) => {
                        return StepOutcome::Yielded;
                    }
                },
            }
        }
    }

    fn retained(&self) -> RetainedState {
        RetainedState::clean(
            self.submission
                .input_bytes
                .saturating_add(self.submission.scratch_bytes),
        )
    }
}
