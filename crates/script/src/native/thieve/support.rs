//! Free helpers for the thieving machine: failure mapping, chat and NPC matching, target choice.

use super::*;

pub(super) fn failed(message: &'static str) -> ActionError {
    ActionError::Failed(Arc::from(message))
}

pub(super) fn action_failure(failure: Failure) -> ActionError {
    failed(match failure {
        Failure::InvalidConfiguration => "invalid thieving action configuration",
        Failure::Level => "effective Thieving is below the selected NPC requirement",
        Failure::Deadline => "thieving overall deadline elapsed",
        Failure::Attempts => "thieving attempt limit reached",
        Failure::DispatchRejected => "thieving interaction was rejected by the host",
        Failure::ReceiptTimeout => "thieving interaction receipt was not observed",
    })
}

pub(super) fn is_thieving_action(action: &str) -> bool {
    action.eq_ignore_ascii_case(PICKPOCKET) || action.eq_ignore_ascii_case(STEAL_FROM)
}

pub(super) fn action_name(action: &str) -> &'static str {
    if action.eq_ignore_ascii_case(STEAL_FROM) {
        STEAL_FROM
    } else {
        PICKPOCKET
    }
}

pub(super) fn is_troll_guard(target_id: i32) -> bool {
    matches!(target_id, 1_128 | 1_129)
}

pub(super) fn thieving_stat(stats: &[StatView]) -> Option<(i32, i32)> {
    stats
        .iter()
        .find(|stat| stat.name.eq_ignore_ascii_case("thieving"))
        .map(|stat| (stat.effective, stat.xp))
}

pub(super) fn observe_chat(snapshot: SnapshotView<'_>, since: i32, action: &str) -> ChatEvidence {
    let mut evidence = ChatEvidence::default();
    if let Some(lines) = snapshot.chat_lines(since) {
        for line in lines.value.iter() {
            evidence.observe(action, &line.text, line.sequence);
        }
    }
    evidence
}

pub(super) fn chat_dialog(snapshot: SnapshotView<'_>) -> (bool, Option<u64>) {
    let Some(modal) = snapshot.chat_modal() else {
        return (false, None);
    };
    if modal.value.root < 0 {
        return (false, None);
    }
    let fingerprint = api::snapshot::chat_page_fingerprint(
        modal.value.texts,
        modal
            .value
            .options
            .iter()
            .map(|option| (option.component_id, option.text.as_str())),
    );
    (true, Some(fingerprint))
}

pub(super) fn matches_target(npc: &NpcView, target: &Target) -> bool {
    i32::try_from(npc.index).is_ok()
        && npc.r#type.and_then(|id| i32::try_from(id).ok()) == Some(target.id)
        && npc
            .name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(target.display.as_ref()))
        && npc
            .actions
            .iter()
            .flatten()
            .any(|action| action.eq_ignore_ascii_case(target.action.as_ref()))
}

/// Least demanding configured target type. The action cannot know which
/// configured spawn will appear, so any of them the account can attempt keeps
/// the approach valid; a visible NPC still gates on its own selected level in
/// `select_target` and in the core.
pub(super) fn static_required_level(targets: &[Target]) -> Option<i32> {
    targets.iter().map(|target| target.required_level).min()
}

pub(super) fn select_target<'a>(
    cx: &ActionContext<'_>,
    targets: &'a [Target],
    anchor: Option<WorldTile>,
    radius: u8,
    effective_level: Option<i32>,
) -> Option<&'a Target> {
    let area = reach::Area::new(anchor, i32::from(radius));
    let avoid = reach::Avoid::default().at(cx.evidence().tick);
    // The thieving type, level gate and radius are chooser inputs: the
    // shared chooser ranks eligible matches by walking distance inside the
    // same anchor area. Fall back to any match so a level refusal still
    // surfaces through the core's required-level gate.
    if let Some(npc) = reach::choose_npc_matching(cx, area, &avoid, |npc| {
        ready_target_matches(npc, targets, effective_level)
    })
    .any()
    {
        return first_ready_target(npc, targets, effective_level);
    }
    let npc = reach::choose_npc_matching(cx, area, &avoid, |npc| any_target_matches(npc, targets))
        .any()?;
    first_target(npc, targets)
}

fn first_ready_target<'a>(
    npc: &NpcView,
    targets: &'a [Target],
    effective_level: Option<i32>,
) -> Option<&'a Target> {
    targets.iter().find(|target| {
        matches_target(npc, target)
            && level_ready(effective_level, target.required_level) == Some(true)
    })
}

fn first_target<'a>(npc: &NpcView, targets: &'a [Target]) -> Option<&'a Target> {
    targets.iter().find(|target| matches_target(npc, target))
}

fn any_target_matches(npc: &NpcView, targets: &[Target]) -> bool {
    targets.iter().any(|target| matches_target(npc, target))
}

/// Whether a configured target matches this NPC and the account's level clears its gate.
pub(super) fn ready_target_matches(
    npc: &NpcView,
    targets: &[Target],
    effective_level: Option<i32>,
) -> bool {
    targets.iter().any(|target| {
        matches_target(npc, target)
            && level_ready(effective_level, target.required_level) == Some(true)
    })
}
