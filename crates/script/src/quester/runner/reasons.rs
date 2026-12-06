//! Journal-park labels, step error reasons and quest-gate evidence text.

use super::*;
use crate::native::ActionError;

/// `modal root R (first text)`: the open chat page a journal park names.
pub(super) fn chat_page_label(tick: &NativeTick<'_>) -> String {
    let Some(chat) = tick.cx.snapshot().chat_modal() else {
        return String::from("an unobserved chat page");
    };
    let mut label = format!("modal root {}", chat.value.root);
    if let Some(text) = chat.value.texts.iter().find(|text| !text.is_empty()) {
        let _ = write!(label, " ({text})");
    }
    label
}

pub(super) fn trace_error_reason(error: &ActionError) -> &str {
    match error {
        ActionError::Unavailable(reason)
        | ActionError::Failed(reason)
        | ActionError::Blocked(reason) => reason.as_ref(),
        ActionError::BankDeposit(reason) => reason.message(),
        ActionError::NeedsEvidence(_) => "needs evidence",
        ActionError::CombatInterrupted => "dialogue interrupted by combat",
        ActionError::Relocated(_) => "the server moved the player during the walk",
        ActionError::UserInput => super::super::families::MANUAL_MOVEMENT_MESSAGE,
        _ => "step error",
    }
}
pub(super) fn quest_gate_evidence_detail(gates: &[api::selected::QuestGate]) -> Arc<str> {
    let mut detail = String::from("needs evidence:");
    for (index, gate) in gates.iter().enumerate() {
        if index > 0 {
            detail.push(';');
        }
        detail.push_str(" quest ");
        match gate {
            api::selected::QuestGate::Complete(quest) => {
                let _ = write!(detail, "{}; completion; evidence state unknown", quest.0);
            }
            api::selected::QuestGate::Window(window)
            | api::selected::QuestGate::WindowOrComplete(window) => {
                let _ = write!(
                    detail,
                    "{}; signal {}; window; minimum ",
                    window.quest.0, window.signal.0
                );
                match window.values.min {
                    Some(minimum) => {
                        let _ = write!(detail, "{minimum}");
                    }
                    None => detail.push_str("none"),
                }
                detail.push_str("; maximum ");
                match window.values.max {
                    Some(maximum) => {
                        let _ = write!(detail, "{maximum}");
                    }
                    None => detail.push_str("none"),
                }
                detail.push_str("; evidence state unknown");
            }
        }
    }
    Arc::from(detail)
}
