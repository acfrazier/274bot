//! Status publication for the active run.

use super::super::compile::CompiledSequence;
use super::super::provision::ProvisionPhase;
use super::*;
use crate::native::{ScriptStatus, StatusValue};
use crate::quester::compile::CompiledStep;
use crate::CompiledId;
use api::selected::{Knowledge, Truth};

/// The step the status names: the parked step while one is parked, else the
/// live cursor.
struct Shown<'a> {
    parked: Option<&'a ParkedStep>,
    sequence_index: usize,
    step_index: usize,
    sequence: Option<&'a CompiledSequence>,
    current: Option<&'a CompiledStep>,
}

impl Quester {
    pub(super) fn emit_status(&mut self, output: &mut dyn NativeOutput, phase: NativePhase) {
        let phase = if !self.queue_fields.is_empty()
            && (phase == NativePhase::Complete
                || (phase == NativePhase::Blocked
                    && !matches!(
                        self.last_error_kind,
                        QuesterFailureKind::ManualMovement
                            | QuesterFailureKind::MaxDeaths
                            | QuesterFailureKind::NeedsEvidence
                    ))) {
            NativePhase::Working
        } else {
            phase
        };
        self.dirty = false;
        let outcome = self
            .step
            .as_ref()
            .and_then(|step| step.in_flight_outcome())
            .or(self.last_outcome.as_ref());
        let combat_status = self.last_combat.as_ref().or(outcome);
        let receipt = combat_status.and_then(|outcome| outcome.receipt.as_ref());
        self.published_receipt = receipt.map(Arc::clone);
        let journal = self.journal_text.take();
        let fields = self.status_fields(outcome, combat_status, journal);
        output.status(ScriptStatus {
            run: self.run,
            card: CompiledId("Quester"),
            phase,
            active_settings: 1,
            pending_settings: None,
            fields: fields.into(),
            survival: self.survival_report(),
            failure: (phase == NativePhase::Blocked).then(|| self.blocked_failure()),
        });
    }

    /// The published fields, in the order the status lists them.
    fn status_fields(
        &self,
        outcome: Option<&StepOutcome>,
        combat_status: Option<&StepOutcome>,
        journal: Option<Arc<str>>,
    ) -> Vec<StatusField> {
        let shown = self.shown();
        let colour = self.colour_word();
        let action = self.action_word(&shown);
        let mut fields = self.quest_fields();
        self.identity_fields(&mut fields, colour, action);
        fields.push(StatusField {
            key: "step_id",
            label: "Step",
            value: StatusValue::Text(step_id(&shown)),
        });
        self.child_fields(&mut fields);
        self.position_fields(&mut fields, &shown);
        self.attempt_fields(&mut fields, &shown);
        self.setup_fields(&mut fields, &shown);
        self.provision_fields(&mut fields);
        append_combat_status(&mut fields, combat_status);
        ground_fields(&mut fields, outcome);
        self.quest_progress_fields(&mut fields);
        if let Some(text) = journal {
            fields.push(StatusField {
                key: "journal_lines",
                label: "Journal",
                value: StatusValue::Text(text),
            });
        }
        if let Some(hint) = self
            .stage
            .as_ref()
            .and_then(|stage| self.path.progress.varp_hint(stage))
        {
            fields.push(StatusField {
                key: "varp_hint",
                label: "Fixture stage hint",
                value: StatusValue::Integer(i64::from(hint)),
            });
        }
        self.detail_fields(&mut fields);
        self.failure_fields(&mut fields);
        fields
    }

    /// The step the status names: the parked step while one is parked, else the
    /// live cursor.
    fn shown(&self) -> Shown<'_> {
        let parked = if self.parked {
            self.parked_step.as_ref()
        } else {
            None
        };
        let sequence_index = parked.map_or(self.seq_index, |parked| parked.sequence_index);
        let step_index = parked.map_or(self.step_index, |parked| parked.step_index);
        let sequence = self.path.sequences.get(sequence_index);
        let current = parked
            .and_then(|parked| {
                if parked.in_prelude {
                    self.path.prelude.get(parked.step_index)
                } else {
                    self.path
                        .sequences
                        .get(parked.sequence_index)?
                        .steps
                        .get(parked.step_index)
                }
            })
            .or_else(|| self.current_step());
        Shown {
            parked,
            sequence_index,
            step_index,
            sequence,
            current,
        }
    }

    fn colour_word(&self) -> &'static str {
        if self.stage.as_ref() == Some(&self.path.colour_complete) {
            "complete"
        } else if self.stage.as_ref() == Some(&self.path.colour_not_started) {
            "not_started"
        } else if self.stage.is_some() {
            "in_progress"
        } else {
            "unknown"
        }
    }

    fn action_word(&self, shown: &Shown<'_>) -> &'static str {
        let provision = self.provisioner.status();
        let provisioning = matches!(
            provision.phase,
            ProvisionPhase::Scanning
                | ProvisionPhase::Spillover
                | ProvisionPhase::Withdrawing
                | ProvisionPhase::Closing
        );
        if self.parked {
            "blocked"
        } else if provisioning {
            "banking"
        } else if self.waiting.is_some() || self.needs_read || self.settling {
            "waiting"
        } else {
            step_action(shown.current)
        }
    }

    /// The quest's own fields: its display name, stage, deaths, read request
    /// and survival report.
    fn quest_fields(&self) -> Vec<StatusField> {
        let stage = self
            .stage
            .as_ref()
            .map(|s| StatusValue::Text(Arc::from(s.0.as_ref())))
            .unwrap_or(StatusValue::Text(Arc::from("unknown")));
        vec![
            StatusField {
                key: "display",
                label: "Quest",
                value: StatusValue::Text(Arc::clone(&self.path.display_name)),
            },
            StatusField {
                key: "stage",
                label: "Stage",
                value: stage,
            },
            StatusField {
                key: "deaths",
                label: "Deaths",
                value: StatusValue::Integer(i64::from(self.prior_deaths) + i64::from(self.deaths)),
            },
            StatusField {
                key: "needs_read",
                label: "Reading progress",
                value: StatusValue::Truth(if self.needs_read || self.read_requested {
                    Truth::True
                } else {
                    Truth::False
                }),
            },
            StatusField {
                key: "survival",
                label: "Survival",
                value: StatusValue::Text(format!("{}", self.survival.report()).into()),
            },
        ]
    }

    /// The quest's identity: its id, colour, and what it is doing now.
    fn identity_fields(&self, fields: &mut Vec<StatusField>, colour: &str, action: &str) {
        fields.extend([
            StatusField {
                key: "quest_id",
                label: "Quest ID",
                value: StatusValue::Text(Arc::from(self.path.id.0.as_ref())),
            },
            StatusField {
                key: "colour",
                label: "Quest colour",
                value: StatusValue::Text(Arc::from(colour)),
            },
            StatusField {
                key: "action_state",
                label: "Action",
                value: StatusValue::Text(Arc::from(action)),
            },
        ]);
    }

    /// The acquisition child of the step in flight, or the last failed one.
    fn child_fields(&self, fields: &mut Vec<StatusField>) {
        let active_child = self.step.as_ref().and_then(|run| {
            Some((
                Arc::clone(run.child_recipe_id()?),
                Arc::clone(&run.child_step_id()?.0),
            ))
        });
        let child = active_child.or_else(|| self.failed_acquisition_child.clone());
        static EMPTY_CHILD: std::sync::LazyLock<Arc<str>> =
            std::sync::LazyLock::new(|| Arc::from(""));
        fields.push(StatusField {
            key: "child_recipe_id",
            label: "Acquisition recipe",
            value: StatusValue::Text(child.as_ref().map_or_else(
                || Arc::clone(&EMPTY_CHILD),
                |(recipe, _)| Arc::clone(recipe),
            )),
        });
        fields.push(StatusField {
            key: "child_step_id",
            label: "Acquisition child",
            value: StatusValue::Text(
                child
                    .as_ref()
                    .map_or_else(|| Arc::clone(&EMPTY_CHILD), |(_, step)| Arc::clone(step)),
            ),
        });
    }

    /// Where the quest stands: the sequence, the step, and what is left of it.
    fn position_fields(&self, fields: &mut Vec<StatusField>, shown: &Shown<'_>) {
        let remaining_steps = match shown.parked.filter(|parked| parked.in_prelude) {
            Some(_) => self.path.prelude.len().saturating_sub(shown.step_index),
            None => shown
                .sequence
                .map_or(0, |seq| seq.steps.len().saturating_sub(shown.step_index)),
        };
        for (key, label, value) in [
            ("sequence", "Sequence", shown.sequence_index as i64),
            (
                "sequence_count",
                "Sequence count",
                self.path.sequences.len() as i64,
            ),
            ("step_index", "Step index", shown.step_index as i64),
            ("remaining_steps", "Remaining steps", remaining_steps as i64),
            ("attempts", "Attempts", i64::from(self.attempts)),
            (
                "no_progress",
                "Unchanged steps",
                i64::from(self.watchdog.unchanged()),
            ),
        ] {
            fields.push(StatusField {
                key,
                label,
                value: StatusValue::Integer(value),
            });
        }
    }

    /// The step's attempt count, and its stop when the attempt budget is spent.
    fn attempt_fields(&self, fields: &mut Vec<StatusField>, shown: &Shown<'_>) {
        let budget_stop_spent = shown.parked.is_some()
            && shown
                .current
                .and_then(|step| step.attempt_budget.as_ref())
                .is_some_and(|budget| self.step_attempts >= budget.max_attempts);
        if let Some(receipt) = self.last_attempt_receipt.as_deref() {
            if let Some(attempts) = receipt.attempt_count() {
                fields.push(StatusField {
                    key: "step_attempts",
                    label: "Step attempts",
                    value: StatusValue::Integer(i64::from(attempts)),
                });
            }
            if budget_stop_spent {
                if let Some(stop) = receipt.attempt_stop() {
                    fields.push(StatusField {
                        key: "step_stop",
                        label: "Step stop",
                        value: StatusValue::Text(Arc::clone(stop)),
                    });
                }
            }
        }
    }

    /// The queue, the stats check, the selected revision, and the step's own
    /// tactic and comment.
    fn setup_fields(&self, fields: &mut Vec<StatusField>, shown: &Shown<'_>) {
        fields.extend_from_slice(&self.queue_fields);
        fields.extend_from_slice(&self.required_vs_live);
        fields.push(StatusField {
            key: "tested_stats_warning",
            label: "Tested stats warning",
            value: StatusValue::Text(Arc::clone(&self.tested_stats_warning)),
        });
        fields.push(StatusField {
            key: "selected_revision",
            label: "Selected revision",
            value: StatusValue::Integer(i64::from(self.selected.revision())),
        });
        fields.push(StatusField {
            key: "tactic",
            label: "Combat tactic",
            value: StatusValue::Text(
                shown
                    .current
                    .and_then(|step| step.tactic.clone())
                    .unwrap_or_else(|| Arc::from("")),
            ),
        });
        fields.push(StatusField {
            key: "role",
            label: "Role",
            value: StatusValue::Text(
                self.path
                    .role
                    .as_ref()
                    .map_or_else(|| Arc::from(""), |role| Arc::clone(&role.0)),
            ),
        });
        fields.push(StatusField {
            key: "step_comment",
            label: "Step comment",
            value: StatusValue::Text(
                shown
                    .current
                    .and_then(|step| step.comment.clone())
                    .unwrap_or_else(|| Arc::from("")),
            ),
        });
    }

    /// Provisioning, the active loadout, the coin float, and the bank's stock.
    fn provision_fields(&self, fields: &mut Vec<StatusField>) {
        let provision = self.provisioner.status();
        fields.extend([
            StatusField {
                key: "provision",
                label: "Provisioning",
                value: StatusValue::Text(format!("{:?}", provision.phase).into()),
            },
            StatusField {
                key: "provision_item",
                label: "Provision item",
                value: StatusValue::Text(Arc::from(provision.item.unwrap_or(""))),
            },
            StatusField {
                key: "provision_need",
                label: "Needed",
                value: StatusValue::Integer(i64::from(provision.need)),
            },
            StatusField {
                key: "provision_pack",
                label: "In pack",
                value: StatusValue::Integer(i64::from(provision.pack)),
            },
            StatusField {
                key: "bank_known",
                label: "Bank observed",
                value: StatusValue::Truth(if provision.bank_known {
                    Truth::True
                } else {
                    Truth::Unknown
                }),
            },
            StatusField {
                key: "provision_attempts",
                label: "Provision attempts",
                value: StatusValue::Integer(i64::from(provision.attempts)),
            },
            StatusField {
                key: "active_loadout",
                label: "Active loadout",
                value: StatusValue::Text(
                    self.active_loadout.clone().unwrap_or_else(|| Arc::from("")),
                ),
            },
        ]);
        self.coin_fields(fields);
        if let Some(bank) = provision.bank {
            fields.push(StatusField {
                key: "provision_bank",
                label: "In bank",
                value: StatusValue::Integer(i64::from(bank)),
            });
        }
    }

    /// The coin float the quest draws, and the carry drawn so far.
    fn coin_fields(&self, fields: &mut Vec<StatusField>) {
        fields.extend([
            StatusField {
                key: "coin_float",
                label: "Coin float",
                value: StatusValue::Integer(i64::from(self.path.provisioning.coin_float)),
            },
            StatusField {
                key: "coin_drawn",
                label: "Coin float drawn",
                value: StatusValue::Truth(if self.provisioner.coin_drawn() {
                    Truth::True
                } else {
                    Truth::False
                }),
            },
            StatusField {
                key: "carry_drawn",
                label: "Carry drawn row bits",
                value: StatusValue::Text(format!("{:016x}", self.provisioner.carry_drawn()).into()),
            },
        ]);
    }

    /// The quest's progress record and the rule it matched.
    fn quest_progress_fields(&self, fields: &mut Vec<StatusField>) {
        if let Some(progress) = &self.progress {
            fields.push(StatusField {
                key: "quest",
                label: "Progress",
                value: StatusValue::Quest(Arc::clone(progress)),
            });
            fields.push(StatusField {
                key: "rule",
                label: "Matched rule",
                value: StatusValue::Text(match &progress.rule {
                    Knowledge::Known(rule) => Arc::clone(&rule.0),
                    Knowledge::Unknown(_) | Knowledge::Partial { .. } => Arc::from("unknown"),
                }),
            });
        }
    }

    /// Why the step waits or last failed, and why the quest is blocked or stopped.
    fn detail_fields(&self, fields: &mut Vec<StatusField>) {
        let detail = match (&self.waiting, &self.last_error) {
            (Some((reason, name)), _) => Some(("waiting_for", *reason, name)),
            (None, Some(reason)) => Some(("last_failure", "Last failure", reason)),
            (None, None) => None,
        };
        if let Some((key, label, value)) = detail {
            fields.push(StatusField {
                key,
                label,
                value: StatusValue::Text(Arc::clone(value)),
            });
        }
    }

    /// The block reason while parked, and the survival stop while it holds.
    fn failure_fields(&self, fields: &mut Vec<StatusField>) {
        if self.parked {
            fields.push(StatusField {
                key: "block_reason",
                label: "Blocked",
                value: StatusValue::Text(self.blocked_failure().message),
            });
        }
        if let Some(stopped) = self
            .poison_stop
            .stopped()
            .filter(|_| self.survival.parked().is_some())
        {
            fields.push(StatusField {
                key: "survival_stop",
                label: "Stopped",
                value: StatusValue::Text(Arc::clone(&stopped.reason)),
            });
        }
    }
}

/// The id of the step the status names: the parked step, else the live step.
fn step_id(shown: &Shown<'_>) -> Arc<str> {
    match (shown.parked, shown.current) {
        (Some(parked), _) => Arc::clone(&parked.id),
        (None, Some(step)) => Arc::clone(&step.id.0),
        (None, None) => Arc::from(""),
    }
}

/// The action word of a step that is not parked and not provisioning.
fn step_action(current: Option<&CompiledStep>) -> &'static str {
    match current.map(|step| step.kind.as_ref()) {
        Some("walk") => "walking",
        Some("talk") => "talking",
        Some("combat") => "fighting",
        Some("bank" | "loadout") => "banking",
        _ => "working",
    }
}

/// The ground pickup the step observed, when its receipt carries one.
fn ground_fields(fields: &mut Vec<StatusField>, outcome: Option<&StepOutcome>) {
    if let Some(receipt) = outcome
        .and_then(|outcome| outcome.receipt.as_ref())
        .and_then(|receipt| {
            receipt
                .as_any()
                .downcast_ref::<super::super::families::timed_ground::TimedGroundReceipt>()
        })
    {
        fields.extend([
            StatusField {
                key: "ground_waited_ticks",
                label: "Ground pickup observed ticks",
                value: StatusValue::Integer(
                    i64::try_from(receipt.waited_ticks).unwrap_or(i64::MAX),
                ),
            },
            StatusField {
                key: "ground_held",
                label: "Ground pickup held",
                value: StatusValue::Integer(i64::from(receipt.held)),
            },
        ]);
    }
}
