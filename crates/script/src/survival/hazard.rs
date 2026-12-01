use serde::{Deserialize, Serialize};

/// The Hitpoints value used to evaluate a step's damage formula.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum HazardStat {
    /// A constant formula that uses only `plus`.
    None,
    /// The current Hitpoints level.
    Current,
    /// The Hitpoints base level.
    Base,
}

/// A step's own damage source: `min(cap, floor(stat * mul / div) + plus)`.
/// Integer division truncates as the content's `calc` does. `of: None` is a
/// constant (`plus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepHazard {
    /// The stat input, if any.
    pub of: HazardStat,
    /// The formula multiplier.
    pub mul: u8,
    /// The formula divisor; compiled hazards require this to be at least 1.
    pub div: u8,
    /// The amount added after integer division.
    pub plus: i8,
    /// Optional upper bound applied after `plus`.
    pub cap: Option<u8>,
}

impl StepHazard {
    /// The most one event deals at current Hitpoints `hp` and base `hp_base`.
    /// The result is never below zero.
    pub fn max_damage(self, hp: i32, hp_base: i32) -> i32 {
        if self.div == 0 {
            // Invalid authored hazards are rejected by the compiler. If a
            // caller constructs one directly, fail closed rather than divide
            // by zero or under-price its damage.
            return i32::MAX;
        }

        let stat = match self.of {
            HazardStat::None => 0,
            HazardStat::Current => hp,
            HazardStat::Base => hp_base,
        };
        let scaled = i64::from(stat) * i64::from(self.mul) / i64::from(self.div);
        let damage = (scaled + i64::from(self.plus)).max(0);
        let damage = self.cap.map_or(damage, |cap| damage.min(i64::from(cap)));
        damage.min(i64::from(i32::MAX)) as i32
    }

    /// The least Hitpoints value in `from..=hp_base` whose quiet, poison-aware
    /// eat line is clear. Returns `None` when no such value exists.
    pub fn release_hitpoints(self, from: i32, hp_base: i32, poison: i32) -> Option<i32> {
        if from > hp_base {
            return None;
        }

        (from..=hp_base).find(|&hp| {
            let eat_line = 2 * i64::from(self.max_damage(hp, hp_base)) + 1 + i64::from(poison);
            i64::from(hp) > eat_line
        })
    }
}
