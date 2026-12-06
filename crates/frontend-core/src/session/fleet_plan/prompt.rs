//! The words a fleet plan is written in: what runs and on whom, who is
//! interrupted, who is skipped, and the refusal a plan cannot be frozen
//! with.

use std::fmt::Write as _;

use api::identity::Cancellation;

use super::super::commands::Applied;
use crate::bulk::BulkRow;
use crate::command::Rejection;
use crate::fleet_plan::{FleetAction, PlanScope};
use crate::selection::ProfileIdentity;

/// Names a prompt or report spells out before "+N more".
pub(super) const NAMES_SHOWN: usize = 8;

/// A cancelled member's reason in the result line when its owner gave
/// none, in the operator's words. A member a posted row superseded names
/// that row (`OperatorCommand::took_over_words`) and a login the slot's own
/// latch withdrew names the latch (`CommandBook::observe_intent`); with no
/// recorded cause a superseded member says only "cancelled", since neither
/// a later command nor any other cause is known.
pub(super) fn cancellation_words(cause: Cancellation) -> &'static str {
    match cause {
        Cancellation::Superseded | Cancellation::Operator => "cancelled",
        Cancellation::ScopeInvalidated => "the session or slot it was for ended",
        Cancellation::Shutdown => "shutting down",
    }
}

pub(super) fn write_names<'a>(text: &mut String, names: impl ExactSizeIterator<Item = &'a str>) {
    let total = names.len();
    for (index, name) in names.take(NAMES_SHOWN).enumerate() {
        if index > 0 {
            text.push_str(", ");
        }
        text.push_str(name);
    }
    if total > NAMES_SHOWN {
        let _ = write!(text, " +{} more", total - NAMES_SHOWN);
    }
}

pub(super) fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

pub(super) fn write_skips(text: &mut String, skipped: &[BulkRow]) {
    for (index, row) in skipped.iter().take(NAMES_SHOWN).enumerate() {
        if index > 0 {
            text.push_str(", ");
        }
        text.push_str(row.profile());
        if let Some(reason) = row.outcome().reason() {
            let _ = write!(text, ": {reason}");
        }
    }
    if skipped.len() > NAMES_SHOWN {
        let _ = write!(text, " +{} more", skipped.len() - NAMES_SHOWN);
    }
}

/// Whom a plan's prompt names: who runs, who is interrupted and who is
/// skipped.
pub(super) struct Prompted<'a> {
    /// The profiles the plan acts on.
    pub(super) targets: &'a [(ProfileIdentity, String)],
    /// The running scripts the action would stop.
    pub(super) interrupted: &'a [String],
    /// The profiles the action skips, with their reasons.
    pub(super) skipped: &'a [BulkRow],
}

/// The plan's prompt: what runs on whom, who is interrupted, who is
/// skipped. One wording for every front end.
pub(super) fn prompt_text(
    action: FleetAction,
    scope: PlanScope,
    card: Option<&str>,
    copy_source: Option<&str>,
    prompted: Prompted<'_>,
) -> String {
    let targets = prompted.targets;
    let interrupted = prompted.interrupted;
    let skipped = prompted.skipped;
    let count = targets.len();
    let noun = match scope {
        PlanScope::Marked { .. } => "marked bot",
        PlanScope::AllShown => "shown bot",
        PlanScope::One => "bot",
    };
    let mut text = String::new();
    prompt_verb(&mut text, action, count, noun, card, copy_source);
    if let PlanScope::Marked { hidden } = scope {
        if hidden > 0 {
            let _ = write!(text, " ({hidden} not shown)");
        }
    }
    text.push_str(": ");
    write_names(&mut text, targets.iter().map(|(_, name)| name.as_str()));
    text.push('.');
    if !interrupted.is_empty() {
        text.push_str(" This stops the running script of ");
        write_names(&mut text, interrupted.iter().map(String::as_str));
        text.push('.');
    }
    if matches!(action, FleetAction::SwitchWorld(_)) {
        text.push_str(
            " Each logs out and back in through the login queue; a running script continues after it reconnects.",
        );
    }
    if !skipped.is_empty() {
        let _ = write!(text, " Skipped {}: ", skipped.len());
        write_skips(&mut text, skipped);
        text.push('.');
    }
    text
}

/// The plan's first line: what runs, on how many bots, and on which card.
fn prompt_verb(
    text: &mut String,
    action: FleetAction,
    count: usize,
    noun: &str,
    card: Option<&str>,
    copy_source: Option<&str>,
) {
    match action {
        FleetAction::Start => match card {
            Some(card) => {
                let _ = write!(text, "Start {card} on {count} {noun}{}", plural(count));
            }
            None => {
                let _ = write!(
                    text,
                    "Start each bot's own card on {count} {noun}{}",
                    plural(count)
                );
            }
        },
        FleetAction::Stop => {
            let _ = write!(text, "Stop {count} {noun}{}", plural(count));
        }
        FleetAction::Assign => {
            let _ = write!(
                text,
                "Assign {} to {count} {noun}{}",
                card.unwrap_or(""),
                plural(count)
            );
        }
        FleetAction::AssignRestart => {
            let _ = write!(
                text,
                "Assign {} and restart it on {count} {noun}{}",
                card.unwrap_or(""),
                plural(count)
            );
        }
        FleetAction::Login => {
            let _ = write!(text, "Log in {count} {noun}{}", plural(count));
        }
        FleetAction::Logout => {
            let _ = write!(text, "Log out {count} {noun}{}", plural(count));
        }
        FleetAction::CopySettings => {
            let _ = write!(
                text,
                "Copy {}'s {} settings to {count} {noun}{}",
                copy_source.unwrap_or(""),
                card.unwrap_or(""),
                plural(count)
            );
        }
        FleetAction::SwitchWorld(world) => {
            let _ = write!(
                text,
                "Move {count} {noun}{} to world {world}",
                plural(count)
            );
        }
    }
}

/// Write one labelled part of the result line, joining it to what came
/// before with a semicolon.
pub(super) fn write_result_part(
    text: &mut String,
    first: &mut bool,
    label: &str,
    rows: &[(String, String)],
) {
    if rows.is_empty() {
        return;
    }
    if !*first {
        text.push_str("; ");
    }
    *first = false;
    let _ = write!(text, "{label} {}: ", rows.len());
    for (index, (name, why)) in rows.iter().take(NAMES_SHOWN).enumerate() {
        if index > 0 {
            text.push_str(", ");
        }
        text.push_str(name);
        if !why.is_empty() {
            let _ = write!(text, " ({why})");
        }
    }
    if rows.len() > NAMES_SHOWN {
        let _ = write!(text, " +{} more", rows.len() - NAMES_SHOWN);
    }
}

pub(super) fn reject(reason: String) -> Applied {
    Applied::Rejected(Rejection::NotApplicable, Some(reason))
}

pub(super) fn no_model(what: &str) -> Applied {
    Applied::Rejected(
        Rejection::NoModel,
        Some(format!("{what}: this front end holds none")),
    )
}
