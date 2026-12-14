//! Ordered, tri-valued selection: only a proven `False` may start a step.
use super::compile::{CompiledPath, CompiledStep, PredicateContext};
use super::path::SequenceOrder;
use api::selected::Truth;

pub struct Selection<'a> {
    pub step: &'a CompiledStep,
    pub index: usize,
    pub prelude: bool,
}

pub enum SelectionDecision<'a> {
    Selected(Selection<'a>),
    Unknown(Selection<'a>),
    Exhausted,
}

/// Prelude first, then the current sequence. Unknown blocks lower priorities.
/// `cursor` is where an `Ordered` sequence resumes; other orders ignore it.
pub fn select<'a>(
    path: &'a CompiledPath,
    sequence: usize,
    cursor: usize,
    cx: &PredicateContext<'_, '_>,
) -> SelectionDecision<'a> {
    select_with_skips(path, sequence, cursor, cx, |_| {})
}

/// The prelude in order: a step proven skipped is reported and passed over, the
/// first step not proven skipped decides the selection. `None` when every
/// prelude step is skipped.
fn select_prelude<'a, F: FnMut(&'a CompiledStep)>(
    path: &'a CompiledPath,
    cx: &PredicateContext<'_, '_>,
    on_skip: &mut F,
) -> Option<SelectionDecision<'a>> {
    for (index, step) in path.prelude.iter().enumerate() {
        match step.skip_if.evaluate(cx) {
            Truth::True => on_skip(step),
            Truth::Unknown => {
                return Some(SelectionDecision::Unknown(Selection {
                    step,
                    index,
                    prelude: true,
                }));
            }
            Truth::False => {
                return Some(SelectionDecision::Selected(Selection {
                    step,
                    index,
                    prelude: true,
                }));
            }
        }
    }
    None
}

pub fn select_with_skips<'a>(
    path: &'a CompiledPath,
    sequence: usize,
    cursor: usize,
    cx: &PredicateContext<'_, '_>,
    mut on_skip: impl FnMut(&'a CompiledStep),
) -> SelectionDecision<'a> {
    if let Some(decision) = select_prelude(path, cx, &mut on_skip) {
        return decision;
    }
    let Some(sequence) = path.sequences.get(sequence) else {
        return SelectionDecision::Exhausted;
    };
    let nearest = sequence.order == SequenceOrder::Nearest;
    let first = match sequence.order {
        SequenceOrder::Ordered => cursor,
        SequenceOrder::Authored | SequenceOrder::Nearest => 0,
    };
    let here = nearest.then(|| cx.cx.snapshot().here()).flatten();
    let mut chosen = None;
    let mut best = (i64::MAX, i64::MAX);
    for (index, step) in sequence.steps.iter().enumerate().skip(first) {
        match step.skip_if.evaluate(cx) {
            Truth::True => on_skip(step),
            Truth::Unknown => {
                return SelectionDecision::Unknown(Selection {
                    step,
                    index,
                    prelude: false,
                });
            }
            Truth::False => {
                let candidate = Selection {
                    step,
                    index,
                    prelude: false,
                };
                if !nearest {
                    return SelectionDecision::Selected(candidate);
                }
                let (Some(here), Some(anchor)) = (here.as_ref(), step.plan.anchor()) else {
                    return SelectionDecision::Unknown(candidate);
                };
                let distance = (i64::from(here.value.x) - i64::from(anchor.x))
                    .abs()
                    .max((i64::from(here.value.z) - i64::from(anchor.z)).abs());
                let score = (i64::from((here.value.level - anchor.level).abs()), distance);
                if score < best {
                    best = score;
                    chosen = Some(candidate);
                }
            }
        }
    }
    chosen.map_or(SelectionDecision::Exhausted, SelectionDecision::Selected)
}

pub fn sequence_for_stage(path: &CompiledPath, stage: &str) -> Option<usize> {
    path.sequences
        .iter()
        .position(|sequence| sequence.stage.0.as_ref() == stage)
}
