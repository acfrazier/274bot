//! The rate machinery: server TTLs, address and device budgets, in-flight
//! leases, and the admission blocker that combines them.

use std::time::Instant;

use client_adapter::io::client_stream::LoginCancel;

use super::queue::{AdmitBlocker, Flight, LoginQueue, UidState, UID_COOLDOWN, UID_GRANT_CAP};
/// The constraint that releases `uid` last, or `None` when it may start
/// now. A limit that waits for the in-flight login ranks by the least it
/// can still take (its whole TTL after that return).
pub(super) fn blocker(queue: &LoginQueue, uid: i32, now: Instant) -> Option<AdmitBlocker> {
    let mut worst: Option<(AdmitBlocker, Instant)> = None;
    if let Some(flight) = flight_blocker(queue, now) {
        consider(&mut worst, Some(flight));
    } else {
        consider(&mut worst, spacing_blocker(queue, now));
    }
    consider(&mut worst, server_hold_blocker(queue, now));
    consider(&mut worst, address_blocker(queue, now));
    consider(&mut worst, device_blocker(queue, uid, now));
    worst.map(|(blocker, _)| blocker)
}

/// Keep the candidate that releases latest.
fn consider(
    worst: &mut Option<(AdmitBlocker, Instant)>,
    candidate: Option<(AdmitBlocker, Instant)>,
) {
    let Some((blocker, release)) = candidate else {
        return;
    };
    if worst.is_none_or(|(_, latest)| release > latest) {
        *worst = Some((blocker, release));
    }
}

/// The in-flight slot blocker: a retiring flight first, else any live one.
fn flight_blocker(queue: &LoginQueue, now: Instant) -> Option<(AdmitBlocker, Instant)> {
    let (in_flight, retiring) = flight_census(queue, now);
    (in_flight >= queue.max_in_flight).then(|| {
        let blocker = if retiring {
            AdmitBlocker::Retiring
        } else {
            AdmitBlocker::Handshake
        };
        (blocker, now)
    })
}

/// Flights still holding the slot, and whether any of them is retiring.
fn flight_census(queue: &LoginQueue, now: Instant) -> (usize, bool) {
    let mut has_retiring_flight = false;
    let in_flight = queue
        .flights
        .iter()
        .filter(|flight| {
            let expired = flight.lease_end(queue.handshake_hold) <= now;
            let retiring = flight.retiring || (flight.started.is_some() && expired);
            has_retiring_flight |= retiring;
            retiring || !expired
        })
        .count();
    (in_flight, has_retiring_flight)
}

/// The minimum start gap, when the latest start is still inside it.
fn spacing_blocker(queue: &LoginQueue, now: Instant) -> Option<(AdmitBlocker, Instant)> {
    let until = queue
        .last_start
        .into_iter()
        .chain(queue.flights.iter().map(Flight::pacing_start))
        .max()
        .map(|last| last + queue.spacing)
        .filter(|until| *until > now)?;
    Some((AdmitBlocker::Spacing { until }, until))
}

/// A server throttle report still in effect.
fn server_hold_blocker(queue: &LoginQueue, now: Instant) -> Option<(AdmitBlocker, Instant)> {
    let until = queue.throttle_until.filter(|until| *until > now)?;
    Some((AdmitBlocker::ServerHold { until }, until))
}

/// The address window end when no flight is in, else `None`.
fn address_window_end(queue: &LoginQueue) -> Option<Instant> {
    queue.flights.is_empty().then(|| {
        queue
            .ip_last
            .expect("address ack time exists when cap is reached")
            + queue.ip_window
    })
}

/// The address cap reached while its window is not idle.
fn address_blocker(queue: &LoginQueue, now: Instant) -> Option<(AdmitBlocker, Instant)> {
    (queue.ip_count >= queue.ip_cap && !address_idle(queue, now)).then(|| {
        let until = address_window_end(queue);
        let release = until.unwrap_or(now + queue.ip_window);
        (
            AdmitBlocker::AddressBudget {
                attempts: queue.ip_count as u32,
                until,
            },
            release,
        )
    })
}

/// The device cap: an unreturned grant holds it open, else the cooldown of
/// the latest actual return.
fn device_blocker(queue: &LoginQueue, uid: i32, now: Instant) -> Option<(AdmitBlocker, Instant)> {
    let state = queue
        .by_uid
        .get(&uid)
        .filter(|state| state.count >= UID_GRANT_CAP)?;
    if queue.flights.iter().any(|flight| flight.uid == uid) {
        return Some((
            AdmitBlocker::DeviceBudget { until: None },
            now + UID_COOLDOWN,
        ));
    }
    let until = state
        .last
        .map(|last| last + UID_COOLDOWN)
        .filter(|until| *until > now)?;
    Some((AdmitBlocker::DeviceBudget { until: Some(until) }, until))
}

/// The address count has gone a whole idle TTL without an attempt.
fn address_idle(queue: &LoginQueue, now: Instant) -> bool {
    queue.flights.is_empty()
        && queue
            .ip_last
            .is_some_and(|last| now.saturating_duration_since(last) >= queue.ip_window)
}

/// Expire unstarted reservations and move timed-out started flights into
/// `Retiring`. The returned cancellation effects are fired by the caller
/// only after it releases the queue lock.
pub(super) fn expire(queue: &mut LoginQueue, now: Instant) -> Vec<LoginCancel> {
    let mut cancels = Vec::new();
    let hold = queue.handshake_hold;
    let mut i = 0;
    while i < queue.flights.len() {
        if queue.flights[i].lease_end(hold) > now {
            i += 1;
            continue;
        }
        if queue.flights[i].started.is_none() {
            let flight = queue.flights.remove(i);
            release_reservation(queue, flight.uid);
            continue;
        }
        if !queue.flights[i].retiring {
            queue.flights[i].retiring = true;
            cancels.push(
                queue.flights[i]
                    .cancel
                    .take()
                    .expect("a started flight owns its cancellation token"),
            );
        }
        i += 1;
    }
    prune_uid(queue, now);
    if queue.throttle_until.is_some_and(|until| until <= now) {
        queue.throttle_until = None;
    }
    if address_idle(queue, now) {
        queue.ip_count = 0;
        queue.ip_last = None;
    }
    cancels
}

/// The server TTLs run from an attempt's actual return.
pub(super) fn settle(queue: &mut LoginQueue, uid: i32, at: Instant) {
    if let Some(state) = queue.by_uid.get_mut(&uid) {
        state.last = Some(state.last.map_or(at, |last| last.max(at)));
    }
    queue.ip_last = Some(queue.ip_last.map_or(at, |last| last.max(at)));
}

/// Remove an unused permit's address and device reservations without
/// starting either server TTL.
pub(super) fn release_reservation(queue: &mut LoginQueue, uid: i32) {
    let unused_uid = {
        let state = queue
            .by_uid
            .get_mut(&uid)
            .expect("a granted uid is tracked");
        state.count = state
            .count
            .checked_sub(1)
            .expect("pending uid grant is counted");
        state.count == 0 && state.last.is_none()
    };
    queue.ip_count = queue
        .ip_count
        .checked_sub(1)
        .expect("pending address grant is counted");
    if unused_uid && !queue.flights.iter().any(|flight| flight.uid == uid) {
        queue.by_uid.remove(&uid);
    }
}

/// Reserve the queue place and the address and device counts for a grant.
pub(super) fn grant(queue: &mut LoginQueue, queue_index: usize, now: Instant) {
    let entry = queue
        .queue
        .remove(queue_index)
        .expect("the eligible queue entry exists");
    debug_assert!(entry.not_before.is_none_or(|until| until <= now));
    let owner = entry.owner;
    let uid = entry.uid;
    queue.ip_count += 1;

    let pending = queue.flights.iter().any(|flight| flight.uid == uid);
    let state = queue.by_uid.entry(uid).or_insert(UidState {
        count: 0,
        last: None,
    });
    if state.count >= UID_GRANT_CAP {
        debug_assert!(!pending);
        state.count = 0;
        state.last = None;
    }
    state.count += 1;
    queue.flights.push(Flight {
        owner,
        uid,
        granted: now,
        started: None,
        cancel: None,
        retiring: false,
    });
}

/// Drop every uid accounting row after a cooldown idle when it has no
/// pending permit. Queue identity is stored separately, so an expired
/// waiting uid keeps its FIFO place while its partial counter resets.
fn prune_uid(queue: &mut LoginQueue, now: Instant) {
    let flights = &queue.flights;
    queue
        .by_uid
        .retain(|uid, state| keep_uid(flights, uid, state, now));
}

/// Keep a uid row while a flight still owns it or its cooldown is running.
fn keep_uid(flights: &[Flight], uid: &i32, state: &UidState, now: Instant) -> bool {
    flights.iter().any(|flight| flight.uid == *uid)
        || state
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < UID_COOLDOWN)
}
