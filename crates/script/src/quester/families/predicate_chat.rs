//! Predicates over chat: line matches and the latest observed message state.

use super::common::truth;
use crate::quester::compile::{CompileContext, CompileError, PredicateContext, PredicatePlan};
use api::selected::Truth;
use api::snapshot::ChatLineView;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct MessageArg {
    /// Case-insensitive chat substrings; any one match is true.
    pub(super) any: Vec<String>,
}

pub(super) fn compile_message(
    arg: MessageArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    if arg.any.iter().any(|needle| needle.trim().is_empty()) {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(Arc::new(Message {
        needles: arg
            .any
            .into_iter()
            .map(|n| n.to_ascii_lowercase())
            .collect(),
    }))
}

pub(super) struct Message {
    pub(super) needles: Vec<String>,
}

impl PredicatePlan for Message {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let snapshot = cx.cx.snapshot();
        let Some(lines) = snapshot.chat_lines(cx.chat_since) else {
            return Truth::Unknown;
        };
        let hit = lines
            .value
            .iter()
            .any(|line| contains_any(line, &self.needles));
        truth(hit)
    }
}

pub(super) fn contains_any(line: &ChatLineView, needles: &[String]) -> bool {
    line.username.is_none()
        && line.type_ == 0
        && needles
            .iter()
            .any(|needle| contains_ascii_ci(&line.text, needle))
}

/// Whether `text` holds `needle` ASCII-case-insensitively; an empty needle never matches.
fn contains_ascii_ci(text: &str, needle: &str) -> bool {
    !needle.is_empty()
        && text
            .as_bytes()
            .windows(needle.len())
            .any(|part| part.eq_ignore_ascii_case(needle.as_bytes()))
}

/// A recoverable observed state; the newest matching event wins, and a clearing event blocks replay.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct MessageStateArg {
    /// Events which set the observed state.
    pub(super) set: Vec<String>,
    /// Events which clear the observed state.
    pub(super) clear: Vec<String>,
}

pub(super) fn compile_message_state(
    arg: MessageStateArg,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn PredicatePlan>, CompileError> {
    if arg
        .set
        .iter()
        .chain(&arg.clear)
        .any(|needle| needle.trim().is_empty())
    {
        return Err(CompileError::code("invalid-args"));
    }
    Ok(Arc::new(MessageState {
        set: arg
            .set
            .into_iter()
            .map(|n| n.to_ascii_lowercase())
            .collect(),
        clear: arg
            .clear
            .into_iter()
            .map(|n| n.to_ascii_lowercase())
            .collect(),
    }))
}

pub(super) struct MessageState {
    pub(super) set: Vec<String>,
    pub(super) clear: Vec<String>,
}

impl PredicatePlan for MessageState {
    fn evaluate(&self, cx: &PredicateContext<'_, '_>) -> Truth {
        let snapshot = cx.cx.snapshot();
        let Some(lines) = snapshot.chat_lines(-1) else {
            return Truth::Unknown;
        };
        let mut latest = (-1, false);
        for line in lines.value.iter() {
            let clear = contains_any(line, &self.clear);
            let set = contains_any(line, &self.set);
            if (clear || set) && line.sequence >= latest.0 {
                latest = (line.sequence, set && !clear);
            }
        }
        truth(latest.1)
    }
}
