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
    slot.consumed.push_back((slot.session, sequence, game_tick));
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


