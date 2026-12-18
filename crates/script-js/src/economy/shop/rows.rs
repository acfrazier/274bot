use crate::economy::scene::Pages;
use crate::economy::{with_scene, Host};
use crate::scene::observed::ItemRow;
use script::native_shop::transfer::named;
pub(super) use script::native_shop::transfer::Row;
pub use script::native_shop::transfer::{plan, MAX_PACKETS_PER_TICK};
use serde_json::Value;

/// The container a transfer reads its row from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Container {
    /// The shop's stock (Buy).
    Stock,
    /// The shop's view of our pack (Sell): our Sell identity.
    Player,
}

fn rows(pages: &dyn Pages, container: Container) -> &[ItemRow] {
    match container {
        Container::Stock => pages.shop_stock(),
        Container::Player => pages.shop_player(),
    }
    .unwrap_or_default()
}
pub(super) fn find_row(host: &dyn Host, container: Container, name: &str) -> Option<Row> {
    with_scene(host, |scene| {
        named(rows(scene.since_login(), container), name)
            .next()
            .map(Row::of)
    })
}
pub(super) fn row_count(host: &dyn Host, container: Container, name: &str) -> Option<i32> {
    with_scene(host, |scene| {
        named(rows(scene.since_login(), container), name)
            .next()
            .map(script::bank::ops::BankRow::count)
    })
}
pub(super) fn candidates(host: &dyn Host, container: Container, name: &str) -> Vec<Row> {
    with_scene(host, |scene| {
        named(rows(scene.since_login(), container), name)
            .map(Row::of)
            .collect()
    })
}
pub(super) fn held(host: &dyn Host, name: &str) -> i32 {
    with_scene(host, |scene| {
        named(scene.since_login().pack().unwrap_or_default(), name)
            .map(script::bank::ops::BankRow::count)
            .sum()
    })
}
/// A positive whole count; a JS number beyond int32 reaches Rust as a float.
pub(super) fn requested(qty: &Value) -> Option<i32> {
    crate::economy::js::whole(qty)
        .filter(|qty| *qty >= 1)
        .map(|qty| qty as i32)
}
