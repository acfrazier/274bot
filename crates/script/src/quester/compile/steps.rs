//! Step compilation: handler lookup, attempt budgets, hazards, and the
//! compiled step's predicate summaries.

use super::entry::{predicate_handlers, step_handlers};
use super::incoming;
use super::types::{
    AdvanceClass, CompileContext, CompileError, CompiledStep, PredicatePlan, ProgressRead,
    StepAttemptBudget, StepGoal, StepHandler, StepPlan,
};
use crate::quester::families;
use crate::quester::path::{PathDocument, PredicateDocument, StepDocument};
use crate::survival::{HazardStat, StepHazard};
use std::sync::Arc;

fn step_compile_error(
    step: &StepDocument,
    document: &PathDocument,
    code: &'static str,
) -> CompileError {
    let mut error = CompileError::code(code).with_path(document.id.clone());
    error.step = Some(step.id.clone());
    error
}

fn compile_step_hazard(
    step: &StepDocument,
    document: &PathDocument,
) -> Result<(Option<StepHazard>, Option<Arc<str>>), CompileError> {
    let Some(hazard) = &step.hazard else {
        return Ok((None, None));
    };

    if hazard.source.trim().is_empty() {
        return Err(step_compile_error(
            step,
            document,
            "step-hazard-source-missing",
        ));
    }
    if hazard.div == 0
        || hazard.cap == Some(0)
        || (hazard.of != HazardStat::None && hazard.mul == 0)
        || (hazard.of == HazardStat::None && (hazard.mul != 0 || hazard.plus < 1))
    {
        return Err(step_compile_error(step, document, "step-hazard-bound"));
    }

    if matches!(step.kind.as_str(), "walk" | "combat") {
        return Err(step_compile_error(
            step,
            document,
            "step-hazard-unsupported",
        ));
    }

    let compiled = StepHazard {
        of: hazard.of,
        mul: hazard.mul,
        div: hazard.div,
        plus: hazard.plus,
        cap: hazard.cap,
    };
    if !(1..=99).any(|hp| compiled.max_damage(hp, hp) >= 1) {
        return Err(step_compile_error(step, document, "step-hazard-bound"));
    }

    Ok((Some(compiled), Some(Arc::from(hazard.source.as_str()))))
}

/// Give the plan its step's goal when the plan polls the goal itself. A
/// non-advancing step's settle is a live-frame goal. An advancing settle may
/// wait on a progress read that the plan cannot see, so only a plan that asks
/// for it ([`StepPlan::polls_goal_while_advancing`]) gets the goal then.
pub(crate) fn plan_with_step_goal(
    plan: Arc<dyn StepPlan>,
    advances: bool,
    goal: impl FnOnce() -> StepGoal,
) -> Arc<dyn StepPlan> {
    if advances && !plan.polls_goal_while_advancing() {
        return plan;
    }
    plan.with_goal(goal()).unwrap_or(plan)
}

pub(super) fn compile_steps(
    steps: &[StepDocument],
    cx: &CompileContext<'_>,
    document: &PathDocument,
    supports_attempt_budget: bool,
) -> Result<Vec<CompiledStep>, CompileError> {
    let mut out = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for step in steps {
        if !ids.insert(step.id.0.clone()) {
            return Err(step_compile_error(step, document, "duplicate-step"));
        }
        out.push(compile_one_step(
            step,
            cx,
            document,
            supports_attempt_budget,
        )?);
    }
    Ok(out)
}

fn compile_attempt_budget(
    step: &StepDocument,
    document: &PathDocument,
) -> Result<Option<StepAttemptBudget>, CompileError> {
    match (step.max_attempts, step.stop.as_deref()) {
        (None, None) => Ok(None),
        (Some(0), _) => Err(step_compile_error(step, document, "step-max-attempts-zero")),
        (Some(max_attempts), Some(_)) if max_attempts > crate::quester::path::MAX_STEP_ATTEMPTS => {
            Err(step_compile_error(
                step,
                document,
                "step-max-attempts-too-large",
            ))
        }
        (Some(max_attempts), Some(stop)) if !stop.trim().is_empty() => {
            Ok(Some(StepAttemptBudget {
                max_attempts,
                stop: Arc::from(stop),
            }))
        }
        (Some(_), _) => Err(step_compile_error(
            step,
            document,
            "step-max-attempts-needs-stop",
        )),
        (None, Some(_)) => Err(step_compile_error(
            step,
            document,
            "step-stop-without-max-attempts",
        )),
    }
}

/// Re-scope a handler or predicate error to the step and path it arose from.
fn step_scoped_error(
    step: &StepDocument,
    document: &PathDocument,
    err: CompileError,
) -> CompileError {
    CompileError {
        path: document.id.clone(),
        role: None,
        step: Some(step.id.clone()),
        code: err.code,
        detail: err.detail,
        source: None,
    }
}

fn compile_settle_predicate(
    step: &StepDocument,
    cx: &CompileContext<'_>,
    document: &PathDocument,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    families::compile_predicate(&step.settle, cx)
        .map_err(|err| step_scoped_error(step, document, err))
}

fn compile_failure_signal(
    step: &StepDocument,
    cx: &CompileContext<'_>,
    document: &PathDocument,
) -> Result<Option<Arc<dyn PredicatePlan>>, CompileError> {
    step.failure_signal
        .as_ref()
        .map(|signal| families::compile_predicate(signal, cx))
        .transpose()
        .map_err(|err| step_scoped_error(step, document, err))
}

fn compile_loadout_ref(step: &StepDocument, document: &PathDocument) -> Option<Arc<str>> {
    if step.kind != "loadout" {
        return None;
    }
    step.args
        .get("loadout")
        .and_then(serde_json::Value::as_str)
        .map(|name| {
            if name.contains('/') {
                Arc::from(name)
            } else {
                Arc::from(format!("{}/{}", document.id.0, name))
            }
        })
}

fn validate_step_budgets(
    step: &StepDocument,
    document: &PathDocument,
    supports_attempt_budget: bool,
) -> Result<Option<StepAttemptBudget>, CompileError> {
    if !supports_attempt_budget
        && (step.max_attempts.is_some() || step.stop.is_some() || step.failure_signal.is_some())
    {
        return Err(step_compile_error(
            step,
            document,
            "step-attempt-budget-unsupported",
        ));
    }
    let attempt_budget = compile_attempt_budget(step, document)?;
    if step.failure_signal.is_some() && attempt_budget.is_none() {
        return Err(step_compile_error(
            step,
            document,
            "step-failure-signal-without-budget",
        ));
    }
    Ok(attempt_budget)
}

fn find_step_handler(
    step: &StepDocument,
    document: &PathDocument,
) -> Result<&'static StepHandler, CompileError> {
    step_handlers()
        .find(|handler| handler.kind == step.kind && handler.version == step.version)
        .ok_or_else(|| step_compile_error(step, document, "unknown-handler"))
}

fn validate_settle_advance(
    step: &StepDocument,
    document: &PathDocument,
) -> Result<(), CompileError> {
    if step.advances == Some(true) {
        return Ok(());
    }
    if let Some(fact) = direct_progress_fact(&step.settle) {
        let mut error = CompileError::code("settle-needs-advance")
            .with_path(document.id.clone())
            .with_detail(format!(
                "settle contains direct progress fact `{fact}`; set advances: true"
            ));
        error.step = Some(step.id.clone());
        return Err(error);
    }
    Ok(())
}

fn combat_tactic(step: &StepDocument) -> Option<Arc<str>> {
    (step.kind == "combat")
        .then(|| {
            step.args
                .get("tactic")?
                .get("kind")?
                .as_str()
                .map(Arc::from)
        })
        .flatten()
}

fn compile_handler_plan(
    handler: &StepHandler,
    step: &StepDocument,
    cx: &CompileContext<'_>,
    document: &PathDocument,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    (handler.compile)(&step.args, cx).map_err(|err| step_scoped_error(step, document, err))
}

fn compile_skip_if_predicate(
    step: &StepDocument,
    cx: &CompileContext<'_>,
    document: &PathDocument,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    families::compile_predicate(&step.skip_if, cx)
        .map_err(|err| step_scoped_error(step, document, err))
}

fn build_step_goal(
    skip_if: &Arc<dyn PredicatePlan>,
    settle: &Arc<dyn PredicatePlan>,
    step: &StepDocument,
) -> StepGoal {
    StepGoal {
        skip_if: Arc::clone(skip_if),
        settle: Arc::clone(settle),
        summary: Arc::from(predicate_summary(&step.settle)),
    }
}

fn compile_one_step(
    step: &StepDocument,
    cx: &CompileContext<'_>,
    document: &PathDocument,
    supports_attempt_budget: bool,
) -> Result<CompiledStep, CompileError> {
    if step.skip_if.constant_truth() == Some(true) {
        return Err(step_compile_error(step, document, "always-skipped"));
    }
    let attempt_budget = validate_step_budgets(step, document, supports_attempt_budget)?;
    let handler = find_step_handler(step, document)?;
    let (hazard, hazard_source) = compile_step_hazard(step, document)?;
    if handler.advance == AdvanceClass::Explicit && step.advances.is_none() {
        return Err(step_compile_error(step, document, "advances-undeclared"));
    }
    validate_settle_advance(step, document)?;
    let plan = compile_handler_plan(handler, step, cx, document)?;
    let skip_if = compile_skip_if_predicate(step, cx, document)?;
    let failure_signal = compile_failure_signal(step, cx, document)?;
    let settle = compile_settle_predicate(step, cx, document)?;
    let plan = plan_with_step_goal(plan, step.advances == Some(true), || {
        build_step_goal(&skip_if, &settle, step)
    });
    let loadout = compile_loadout_ref(step, document);
    Ok(CompiledStep {
        id: step.id.clone(),
        kind: Arc::from(step.kind.as_str()),
        comment: step.comment.as_deref().map(Arc::from),
        loadout,
        tactic: combat_tactic(step),
        advances: step.advances.unwrap_or(false),
        attempt_budget,
        failure_signal,
        skip_if,
        skip_if_summary: Arc::from(predicate_summary(&step.skip_if)),
        settle,
        incoming: incoming::StepIncoming::compile(step, cx)?,
        plan,
        hazard,
        hazard_source,
    })
}
fn direct_progress_fact(predicate: &crate::quester::path::PredicateDocument) -> Option<&str> {
    match predicate {
        crate::quester::path::PredicateDocument::All(items)
        | crate::quester::path::PredicateDocument::Any(items) => {
            items.iter().find_map(direct_progress_fact)
        }
        crate::quester::path::PredicateDocument::Not(inner) => direct_progress_fact(inner),
        crate::quester::path::PredicateDocument::Fact { kind, version, .. } => predicate_handlers()
            .find(|handler| handler.kind == kind && handler.version == *version)
            .filter(|handler| handler.progress != ProgressRead::None)
            .map(|_| kind.as_str()),
    }
}

fn predicate_summary(predicate: &PredicateDocument) -> String {
    match predicate {
        PredicateDocument::All(items) | PredicateDocument::Any(items) => {
            let name = if matches!(predicate, PredicateDocument::All(_)) {
                "all"
            } else {
                "any"
            };
            format!(
                "{name}({})",
                items
                    .iter()
                    .map(predicate_summary)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        PredicateDocument::Not(inner) => format!("not {}", predicate_summary(inner)),
        PredicateDocument::Fact { kind, args, .. } => format!(
            "{kind}({})",
            serde_json::to_string(args).unwrap_or_else(|_| "{}".to_owned())
        ),
    }
}
