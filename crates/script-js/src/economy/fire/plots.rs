//! The fire-spot settings policy, the frozen `localFirePlot` half-width and
//! the session's `NoLightTiles` refused-tile sets.

use crate::content::{FirePlot, FIRE_PLOTS, LOG_LEVELS};
use std::cell::RefCell;
use std::collections::HashSet;

use script::production::fire::js_max;
pub use script::production::fire::{
    expanded_local_fire_half, local_fire_half, logs_for_tree, parse_burn_mode, BurnLoad,
    BURN_MODE_OPTIONS,
};

/// The Firemaking level a log kind needs.
pub fn firemaking_level_for_logs(log_name: &str) -> Option<i32> {
    LOG_LEVELS
        .iter()
        .find_map(|(name, level)| (*name == log_name).then_some(*level))
}

/// The fire spot a normalized settings name selects.
pub fn resolve_fire_spot(normalized_name: &str) -> Option<&'static FirePlot> {
    FIRE_PLOTS
        .iter()
        .find(|plot| plot.name.eq_ignore_ascii_case(normalized_name))
}

/// The fire spot whose bank is nearest `(x, z)` (Chebyshev, JS `Math.max`).
pub fn nearest_fire_spot(x: f64, z: f64) -> Option<&'static FirePlot> {
    let mut best = None;
    let mut best_distance = 0.0;
    for plot in FIRE_PLOTS {
        let dx = (x - f64::from(plot.bank.x)).abs();
        let dz = (z - f64::from(plot.bank.z)).abs();
        let distance = js_max(dx, dz);
        if best.is_none() || distance < best_distance {
            best = Some(plot);
            best_distance = distance;
        }
    }
    best
}

/// The tile keys one `NoLightTiles` instance refused this session, in
/// insertion order (the frozen `Set<string>`). Rust holds the set; the JS
/// instance keeps only its slot, so no call ships the set across.
#[derive(Default)]
struct NoLightKeys {
    order: Vec<String>,
    seen: HashSet<String>,
}

thread_local! {
    /// One slot per `new NoLightTiles()` in this isolate thread. Instances are
    /// session-lived script fields, so slots are never reused; the table dies
    /// with the isolate thread.
    static NO_LIGHT: RefCell<Vec<NoLightKeys>> = const { RefCell::new(Vec::new()) };
}

/// A fresh, empty refused-tile set; returns its slot.
pub fn no_light_new() -> usize {
    NO_LIGHT.with(|slots| {
        let mut slots = slots.borrow_mut();
        slots.push(NoLightKeys::default());
        slots.len() - 1
    })
}

fn with_no_light<R>(slot: usize, f: impl FnOnce(&mut NoLightKeys) -> R) -> Option<R> {
    NO_LIGHT.with(|slots| slots.borrow_mut().get_mut(slot).map(f))
}

/// `refused.add(key)`; `None` for an unknown slot.
pub fn no_light_add(slot: usize, key: String) -> Option<()> {
    with_no_light(slot, |keys| {
        if keys.seen.insert(key.clone()) {
            keys.order.push(key);
        }
    })
}

/// `refused.has(key)`.
pub fn no_light_has(slot: usize, key: &str) -> Option<bool> {
    with_no_light(slot, |keys| keys.seen.contains(key))
}

/// `refused.size`.
pub fn no_light_size(slot: usize) -> Option<usize> {
    with_no_light(slot, |keys| keys.order.len())
}

/// The refused keys in insertion order (`for (const key of refused)`).
pub fn no_light_keys(slot: usize) -> Option<Vec<String>> {
    with_no_light(slot, |keys| keys.order.clone())
}

/// `refused.clear()`.
pub fn no_light_clear(slot: usize) -> Option<()> {
    with_no_light(slot, |keys| {
        keys.order.clear();
        keys.seen.clear();
    })
}
