//! The fire-spot settings policy, the frozen `localFirePlot` half-width and
//! the session's `NoLightTiles` refused-tile sets.

use crate::content::{FirePlot, FIRE_PLOTS, LOG_LEVELS};
use std::cell::RefCell;
use std::collections::HashSet;

/// Frozen burn-mode settings labels.
pub const BURN_MODE_OPTIONS: [&str; 2] = ["Off", "Chop then burn"];

/// Half-width of the frozen `localFirePlot` box when the caller omits `half`.
const LOCAL_FIRE_HALF: f64 = 8.0;
/// The smallest half-width the frozen box allows.
const LOCAL_FIRE_MIN_HALF: f64 = 2.0;

/// The burn mode a normalized settings label selects.
pub fn parse_burn_mode(normalized_label: &str) -> &'static str {
    if normalized_label == "chop then burn" {
        "chop-then-burn"
    } else {
        "off"
    }
}

/// The log kind a normalized tree name drops.
pub fn logs_for_tree(normalized_name: &str) -> &'static str {
    if matches!(normalized_name, "tree" | "dead tree" | "evergreen") {
        return "Logs";
    }
    const KINDS: [(&str, &str); 5] = [
        ("oak", "Oak logs"),
        ("willow", "Willow logs"),
        ("maple", "Maple logs"),
        ("yew", "Yew logs"),
        ("magic", "Magic logs"),
    ];
    KINDS
        .iter()
        .find(|(kind, _)| normalized_name.contains(kind))
        .map_or("Logs", |(_, logs)| logs)
}

/// The Firemaking level a log kind needs.
pub fn firemaking_level_for_logs(log_name: &str) -> Option<i32> {
    LOG_LEVELS
        .iter()
        .find_map(|(name, level)| (*name == log_name).then_some(*level))
}

/// The chop-then-burn full-load facts.
#[derive(Debug, Clone, Copy)]
pub struct BurnLoad {
    pub mode_matches: bool,
    pub inventory_full: bool,
    pub log_count_positive: bool,
    pub has_tinderbox: bool,
}

impl BurnLoad {
    /// Whether the chop-then-burn mode burns a full load now.
    pub fn burns(self) -> bool {
        self.mode_matches && self.inventory_full && self.log_count_positive && self.has_tinderbox
    }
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

/// The grown `localFirePlot` half-width.
pub fn expanded_local_fire_half(half_x: f64, half_z: f64, grow_by: f64) -> f64 {
    js_max(half_x, half_z) + js_max(1.0, grow_by)
}

/// JS `Math.max(a, b)`: `NaN` wins and `+0` beats `-0`.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == 0.0 && b == 0.0 {
        return if a.is_sign_positive() || b.is_sign_positive() {
            0.0
        } else {
            -0.0
        };
    }
    a.max(b)
}

/// Frozen `localFirePlot` half-width: `Math.max(2, Math.floor(half))`, with
/// `half = 8` when the caller omits it. `NaN` stays `NaN` (`Math.max`).
pub fn local_fire_half(half: Option<f64>) -> f64 {
    let half = half.unwrap_or(LOCAL_FIRE_HALF).floor();
    if half.is_nan() {
        f64::NAN
    } else {
        half.max(LOCAL_FIRE_MIN_HALF)
    }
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
