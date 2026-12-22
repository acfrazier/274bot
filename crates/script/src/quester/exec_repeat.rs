//! Declarative `repeat` loop / guarded block executor and load-time `macros`/`call` expansion.

use super::exec::{idle, latest_chat_seq, should_skip, start_step, StepCtx, StepExec, StepPoll};
use super::schema::{QuestDoc, QuestStep, SkipCondition};
use crate::native::{ActionError, NativeTick, WalkBit, WalkOptions};
use api::snapshot::SnapshotView;
use std::collections::BTreeMap;

#[cfg(test)]
#[path = "exec_repeat_tests.rs"]
mod tests;

const MAX_MACRO_DEPTH: usize = 8;
const MAX_INNER_REWINDS: u8 = 8;

/// Expand all `QuestStep::Call` entries in `doc.sequences` against `doc.macros`.
pub fn expand_doc_macros(doc: &mut QuestDoc) -> Result<(), String> {
    if doc.macros.is_empty() && !has_any_call(doc) {
        return Ok(());
    }
    let macros = &doc.macros;
    for (si, seq) in doc.sequences.iter_mut().enumerate() {
        let ctx = format!("{}.seq[{si}]", doc.id);
        seq.steps = expand_steps(&seq.steps, macros, 0, &ctx)?;
    }
    Ok(())
}

fn has_any_call(doc: &QuestDoc) -> bool {
    doc.sequences.iter().any(|seq| steps_have_call(&seq.steps))
}

fn steps_have_call(steps: &[QuestStep]) -> bool {
    steps.iter().any(|step| match step {
        QuestStep::Call { .. } => true,
        QuestStep::Repeat { steps, .. } => steps_have_call(steps),
        _ => false,
    })
}

fn expand_steps(
    steps: &[QuestStep],
    macros: &BTreeMap<String, Vec<QuestStep>>,
    depth: usize,
    ctx: &str,
) -> Result<Vec<QuestStep>, String> {
    if depth > MAX_MACRO_DEPTH {
        return Err(format!(
            "{ctx}: macro expansion exceeded max depth {MAX_MACRO_DEPTH} (cycle?)"
        ));
    }
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        match step {
            QuestStep::Call {
                name,
                skip_if,
                comment,
            } => {
                let Some(body) = macros.get(name) else {
                    return Err(format!("{ctx}: unknown macro `{name}`"));
                };
                let expanded = expand_steps(body, macros, depth + 1, ctx)?;
                if let Some(cond) = skip_if {
                    out.push(QuestStep::Repeat {
                        until: None,
                        max_iters: 1,
                        steps: expanded,
                        skip_if: Some(cond.clone()),
                        comment: comment.clone(),
                    });
                } else {
                    out.extend(expanded);
                }
            }
            QuestStep::Repeat {
                until,
                max_iters,
                steps: inner,
                skip_if,
                comment,
            } => {
                let expanded = expand_steps(inner, macros, depth + 1, ctx)?;
                out.push(QuestStep::Repeat {
                    until: until.clone(),
                    max_iters: *max_iters,
                    steps: expanded,
                    skip_if: skip_if.clone(),
                    comment: comment.clone(),
                });
            }
            other => out.push(other.clone()),
        }
    }
    Ok(out)
}

/// Live executor for [`QuestStep::Repeat`] (retry loops and guarded sub-blocks).
pub struct RepeatExec {
    until: Option<SkipCondition>,
    max_iters: u16,
    steps: Vec<QuestStep>,
    idx: usize,
    iters: u16,
    rewinds: u8,
    chat_seq: i32,
    active: Option<Box<StepExec>>,
}

impl RepeatExec {
    pub fn start(
        until: Option<SkipCondition>,
        max_iters: u16,
        steps: Vec<QuestStep>,
        tick: &NativeTick<'_>,
    ) -> Self {
        let chat_seq = latest_chat_seq(&tick.cx.snapshot());
        Self {
            until,
            max_iters: max_iters.max(1),
            steps,
            idx: 0,
            iters: 0,
            rewinds: 0,
            chat_seq,
            active: None,
        }
    }

    pub fn can_skip_now(&self, snapshot: &SnapshotView<'_>) -> bool {
        self.active
            .as_ref()
            .is_none_or(|active| active.can_skip_now(snapshot))
    }

    pub fn is_actively_fighting(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.is_actively_fighting())
    }

    pub fn is_in_dialogue(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.is_in_dialogue())
    }

    pub fn suppress_eat(&self) -> bool {
        let wait_no_eat = self
            .steps
            .get(self.idx)
            .is_some_and(|step| matches!(step, QuestStep::Wait { no_eat: true, .. }));
        wait_no_eat
            || self
                .active
                .as_ref()
                .is_some_and(|active| active.suppress_eat())
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        ctx: StepCtx<'_>,
    ) -> Result<StepPoll, ActionError> {
        let snap = tick.cx.snapshot();
        let can_interrupt = self.can_skip_now(&snap);
        if can_interrupt && self.until_holds(&snap, ctx) {
            return Ok(StepPoll::Done);
        }
        while let Some(step) = self.steps.get(self.idx) {
            let can_skip = can_interrupt
                && step.skip_if().is_some_and(|cond| {
                    should_skip(cond, &snap, ctx.selected, ctx.quest_varp, self.chat_seq)
                });
            if can_skip {
                self.active = None;
                self.idx += 1;
                continue;
            }
            break;
        }
        if self.idx >= self.steps.len() {
            return self.finish_iteration(&snap, tick, ctx);
        }
        self.drive_inner(tick, ctx)
    }

    fn until_holds(&self, snap: &SnapshotView<'_>, ctx: StepCtx<'_>) -> bool {
        self.until.as_ref().is_some_and(|cond| {
            should_skip(cond, snap, ctx.selected, ctx.quest_varp, self.chat_seq)
        })
    }

    fn finish_iteration(
        &mut self,
        snap: &SnapshotView<'_>,
        tick: &mut NativeTick<'_>,
        ctx: StepCtx<'_>,
    ) -> Result<StepPoll, ActionError> {
        self.iters = self.iters.saturating_add(1);
        if self.until.is_none() || self.until_holds(snap, ctx) {
            return Ok(StepPoll::Done);
        }
        if self.iters >= self.max_iters {
            return Err(ActionError::Blocked(
                "repeat step exhausted max_iters".into(),
            ));
        }
        self.idx = 0;
        self.active = None;
        self.chat_seq = latest_chat_seq(snap);
        tick.note_progress();
        Ok(idle())
    }

    fn drive_inner(
        &mut self,
        tick: &mut NativeTick<'_>,
        ctx: StepCtx<'_>,
    ) -> Result<StepPoll, ActionError> {
        let step = self.steps[self.idx].clone();
        let inner_ctx = StepCtx {
            walk_opts: apply_inner_walk_opts(ctx.walk_opts, &step),
            ..ctx
        };
        if self.active.is_none() {
            match start_step(&step, tick, inner_ctx) {
                Ok(exec) => self.active = Some(Box::new(exec)),
                Err(err) => return self.handle_inner_err(&step, err, tick),
            }
        }
        let poll = match self
            .active
            .as_mut()
            .expect("repeat active initialized")
            .poll(tick, inner_ctx)
        {
            Ok(poll) => poll,
            Err(err) => return self.handle_inner_err(&step, err, tick),
        };
        match poll {
            StepPoll::Working { in_combat, neural } => Ok(StepPoll::Working { in_combat, neural }),
            StepPoll::Done => {
                self.active = None;
                self.idx += 1;
                tick.note_progress();
                if self.idx >= self.steps.len() && self.until.is_none() {
                    return Ok(StepPoll::Done);
                }
                Ok(idle())
            }
        }
    }

    fn handle_inner_err(
        &mut self,
        step: &QuestStep,
        err: ActionError,
        tick: &mut NativeTick<'_>,
    ) -> Result<StepPoll, ActionError> {
        if matches!(err, ActionError::BudgetExhausted | ActionError::Held)
            || err.to_string().contains("moved the player")
        {
            return Ok(idle());
        }
        if let (ActionError::Blocked(_), Some(target)) = (&err, step.rewind_to()) {
            if target < self.idx && self.rewinds < MAX_INNER_REWINDS {
                self.rewinds = self.rewinds.saturating_add(1);
                self.active = None;
                self.idx = target;
                tick.note_progress();
                return Ok(idle());
            }
        }
        Err(err)
    }
}

fn apply_inner_walk_opts(mut base: WalkOptions, step: &QuestStep) -> WalkOptions {
    if let Some(allow) = step.allow_wilderness() {
        base.allow_wilderness = if allow {
            WalkBit::Allow
        } else {
            WalkBit::Forbid
        };
    }
    if let Some(allow) = step.allow_teleports() {
        base.allow_teleports = if allow {
            WalkBit::Allow
        } else {
            WalkBit::Forbid
        };
    }
    base
}
