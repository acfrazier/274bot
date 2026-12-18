//! Runtime matching and answering for content-derived crossing dialogues.
//!
//! The generated rows are pure data in `api`; this module turns a row into the
//! answer the caller plays and matches the live chat page against it.

use api::contains_ignore_ascii_case;
use api::crossing_dialogue::{AmbiguousAnswers, Answer, CrossingDialogue, Step, MAX_ANSWERS};
use api::snapshot::{chat_page_matches, ChatLineView, ChatOptionView};
use std::fmt::Write as _;
use std::sync::Arc;

/// Whether this row belongs to the loc type and op of a transport edge.
pub(crate) fn is_for(row: &CrossingDialogue, loc_id: i32, op: i32) -> bool {
    row.loc_id == loc_id && i32::from(row.op) == op
}

/// The answer to take. A row with one answer takes it. With several, the
/// caller's `prefer` fragments narrow them: a fragment that names an option
/// some remaining answer picks keeps those answers, and one that names none is
/// skipped. Exactly one answer must remain; otherwise the error names what is
/// left.
pub(crate) fn answer_for<'a>(
    row: &'a CrossingDialogue,
    prefer: &[Arc<str>],
) -> Result<&'a Answer, AmbiguousAnswers> {
    let all = if row.answers.len() >= MAX_ANSWERS {
        u64::MAX
    } else {
        (1u64 << row.answers.len()) - 1
    };
    let mut live = all;
    for fragment in prefer {
        if live.count_ones() <= 1 {
            break;
        }
        let kept = row
            .answers
            .iter()
            .enumerate()
            .filter(|(at, answer)| live & (1 << at) != 0 && answer_picks(answer, fragment))
            .fold(0u64, |mask, (at, _)| mask | (1 << at));
        if kept != 0 {
            live = kept;
        }
    }
    if live.count_ones() == 1 {
        if let Some(answer) = row.answers.get(live.trailing_zeros() as usize) {
            return Ok(answer);
        }
    }
    let answers = row
        .answers
        .iter()
        .enumerate()
        .filter(|(at, _)| live & (1 << at) != 0)
        .map(|(_, answer)| describe(answer))
        .collect::<Vec<_>>()
        .join("; ");
    Err(AmbiguousAnswers {
        loc_id: row.loc_id,
        op: row.op,
        at: Arc::clone(&row.source),
        count: live.count_ones() as usize,
        answers: answers.into(),
    })
}

/// The 1-based position of the option that this answer picks on `options`,
/// when `options` is exactly the option list of one of its choices. `None`
/// when the page is not part of this answer's dialogue.
pub(crate) fn answer_option(answer: &Answer, options: &[ChatOptionView]) -> Option<i32> {
    answer.steps.iter().find_map(|step| {
        let Step::Choice {
            options: expected,
            pick,
            ..
        } = step
        else {
            return None;
        };
        choice_matches(expected, options).then_some(i32::from(*pick) + 1)
    })
}

pub(crate) fn shows_page<T: AsRef<str>>(answer: &Answer, texts: &[T]) -> bool {
    answer.steps.iter().any(|step| match step {
        Step::Page { lines, .. } => lines.iter().any(|line| chat_page_matches(texts, line)),
        Step::Choice { .. } => false,
    })
}

/// Whether the page shown now is the last step of this answer's dialogue, when
/// that step is a page.
pub(crate) fn shows_last_page<T: AsRef<str>>(answer: &Answer, modal_texts: &[T]) -> bool {
    match answer.steps.last() {
        Some(Step::Page { lines, .. }) => lines
            .iter()
            .any(|line| chat_page_matches(modal_texts, line)),
        _ => false,
    }
}

/// Whether the dialogue ends with a choice, so that answering it is the last
/// step.
pub(crate) fn ends_with_choice(answer: &Answer) -> bool {
    matches!(answer.steps.last(), Some(Step::Choice { .. }))
}

/// Whether a chat line newer than `after` matches one of this answer's
/// content-derived chance-roll failure messages.
pub(crate) fn matches_failure_line(answer: &Answer, lines: &[ChatLineView], after: i32) -> bool {
    let Some(retry) = &answer.retry else {
        return false;
    };
    lines
        .iter()
        .any(|line| line.sequence > after && line_matches_any(&line.text, &retry.failure_messages))
}

/// Whether `expected` is exactly `options`, comparing each option the way chat
/// options display them.
fn choice_matches(expected: &[Arc<str>], options: &[ChatOptionView]) -> bool {
    expected.len() == options.len()
        && expected
            .iter()
            .zip(options)
            .all(|(expected, live)| same_option(&live.text, expected))
}

/// Option texts compare without case, surrounding space and a closing full
/// stop, as chat options display them.
pub(crate) fn same_option(live: &str, expected: &str) -> bool {
    live.trim()
        .trim_end_matches('.')
        .eq_ignore_ascii_case(expected.trim().trim_end_matches('.'))
}

/// Whether a preference fragment names an option this answer picks.
fn answer_picks(answer: &Answer, fragment: &str) -> bool {
    answer.steps.iter().any(|step| choice_picks(step, fragment))
}

/// Whether the option `step` picks contains `fragment`, as a `prefer` entry
/// matches an option.
fn choice_picks(step: &Step, fragment: &str) -> bool {
    match step {
        Step::Choice { options, pick, .. } => options
            .get(usize::from(*pick))
            .is_some_and(|option| contains_ignore_ascii_case(option, fragment)),
        Step::Page { .. } => false,
    }
}

/// Whether `text` equals one of `messages`.
fn line_matches_any(text: &str, messages: &[Arc<str>]) -> bool {
    messages.iter().any(|message| text == message.as_ref())
}

/// The options this answer picks and the variables it writes, for a message
/// that names the answer.
fn describe(answer: &Answer) -> String {
    let mut text = String::new();
    for step in answer.steps.iter() {
        if let Step::Choice { options, pick, .. } = step {
            if let Some(option) = options.get(usize::from(*pick)) {
                if !text.is_empty() {
                    text.push_str(" > ");
                }
                text.push('"');
                text.push_str(option);
                text.push('"');
            }
        }
    }
    if text.is_empty() {
        text.push_str("no choice");
    }
    for (at, write) in answer.writes.iter().enumerate() {
        text.push_str(if at == 0 { " (writes " } else { ", " });
        text.push_str(&write.varp);
        match write.value {
            Some(value) => write!(text, " = {value}").expect("writing to a String"),
            None => text.push_str(" = ?"),
        }
        if at + 1 == answer.writes.len() {
            text.push(')');
        }
    }
    text
}
