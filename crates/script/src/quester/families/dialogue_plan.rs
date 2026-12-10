//! Dialogue answer rules shared by the `talk`, `interact`, `use_on`, `walk` and `combat` documents.

use super::dialogue;
use crate::dialogue_outcome::DialogueOutcome;
use crate::native::{ActionError, ActionHandle};
use crate::quester::compile::{CompileError, StepContext, StepOutcome};
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;

/// Select an answer when the current dialogue page contains a text fragment.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct LineRuleDocument {
    /// Text fragment that identifies the current dialogue page.
    pub(super) when_line: String,
    /// Text fragment that identifies the required answer.
    pub(super) choose: String,
}

/// Answer selection rules shared by talk and operation-started dialogues.
#[derive(Debug, Deserialize, Default)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(crate) struct DialogueOptionsDocument {
    /// Answer text fragments, checked in this order.
    #[serde(default)]
    pub(super) prefer: Vec<String>,
    /// A fixed, one-based answer index.
    #[serde(default)]
    pub(super) choose: Option<i32>,
    /// Page text rules, checked before the general answer preferences.
    #[serde(default)]
    pub(super) line_rules: Vec<LineRuleDocument>,
    /// Refuse missing or ambiguous answer text instead of choosing a fallback.
    #[serde(default)]
    pub(super) strict: bool,
    /// Skip a `prefer` entry that already answered a page in this conversation; with this on,
    /// `prefer` holds at most 32 entries.
    #[serde(default)]
    pub(super) answer_once: bool,
    /// Quiet ticks after the chat closes before the conversation counts as over (default 1).
    #[serde(default)]
    pub(super) gap_ticks: Option<u16>,
}

/// The longest authored end gap: above the longest shipped hole (Hengrad's
/// escort from the Fight Arena jail to its closing mesbox, 41 ticks,
/// 289 `quests/quest_arena/scripts/hengrad.rs2:18-69`) with room, short of
/// hiding a stuck page.
pub(super) const MAX_GAP_TICKS: u16 = 45;

/// Unconfigured continuation policy for an operation-started dialogue.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub(crate) enum DialogueMode {
    /// Drain Continue pages; option menus require explicit answer rules.
    Continue,
    /// Do not start a dialogue driver for this operation.
    None,
}

/// Shared continuation policy or configured answer selection for an operation.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
pub(crate) enum DialogueDocument {
    /// Continue-only or no-driver policy.
    Mode(DialogueMode),
    /// Ordered preferences, fixed choice or current-page text rules.
    Options(DialogueOptionsDocument),
}

pub(super) fn compile_dialogue_options(
    args: DialogueOptionsDocument,
) -> Result<dialogue::DialogueOptions, CompileError> {
    if args.choose.is_some_and(|choose| choose < 1)
        || args
            .gap_ticks
            .is_some_and(|ticks| !(1..=MAX_GAP_TICKS).contains(&ticks))
        || (args.answer_once && args.prefer.len() > dialogue::ANSWER_ONCE_PREFER_MAX)
        || args
            .line_rules
            .iter()
            .any(|rule| rule.when_line.trim().is_empty() || rule.choose.trim().is_empty())
    {
        return Err(CompileError::code("invalid-dialogue-options"));
    }
    Ok(dialogue::DialogueOptions {
        prefer: args.prefer.into_iter().map(Arc::from).collect(),
        choose: args.choose,
        line_rules: args
            .line_rules
            .into_iter()
            .map(|rule| dialogue::LineRule {
                when_line: Arc::from(rule.when_line),
                choose: Arc::from(rule.choose),
            })
            .collect(),
        strict: args.strict,
        answer_once: args.answer_once,
        chat_only: false,
        gap_ticks: args.gap_ticks,
        first_page_allowance_ticks: None,
        local_approach: false,
    })
}

pub(super) fn compile_dialogue(
    args: Option<DialogueDocument>,
) -> Result<Option<dialogue::DialogueOptions>, CompileError> {
    match args {
        None | Some(DialogueDocument::Mode(DialogueMode::None)) => Ok(None),
        Some(DialogueDocument::Mode(DialogueMode::Continue)) => {
            Ok(Some(dialogue::DialogueOptions::continue_only()))
        }
        Some(DialogueDocument::Options(args)) => compile_dialogue_options(args).map(Some),
    }
}

pub(super) fn poll_dialogue_step(
    handle: &ActionHandle<dialogue::Dialogue>,
    cx: &mut StepContext<'_, '_>,
) -> Poll<Result<StepOutcome, ActionError>> {
    match cx.tick.actions.poll(handle, &mut cx.tick.cx) {
        Poll::Pending => Poll::Pending,
        Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        Poll::Ready(Ok(DialogueOutcome::Completed)) => Poll::Ready(Ok(StepOutcome {
            progress: None,
            evidence: cx.tick.cx.evidence(),
            receipt: None,
        })),
        Poll::Ready(Ok(DialogueOutcome::Failed)) => {
            Poll::Ready(Err(ActionError::Failed(Arc::from("dialogue failed"))))
        }
    }
}
