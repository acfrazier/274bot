//! Live-slot facts the operator session's resource meter samples
//! (`frontend-core` owns the meter itself), the background-bot count, and
//! the background-bots notice preference. The shared `panel-ui.json`
//! preferences are the process local-state service's `preferences` domain
//! (T5.2 r3, [`crate::local_state::Preferences`]); nothing here reads or
//! writes the file.

use crate::local_state::Preferences;
use crate::Play;

/// One live worker lifetime at sample time. Terminal history rows are omitted
/// by the Play snapshot that produces these facts.
#[derive(Debug, Clone, Copy)]
pub struct LiveSlot<'a> {
    pub name: &'a str,
    /// [`crate::SlotArm::lifetime_id`]: a respawn of the same name is a
    /// different lifetime.
    pub lifetime: u64,
    pub ingame: bool,
    /// `bytes_in + bytes_out` of the current stream.
    pub traffic_bytes: u64,
    /// The row's [`crate::SlotStatus::stream_epoch`]: it changes whenever
    /// the byte counters restart.
    pub stream: u32,
}

impl Play {
    /// Visit each worker lifetime that is still owned (`arm` present), in
    /// one pass over the status rows. Logged-out, queued, connecting, and
    /// disconnected workers count; terminal history rows and retired slots
    /// do not. A worker whose row is not published yet has no traffic.
    pub fn for_each_live_slot(&self, mut visit: impl FnMut(LiveSlot<'_>)) {
        let statuses = crate::lock_statuses(&self.statuses);
        let mut visited = 0;
        for row in statuses.iter() {
            if let Some(arm) = self.slots.arms.get(&row.username) {
                visited += 1;
                visit(LiveSlot {
                    name: &row.username,
                    lifetime: arm.lifetime_id(),
                    ingame: row.ingame,
                    traffic_bytes: row.bytes_in.wrapping_add(row.bytes_out),
                    stream: row.stream_epoch,
                });
            }
        }
        if visited == self.slots.arms.len() {
            return;
        }
        // A spawn publishes its row at once, so this scan is for arms
        // attached without a worker (fixtures) only.
        for (name, arm) in &self.slots.arms {
            if !statuses.iter().any(|row| &row.username == name) {
                visit(LiveSlot {
                    name,
                    lifetime: arm.lifetime_id(),
                    ingame: false,
                    traffic_bytes: 0,
                    stream: 0,
                });
            }
        }
    }

    pub fn background_bot_count(&self, focused: Option<&str>) -> usize {
        self.slots
            .arms
            .keys()
            .filter(|name| focused != Some(name.as_str()))
            .count()
    }
}

/// Live slots that are not the focused profile.
pub fn background_bot_count<I, S>(live: I, focused: Option<&str>) -> usize
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    live.into_iter()
        .filter(|name| focused != Some(name.as_ref()))
        .count()
}

const BACKGROUND_BOTS_ACK_KEY: &str = "background_bots_ack";

/// Whether the operator acknowledged that other profiles keep running.
pub fn background_bots_acked(preferences: &Preferences) -> bool {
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
    preferences: &Preferences,
) -> Result<crate::local_state::Update, crate::local_state::PreferenceError> {
    preferences.begin_set(BACKGROUND_BOTS_ACK_KEY, serde_json::Value::Bool(true))
}
