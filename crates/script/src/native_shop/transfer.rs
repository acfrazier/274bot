//! Named shop transfers count pack deltas, not queued button presses.
use super::buy_chunk;
use crate::bank::ops::BankRow;

/// Frozen batch bound: at most this many user-event packets in one tick.
pub const MAX_PACKETS_PER_TICK: usize = 5;

/// Frozen `src/bot/api/shop/Shop.ts:151-176,203-205`: sale attempts stop
/// after 40 clicks even if the shop keeps accepting stock.
const SELL_ALL_CLICKS: usize = 40;

#[derive(Default)]
pub struct Batch {
    chunks: [i32; MAX_PACKETS_PER_TICK],
    len: usize,
}

impl Batch {
    pub fn chunks(&self) -> &[i32] {
        &self.chunks[..self.len]
    }
}

pub fn plan(mut remaining: i32) -> Batch {
    let mut batch = Batch::default();
    while remaining > 0 && batch.len < MAX_PACKETS_PER_TICK {
        let chunk = buy_chunk(f64::from(remaining), remaining);
        batch.chunks[batch.len] = chunk;
        batch.len += 1;
        remaining -= chunk;
    }
    batch
}

pub enum Observation {
    Outstanding,
    Ready,
}

#[derive(Default)]
pub struct Transfer {
    held: i32,
    moved: i32,
    clicks: usize,
    last_tick: Option<u64>,
    restock: Option<u64>,
}

impl Transfer {
    pub fn with_restock(max_ticks: Option<f64>) -> Self {
        Self {
            restock: max_ticks.map(|n| n.floor().max(0.0) as u64),
            ..Self::default()
        }
    }
    pub fn can_restock(&self) -> bool {
        self.restock.is_some()
    }
    pub fn restock_deadline(&mut self, tick: Option<u64>) -> Option<u64> {
        let wait = self.restock.take().filter(|n| *n > 0)?;
        Some(tick?.saturating_add(wait))
    }
    pub fn moved(&self) -> i32 {
        self.moved
    }
    pub fn baseline(&mut self, held: i32) {
        self.held = held;
    }
    pub fn spent(&self, tick: u64) -> bool {
        self.last_tick == Some(tick)
    }
    pub fn dispatch(&mut self, tick: u64, requested: i32, sell_all: bool) -> Option<Batch> {
        let batch = if sell_all {
            if self.clicks >= SELL_ALL_CLICKS {
                return None;
            }
            self.clicks += 1;
            plan(10)
        } else {
            plan(requested - self.moved)
        };
        if batch.len == 0 {
            return None;
        }
        self.last_tick = Some(tick);
        Some(batch)
    }
    /// An outstanding batch keeps its original baseline until a positive delta arrives.
    pub fn observe(&mut self, held: i32, buying: bool, phase: Observation) -> bool {
        let delta = if buying {
            held - self.held
        } else {
            self.held - held
        };
        if delta > 0 || matches!(phase, Observation::Ready) {
            self.held = held;
        }
        self.moved = self.moved.saturating_add(delta.max(0));
        delta > 0
    }
}

/// One posted container row a batch or a `pick` call sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub id: i32,
    pub slot: i32,
    pub component: i32,
    pub count: i32,
}

impl Row {
    pub fn of(row: &impl BankRow) -> Self {
        Self {
            name: row.name().unwrap_or_default().to_string(),
            id: row.id(),
            slot: row.slot().unwrap_or(-1),
            component: row.component_id().unwrap_or(-1),
            count: row.count(),
        }
    }
}

pub fn named<'a, R: BankRow>(rows: &'a [R], name: &'a str) -> impl Iterator<Item = &'a R> {
    rows.iter()
        .filter(move |row| row.name().unwrap_or_default().eq_ignore_ascii_case(name))
}
