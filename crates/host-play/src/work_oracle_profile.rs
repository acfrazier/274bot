use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{LazyLock, Mutex};

pub(crate) const SAMPLE_CAPACITY: usize = 256;
const PROFILE_SCHEMA: &str = "274bot-w-sequence-profile-v1";

#[derive(Default)]
struct SlotProfile {
    received: VecDeque<(u64, u64)>,
    consumed: VecDeque<(u64, u64, u64)>,
    latest_received: Option<u64>,
    first_received: Option<u64>,
    latest_consumed: Option<u64>,
    dropped_received: u64,
    dropped_consumed: u64,
    duplicate_received: u64,
    duplicate_consumed: u64,
    missing_received: u64,
    missing_consumed: u64,
    unmatched_consumed: u64,
    invalid_receive_ranges: u64,
    session: u64,
    session_boundaries: u64,
    window_open: bool,
}

static PROFILES: LazyLock<Mutex<BTreeMap<String, SlotProfile>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

fn profiles() -> &'static Mutex<BTreeMap<String, SlotProfile>> {
    &PROFILES
}

fn record_received(slot: &mut SlotProfile, sequence: u64) {
    if sequence == 0 {
        slot.invalid_receive_ranges = slot.invalid_receive_ranges.saturating_add(1);
        return;
    }
    if let Some(previous) = slot.latest_received {
        if sequence <= previous {
            slot.duplicate_received = slot.duplicate_received.saturating_add(1);
            return;
        }
        slot.missing_received = slot
            .missing_received
            .saturating_add(sequence.saturating_sub(previous).saturating_sub(1));
    } else {
        slot.first_received = Some(sequence);
    }
    slot.latest_received = Some(sequence);
    if slot.received.len() == SAMPLE_CAPACITY {
        slot.received.pop_front();
        slot.dropped_received = slot.dropped_received.saturating_add(1);
    }
    slot.received.push_back((slot.session, sequence));
}

fn record_consumed(slot: &mut SlotProfile, sequence: u64, game_tick: u64) {
    if sequence == 0 {
        slot.unmatched_consumed = slot.unmatched_consumed.saturating_add(1);
        return;
    }
    if !slot.received.contains(&(slot.session, sequence)) {
        slot.unmatched_consumed = slot.unmatched_consumed.saturating_add(1);
    }
    if let Some(previous) = slot.latest_consumed {
        if sequence <= previous {
            slot.duplicate_consumed = slot.duplicate_consumed.saturating_add(1);
        } else {
            slot.missing_consumed = slot
                .missing_consumed
                .saturating_add(sequence.saturating_sub(previous).saturating_sub(1));
            slot.latest_consumed = Some(sequence);
        }
    } else {
        if let Some(first) = slot.first_received {
            slot.missing_consumed = slot
                .missing_consumed
                .saturating_add(sequence.saturating_sub(first));
        }
        slot.latest_consumed = Some(sequence);
    }
    if slot.consumed.len() == SAMPLE_CAPACITY {
        slot.consumed.pop_front();
        slot.dropped_consumed = slot.dropped_consumed.saturating_add(1);
    }
    slot.consumed
        .push_back((slot.session, sequence, game_tick));
}

/// Record every decoded PLAYER_INFO generation during the open work window.
/// `latest_sequence` is relative to the current client session.
pub(crate) fn receive_range(account: &str, latest_sequence: u64, packet_delta: u64) {
    if packet_delta == 0 {
        return;
    }
    let mut profiles = profiles()
        .lock()
        .expect("work-oracle profile mutex is not poisoned");
    let Some(slot) = profiles.get_mut(account) else {
        return;
    };
    if !slot.window_open {
        return;
    }
    let Some(first_sequence) = latest_sequence.checked_sub(packet_delta - 1) else {
        slot.invalid_receive_ranges = slot.invalid_receive_ranges.saturating_add(1);
        return;
    };
    if first_sequence == 0 {
        slot.invalid_receive_ranges = slot.invalid_receive_ranges.saturating_add(1);
        return;
    }

    let retained = packet_delta.min(SAMPLE_CAPACITY as u64);
    let dropped = packet_delta - retained;
    let first_retained = latest_sequence - (retained - 1);
    slot.dropped_received = slot.dropped_received.saturating_add(dropped);
    for sequence in first_retained..=latest_sequence {
        record_received(slot, sequence);
    }
}

#[cfg(test)]
pub(crate) fn receive_sequence(account: &str, sequence: u64) {
    let mut profiles = profiles()
        .lock()
        .expect("work-oracle profile mutex is not poisoned");
    record_received(profiles.entry(account.to_owned()).or_default(), sequence);
}

#[cfg(test)]
pub(crate) fn consume_sequence(account: &str, sequence: u64, game_tick: u64) {
    let mut profiles = profiles()
        .lock()
        .expect("work-oracle profile mutex is not poisoned");
    record_consumed(
        profiles.entry(account.to_owned()).or_default(),
        sequence,
        game_tick,
    );
}

/// Mark the latest received packet consumed during the open work window.
/// A coalesced batch remains a sequence gap.
pub(crate) fn consume_latest(account: &str, game_tick: u64) {
    let mut profiles = profiles()
        .lock()
        .expect("work-oracle profile mutex is not poisoned");
    let Some(slot) = profiles.get_mut(account) else {
        return;
    };
    if !slot.window_open {
        return;
    }
    if let Some(sequence) = slot.latest_received {
        record_consumed(slot, sequence, game_tick);
    }
}

fn clear_window(slot: &mut SlotProfile) {
    *slot = SlotProfile::default();
}

pub(crate) fn begin_window(account: &str) {
    let mut profiles = profiles()
        .lock()
        .expect("work-oracle profile mutex is not poisoned");
    let slot = profiles.entry(account.to_owned()).or_default();
    clear_window(slot);
    slot.window_open = true;
}

/// Stop collecting work samples before the harness starts script teardown.
pub(crate) fn end_window(account: &str) {
    let mut profiles = profiles()
        .lock()
        .expect("work-oracle profile mutex is not poisoned");
    if let Some(slot) = profiles.get_mut(account) {
        slot.window_open = false;
    }
}

/// Mark a session boundary without discarding evidence already collected in
/// the observation window. Sequence continuity restarts within the new session.
pub(crate) fn reset_session(account: &str) {
    let mut profiles = profiles()
        .lock()
        .expect("work-oracle profile mutex is not poisoned");
    let Some(slot) = profiles.get_mut(account) else {
        return;
    };
    if !slot.window_open {
        return;
    }
    slot.session = slot.session.saturating_add(1);
    slot.session_boundaries = slot.session_boundaries.saturating_add(1);
    slot.latest_received = None;
    slot.first_received = None;
    slot.latest_consumed = None;
}

pub(crate) fn snapshots() -> Value {
    let profiles = profiles()
        .lock()
        .expect("work-oracle profile mutex is not poisoned");
    let slots = profiles
        .iter()
        .map(|(account, slot)| {
            json!({
                "account": account,
                "received": slot.received.iter().map(|(session, seq)| json!({"session": session, "seq": seq})).collect::<Vec<_>>(),
                "consumed": slot.consumed.iter().map(|(session, seq, tick)| json!({"session": session, "seq": seq, "game_tick": tick})).collect::<Vec<_>>(),
                "dropped_received": slot.dropped_received,
                "dropped_consumed": slot.dropped_consumed,
                "duplicate_received": slot.duplicate_received,
                "duplicate_consumed": slot.duplicate_consumed,
                "missing_received": slot.missing_received,
                "missing_consumed": slot.missing_consumed,
                "unmatched_consumed": slot.unmatched_consumed,
                "invalid_receive_ranges": slot.invalid_receive_ranges,
                "session_boundaries": slot.session_boundaries,
                "window_open": slot.window_open,
            })
        })
        .collect::<Vec<_>>();
    json!({"schema": PROFILE_SCHEMA, "slots": slots})
}

#[cfg(test)]
pub(crate) fn clear_for_test() {
    profiles()
        .lock()
        .expect("work-oracle profile mutex is not poisoned")
        .clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_received_and_consumed_player_info_sequences() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_for_test();
        receive_sequence("alice", 4);
        receive_sequence("alice", 5);
        consume_sequence("alice", 4, 104);
        let profile = snapshots();
        let slot = &profile["slots"][0];
        assert_eq!(slot["account"], "alice");
        assert_eq!(slot["received"].as_array().unwrap().len(), 2);
        assert_eq!(slot["received"][0]["seq"], 4);
        assert_eq!(slot["consumed"].as_array().unwrap().len(), 1);
        assert_eq!(slot["consumed"][0]["seq"], 4);
        assert_eq!(slot["consumed"][0]["game_tick"], 104);
        assert_eq!(slot["dropped_received"], 0);
        assert_eq!(slot["dropped_consumed"], 0);
    }

    #[test]
    fn bounded_sequence_samples_report_eviction() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_for_test();
        for sequence in 1..=300 {
            receive_sequence("alice", sequence);
        }
        let slot = &snapshots()["slots"][0];
        assert_eq!(slot["received"].as_array().unwrap().len(), SAMPLE_CAPACITY);
        assert_eq!(slot["received"][0]["seq"], 45);
        assert_eq!(slot["dropped_received"], 44);
    }

    #[test]
    fn duplicate_receive_sequence_is_not_counted_twice() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_for_test();
        receive_sequence("alice", 7);
        receive_sequence("alice", 7);
        let slot = &snapshots()["slots"][0];
        assert_eq!(slot["received"].as_array().unwrap().len(), 1);
        assert_eq!(slot["duplicate_received"], 1);
    }

    #[test]
    fn coalesced_receive_records_all_packets_and_missing_consumption() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_for_test();
        begin_window("alice");
        receive_range("alice", 5, 2);
        consume_latest("alice", 104);
        let slot = &snapshots()["slots"][0];
        assert_eq!(slot["received"][0]["seq"], 4);
        assert_eq!(slot["received"][1]["seq"], 5);
        assert_eq!(slot["consumed"][0]["seq"], 5);
        assert_eq!(slot["missing_consumed"], 1);
    }

    #[test]
    fn session_reset_preserves_window_samples_and_marks_boundary() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_for_test();
        begin_window("alice");
        receive_range("alice", 4, 1);
        consume_latest("alice", 104);

        reset_session("alice");
        receive_range("alice", 1, 1);
        consume_latest("alice", 105);

        let slot = &snapshots()["slots"][0];
        assert_eq!(slot["session_boundaries"], 1);
        assert_eq!(slot["received"].as_array().unwrap().len(), 2);
        assert_eq!(slot["received"][0]["session"], 0);
        assert_eq!(slot["received"][0]["seq"], 4);
        assert_eq!(slot["received"][1]["session"], 1);
        assert_eq!(slot["received"][1]["seq"], 1);
        assert_eq!(slot["consumed"][0]["session"], 0);
        assert_eq!(slot["consumed"][0]["seq"], 4);
        assert_eq!(slot["consumed"][1]["session"], 1);
        assert_eq!(slot["consumed"][1]["seq"], 1);
        assert_eq!(slot["missing_received"], 0);
        assert_eq!(slot["missing_consumed"], 0);
    }

    #[test]
    fn closing_window_excludes_later_teardown_ticks() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_for_test();
        begin_window("alice");
        receive_range("alice", 1, 1);
        consume_latest("alice", 104);
        end_window("alice");

        receive_range("alice", 2, 1);
        consume_latest("alice", 105);
        reset_session("alice");

        let slot = &snapshots()["slots"][0];
        assert_eq!(slot["window_open"], false);
        assert_eq!(slot["received"].as_array().unwrap().len(), 1);
        assert_eq!(slot["consumed"].as_array().unwrap().len(), 1);
        assert_eq!(slot["session_boundaries"], 0);
    }

    #[test]
    fn session_reset_does_not_mix_sequences() {
        let _guard = TEST_LOCK.lock().unwrap();
        clear_for_test();
        begin_window("alice");
        receive_range("alice", 4, 1);
        reset_session("alice");
        receive_range("alice", 1, 1);
        let slot = &snapshots()["slots"][0];
        assert_eq!(slot["session_boundaries"], 1);
        assert_eq!(slot["received"].as_array().unwrap().len(), 2);
        assert_eq!(slot["received"][0]["seq"], 4);
        assert_eq!(slot["received"][1]["seq"], 1);
    }
}
