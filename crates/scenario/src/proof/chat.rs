//! Chat-derived freshness evidence: world-speed confirmations, fresh chat
//! needles and the fresh quest-completion chat/widget pair.

use api::snapshot::{ChatLineView, GameSnapshot, WidgetRoot, WidgetView};

/// Parse one exact system-chat speed confirmation.
fn world_speed_from_line(line: &ChatLineView) -> Option<u32> {
    if line.type_ != 0 || line.username.is_some() {
        return None;
    }
    line.text
        .strip_prefix("World speed was changed to ")?
        .strip_suffix("ms")?
        .parse::<u32>()
        .ok()
}

/// Newest speed confirmation newer than a command's chat-sequence baseline.
pub(crate) fn world_speed_confirmation_after(
    snap: &GameSnapshot,
    baseline: i32,
) -> Option<(u32, i32)> {
    snap.chat_lines()
        .iter()
        .filter(|line| line.sequence > baseline)
        .find_map(|line| {
            let ms = world_speed_from_line(line)?;
            Some((ms, line.sequence))
        })
}

/// Whether a chat line newer than `baseline` contains `needle`. Backs
/// [`Proof::FreshChat`] (step-start baseline) and
/// [`Proof::FreshChatSincePreviousStep`] (previous-step baseline); the
/// runner supplies the baseline.
pub(crate) fn fresh_chat_contains(snap: &GameSnapshot, baseline: i32, needle: &str) -> bool {
    snap.chat_lines()
        .iter()
        .any(|line| line.sequence > baseline && line.text.contains(needle))
}

/// Observation inputs for [`fresh_quest_completion_contains`].
pub(crate) struct FreshQuestCompletionInputs<'a> {
    /// Chat ring to scan for the completion needle.
    pub(crate) chat_lines: &'a [ChatLineView],
    /// Widget observation to scan for the quest-scroll component.
    pub(crate) widgets: &'a [WidgetView],
    /// Chat-sequence baseline supplied by the runner.
    pub(crate) baseline: i32,
    /// Completion needle the fresh system line must contain.
    pub(crate) chat_needle: &'a str,
    /// Root component id of the main interface.
    pub(crate) main_root_component_id: i32,
    /// Component id of the quest-scroll text.
    pub(crate) component_id: i32,
    /// Exact quest-completion text the component must show.
    pub(crate) text: &'a str,
}

/// Whether fresh completion chat and the named visible main-interface
/// component are both present in the current observation.
pub(crate) fn fresh_quest_completion_contains(inputs: &FreshQuestCompletionInputs<'_>) -> bool {
    inputs.chat_lines.iter().any(|line| {
        line.type_ == 0
            && line.username.is_none()
            && line.sequence > inputs.baseline
            && line.text.contains(inputs.chat_needle)
    }) && inputs.widgets.iter().any(|widget| {
        widget.root == WidgetRoot::Main
            && widget.root_component_id == inputs.main_root_component_id
            && widget.component_id == inputs.component_id
            && !widget.hidden
            && widget.text.as_deref() == Some(inputs.text)
    })
}
