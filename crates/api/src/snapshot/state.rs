//! Pure snapshot decoder state held inside [`GameSnapshot`](super::GameSnapshot).
//!
//! `client-adapter` populates these fields from a live client while `api`
//! keeps `GameSnapshot` free of `client` dependencies.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;

use super::{LocLayer, LocView, WorldTile};

/// Replay-zone tracking state for loc observations.
#[doc(hidden)]
#[derive(Default)]
pub struct LocObservation {
    pub replay_complete: [u64; 3],
    pub unsettled_slots: Vec<(WorldTile, LocLayer)>,
}

/// Shared loc rows published by one snapshot rebuild.
#[doc(hidden)]
#[derive(Clone)]
pub struct LocRows {
    pub key: Option<LocRowsKey>,
    pub rows: Box<[LocView]>,
}

/// Cache key describing everything a client's loc rows depend on.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LocRowsKey {
    pub region: u64,
    pub locs: u64,
    pub level: i32,
    pub base: (i32, i32),
    pub varp: u64,
    pub origin: Option<(i32, i32)>,
    pub world: bool,
}

impl LocRows {
    /// Shared empty list used for newly initialized snapshots.
    pub fn empty() -> Arc<LocRows> {
        static EMPTY: std::sync::LazyLock<Arc<LocRows>> = std::sync::LazyLock::new(|| {
            Arc::new(LocRows {
                key: None,
                rows: Box::new([]),
            })
        });
        EMPTY.clone()
    }

    /// Build offline fixture rows.
    pub fn seeded(rows: Vec<LocView>) -> Arc<LocRows> {
        Arc::new(LocRows {
            key: None,
            rows: rows.into_boxed_slice(),
        })
    }

    /// Borrow the underlying loc views.
    pub fn rows(&self) -> &[LocView] {
        &self.rows
    }
}

impl Serialize for LocRows {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.rows.iter())
    }
}

/// Two-counter gate for item-bearing interface families.
#[doc(hidden)]
#[derive(Default, Clone, Copy)]
pub struct InvIfaceGate {
    pub iface: u64,
    pub inv: u64,
}

/// Bank modal identity tracked across rebuilds.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct BankInvSession {
    pub main_com_id: i32,
    pub main_opened_at: u64,
}

/// Cache key for a projected loc model variant.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProjectionModelKey {
    pub id: i32,
    pub rank: i32,
    pub info: i32,
    pub heights: [i32; 4],
}

/// Render-model bounds cached per projected loc model variant.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct ProjectionModelExtent {
    pub min_y: i32,
    pub max_y: i32,
    pub radius: i32,
}

/// Definition-derived projection cache stored per snapshot.
#[doc(hidden)]
#[derive(Default)]
pub struct ProjectionDefCache {
    pub base: Option<(usize, i32, i32)>,
    pub names: HashMap<i32, Option<Arc<str>>>,
    pub models: HashMap<ProjectionModelKey, Option<ProjectionModelExtent>>,
}

/// Initial loc model stamp for an empty snapshot.
#[doc(hidden)]
pub const fn empty_loc_model_stamp() -> u64 {
    0
}
