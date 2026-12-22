//! Regression tests for table execution failure reporting in `runner::table`.

use script::{
    RunState, ScriptLifecycleReceipt, ScriptTerminalState, SlotExecutionObservation,
    SlotExecutionRef,
};

use crate::evidence::{TableExecutionTrace, TableSlotObservation};
use crate::{Proof, Scenario, ScenarioRunner, ScenarioSettings, Seed, Step, StepKind, Wait};

fn test_table_runner() -> (ScenarioRunner, SlotExecutionRef, TableExecutionTrace) {
    let scenario = Scenario {
        name: "table_failure_reason",
        seed: Seed {
            profiles: vec![("tester", "pass")],
            mainland: false,
        },
        companions: Vec::new(),
        steps: vec![Step {
            name: "start",
            kind: StepKind::StartScript,
            wait: Wait {
                arm: Proof::ItemId { id: 995, count: 1 },
                budget_ticks: 10,
            },
        }],
        proof: Proof::ItemId { id: 995, count: 1 },
        settings: ScenarioSettings::default(),
    };
    let mut runner = ScenarioRunner::with_world(scenario, None);
    runner.phase = super::types::Phase::Running;
    let execution = SlotExecutionRef {
        slot_incarnation: 1,
        runtime_generation: 7,
        start_serial: 1,
    };
    let trace = TableExecutionTrace {
        plan_id: runner.table_plan_id(),
        slot: runner.profile_name().to_string(),
        execution,
        start_step_ordinal: 1,
        retirement: None,
    };
    (runner, execution, trace)
}

#[test]
fn failed_lifecycle_receipt_reason_surfaces_before_error_state_mismatch() {
    let (mut runner, execution, trace) = test_table_runner();
    let slot = runner.profile_name().to_string();
    let observation = TableSlotObservation {
        execution: SlotExecutionObservation {
            state: RunState::Error,
            slot_incarnation: execution.slot_incarnation,
            start_serial: execution.start_serial,
            runtime_generation: execution.runtime_generation,
            execution: Some(execution),
            retirement_ticket: None,
            extension_end: None,
        },
        lifecycle: Some(ScriptLifecycleReceipt {
            runtime_generation: execution.runtime_generation,
            state: ScriptTerminalState::Failed,
            tick: 42,
            reason: "supply-missing: no reachable ground spawn remains".into(),
        }),
    };

    runner.observe_table_slot(&slot, &[trace], observation);
    let message = runner
        .evidence()
        .expect("runner should finalize evidence on failure")
        .message
        .clone()
        .expect("runner should record failure message");
    assert_eq!(
        message,
        "table execution failed before its planned end: supply-missing: no reachable ground spawn remains"
    );
}

#[test]
fn idle_failed_receipt_reason_surfaces_before_natural_completion_mismatch() {
    let (mut runner, execution, trace) = test_table_runner();
    let slot = runner.profile_name().to_string();
    let observation = TableSlotObservation {
        execution: SlotExecutionObservation {
            state: RunState::Idle,
            slot_incarnation: execution.slot_incarnation,
            start_serial: execution.start_serial,
            runtime_generation: execution.runtime_generation,
            execution: None,
            retirement_ticket: None,
            extension_end: None,
        },
        lifecycle: Some(ScriptLifecycleReceipt {
            runtime_generation: execution.runtime_generation,
            state: ScriptTerminalState::Failed,
            tick: 42,
            reason: "supply-missing: no reachable ground spawn remains".into(),
        }),
    };

    runner.observe_table_slot(&slot, &[trace], observation);
    let message = runner
        .evidence()
        .expect("runner should finalize evidence on failure")
        .message
        .clone()
        .expect("runner should record failure message");
    assert_eq!(
        message,
        "table execution failed before its planned end: supply-missing: no reachable ground spawn remains"
    );
}

#[test]
fn error_state_without_failed_receipt_still_reports_incompatible_lifecycle_state() {
    let (mut runner, execution, trace) = test_table_runner();
    let slot = runner.profile_name().to_string();
    let observation = TableSlotObservation {
        execution: SlotExecutionObservation {
            state: RunState::Error,
            slot_incarnation: execution.slot_incarnation,
            start_serial: execution.start_serial,
            runtime_generation: execution.runtime_generation,
            execution: Some(execution),
            retirement_ticket: None,
            extension_end: None,
        },
        lifecycle: None,
    };

    runner.observe_table_slot(&slot, &[trace], observation);
    let message = runner
        .evidence()
        .expect("runner should finalize evidence on failure")
        .message
        .clone()
        .expect("runner should record failure message");
    assert_eq!(
        message,
        "table slot execution has an incompatible lifecycle state"
    );
}
