//! The scene demand gate (G1): which one slot's snapshot builds the
//! projection scene a front end's viewport draws.
//!
//! The projection inputs (ground heights, loc hulls) cost about 99 KB and a
//! loc list a scene, so only the slot a visible viewport shows asks for
//! them. The gate is one atomic: a slot's frame loads it, and while no
//! viewport is demanding (the common case) that load is the whole cost. While
//! one is, a slot also hashes its own short name to compare with the
//! demanded slot's.

use std::sync::atomic::{AtomicU64, Ordering};

/// No slot is demanded.
const NONE: u64 = 0;

/// The demanded slot, as a 64-bit FNV-1a hash of its name. A collision
/// would only build one more projection scene.
#[derive(Debug, Default)]
pub(crate) struct SceneDemand(AtomicU64);

impl SceneDemand {
    /// Demand the projection scene of `slot`, or of no slot.
    pub(crate) fn set(&self, slot: Option<&str>) {
        self.0.store(slot.map_or(NONE, hash), Ordering::Relaxed);
    }

    /// Whether `slot`'s frame builds the projection scene.
    pub(crate) fn wanted(&self, slot: &str) -> bool {
        let demanded = self.0.load(Ordering::Relaxed);
        demanded != NONE && demanded == hash(slot)
    }
}

fn hash(name: &str) -> u64 {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    hash.max(1)
}

#[cfg(test)]
#[path = "demand_tests.rs"]
mod tests;
