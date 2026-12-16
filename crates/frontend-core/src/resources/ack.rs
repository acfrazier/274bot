//! The background-bots notice acknowledgement state.

use crate::prefs::UiPreferences;

const BACKGROUND_BOTS_ACK_KEY: &str = "background_bots_ack";

/// Whether the operator acknowledged that other profiles keep running.
pub fn background_bots_acked(preferences: &UiPreferences) -> bool {
    preferences
        .value(BACKGROUND_BOTS_ACK_KEY)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

pub fn background_bots_ack_error(err: &impl std::fmt::Display) -> String {
    format!("background bots: {err}")
}

pub fn clear_background_bots_ack_error(error: &mut Option<String>) {
    if error
        .as_deref()
        .is_some_and(|msg| msg.starts_with("background bots:"))
    {
        *error = None;
    }
}

/// Submit the acknowledgement without waiting for storage.
pub fn begin_persist_background_bots_ack(
    preferences: &UiPreferences,
) -> Result<host_play::local_state::Update, host_play::local_state::PreferenceError> {
    preferences.begin_set(BACKGROUND_BOTS_ACK_KEY, serde_json::Value::Bool(true))
}
