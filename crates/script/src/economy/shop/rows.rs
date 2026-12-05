//! The posted shop containers as `Shop` reads them: borrowed scans of the
//! stock, the shop player pack and the backpack, converting a row only
//! when a batch or a `pick` call needs it.

use crate::economy::scene::Pages;
use crate::economy::{with_scene, Host};
use crate::hunt::scene::ItemRef;
use serde_json::Value;
use std::ops::ControlFlow;

/// Frozen batch bound: at most this many user-event packets in one tick.
pub const MAX_PACKETS_PER_TICK: usize = 5;

/// The container a transfer reads its row from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Container {
    /// The shop's stock (Buy).
    Stock,
    /// The shop's view of our pack (Sell): our Sell identity.
    Player,
}

/// One posted container row a batch or a `pick` call sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub(super) name: String,
    pub(super) id: i32,
    pub(super) slot: i32,
    pub(super) component: i32,
    pub(super) count: i32,
}

impl Row {
    fn of(row: ItemRef<'_>) -> Self {
        Self {
            name: row.name_or_empty().to_string(),
            id: row.id,
            slot: row.slot_or_unset(),
            component: row.component_or_unset(),
            count: row.count,
        }
    }
}

fn scan(
    pages: &dyn Pages,
    container: Container,
    f: &mut dyn FnMut(ItemRef<'_>) -> ControlFlow<()>,
) {
    match container {
        Container::Stock => pages.for_each_shop_stock(f),
        Container::Player => pages.for_each_shop_player(f),
    }
}

fn named(row: ItemRef<'_>, name: &str) -> bool {
    row.name_or_empty().eq_ignore_ascii_case(name)
}

/// The first `container` row named `name` on `pages`, read by `read`.
fn first_in<T>(
    pages: &dyn Pages,
    container: Container,
    name: &str,
    read: &dyn Fn(ItemRef<'_>) -> T,
) -> Option<T> {
    let mut found = None;
    scan(pages, container, &mut |row| {
        if !named(row, name) {
            return ControlFlow::Continue(());
        }
        found = Some(read(row));
        ControlFlow::Break(())
    });
    found
}

fn count_of(row: ItemRef<'_>) -> i32 {
    row.count
}

/// The first `container` row named `name`.
pub(super) fn find_row(host: &dyn Host, container: Container, name: &str) -> Option<Row> {
    with_scene(host, |scene| {
        first_in(scene.since_login(), container, name, &Row::of)
    })
}

/// The count of the first `container` row named `name`.
pub(super) fn row_count(host: &dyn Host, container: Container, name: &str) -> Option<i32> {
    with_scene(host, |scene| {
        first_in(scene.since_login(), container, name, &count_of)
    })
}

/// Every `container` row named `name` on `pages`, in order.
fn all_in(pages: &dyn Pages, container: Container, name: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    scan(pages, container, &mut |row| {
        if named(row, name) {
            rows.push(Row::of(row));
        }
        ControlFlow::Continue(())
    });
    rows
}

/// Every `container` row named `name`, in order.
pub(super) fn candidates(host: &dyn Host, container: Container, name: &str) -> Vec<Row> {
    with_scene(host, |scene| all_in(scene.since_login(), container, name))
}

/// The pack count held of `name` on `pages`.
fn held_in(pages: &dyn Pages, name: &str) -> i32 {
    let mut total = 0;
    pages.for_each_inv(&mut |row| {
        if named(row, name) {
            total += row.count;
        }
        ControlFlow::Continue(())
    });
    total
}

/// The pack count held of `name`: the batch settlement reads it.
pub(super) fn held(host: &dyn Host, name: &str) -> i32 {
    with_scene(host, |scene| held_in(scene.since_login(), name))
}

/// A positive whole count; a JS number beyond int32 reaches Rust as a float.
pub(super) fn requested(qty: &Value) -> Option<i32> {
    crate::economy::js::whole(qty)
        .filter(|qty| *qty >= 1)
        .map(|qty| qty as i32)
}

/// The frozen 10/5/1 decomposition, capped at one tick's packet bound.
pub fn plan(remaining: i32) -> Vec<i32> {
    let mut chunks = Vec::new();
    let mut left = remaining;
    for size in [10, 5, 1] {
        let repeat = size != 5;
        while left >= size && chunks.len() < MAX_PACKETS_PER_TICK {
            chunks.push(size);
            left -= size;
            if !repeat {
                break;
            }
        }
    }
    chunks
}
