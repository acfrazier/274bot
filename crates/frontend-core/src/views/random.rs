//! The random-event guardian lines: the detail's status line and the one
//! runtime sentence both front ends show.

use std::fmt::Write as _;

/// Guardian kind names (kebab-case), in discriminant order.
const RANDOM_KIND_NAMES: [&str; 10] = [
    "dialog",
    "pick",
    "evade",
    "maze",
    "mime",
    "box",
    "lamp",
    "hazard",
    "lost-tool",
    "lost-gear",
];

/// `dialog: mysterious old man (hold) (off)`, then, when the Guardian
/// publishes how it answers the event, ` | Fighting River troll.` (design
/// V11D 7.1). Returns false when nothing is detected.
pub(crate) fn write_random(out: &mut String, random: &host_play::RandomStatus) -> bool {
    let Some(kind) = random.kind else {
        return false;
    };
    let name = random.name.as_deref().unwrap_or("?");
    let _ = write!(out, "{}: {}", random_kind_name(kind), name);
    if random.hold {
        out.push_str(" (hold)");
    }
    if !random.toggle {
        out.push_str(" (off)");
    }
    if let Some(response) = random.response {
        out.push_str(" | ");
        write_random_response(out, name, response);
    }
    true
}

/// The words for how the Guardian answers the event `name` now: the one
/// runtime sentence the panel and the TUI both show. A bounded failure never
/// reads as handled, and a reason is a short phrase, not a token. It writes
/// into `out` and allocates nothing of its own.
pub fn write_random_response(out: &mut String, name: &str, response: api::random::RandomResponse) {
    use api::random::ResponseState;
    match response.state {
        ResponseState::Fighting => {
            out.push_str("Fighting ");
            event(out, name);
            out.push('.');
        }
        ResponseState::Fleeing => write_fleeing(out, name, response.reason),
        ResponseState::Picking => {
            out.push_str("Picking ");
            event(out, name);
            out.push_str(" fruit.");
        }
        ResponseState::ScriptOwned => {
            out.push_str("Script handling ");
            event(out, name);
            out.push('.');
        }
        ResponseState::Stopped => write_stopped(out, name, response.reason),
        ResponseState::HandlingOff => out.push_str("Random-event handling is off."),
    }
}

/// Guardian kind names (kebab-case).
pub fn random_kind_name(kind: api::RandomKind) -> &'static str {
    RANDOM_KIND_NAMES[kind as usize]
}

/// The event name with its first letter in capitals.
fn event(out: &mut String, name: &str) {
    let mut chars = name.chars();
    if let Some(first) = chars.next() {
        out.extend(first.to_uppercase());
        out.push_str(chars.as_str());
    }
}

fn response_reason(reason: Option<api::random::ResponseReason>) -> Option<&'static str> {
    reason.map(reason_phrase)
}

fn reason_phrase(reason: api::random::ResponseReason) -> &'static str {
    use api::random::ResponseReason;
    match reason {
        ResponseReason::Immune => "cannot be damaged",
        ResponseReason::NotFought => "Fight does not apply",
        ResponseReason::EscapeReserve => "Hitpoints cannot pay for the escape",
        ResponseReason::UnavailableFacts => "facts for the fight are missing",
        ResponseReason::UnavailableSetup => "the held setup cannot fight",
        ResponseReason::Cancelled => "the fight was cancelled",
        ResponseReason::ExhaustedBudget => "out of time",
        ResponseReason::FightEnded => "the fight ended",
    }
}

fn write_fleeing(out: &mut String, name: &str, reason: Option<api::random::ResponseReason>) {
    use api::random::ResponseReason;
    if reason == Some(ResponseReason::NotFought) {
        out.push_str("Fleeing angry ");
        event(out, name);
    } else {
        out.push_str("Fleeing ");
        event(out, name);
        if let Some(reason) = response_reason(reason) {
            out.push_str(": ");
            out.push_str(reason);
        }
    }
    out.push('.');
}

fn write_stopped(out: &mut String, name: &str, reason: Option<api::random::ResponseReason>) {
    event(out, name);
    out.push_str(": handling stopped");
    if let Some(reason) = response_reason(reason) {
        out.push_str(" \u{2014} ");
        out.push_str(reason);
    }
    out.push('.');
}
