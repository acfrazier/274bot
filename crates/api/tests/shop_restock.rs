//! Restock facts joined from the generated `shop_stock` family: the Ardougne
//! baker's bread row (`ardougne_east.inv`, `stock1=bread,10,100`), a shop inv
//! without `restock=yes` (Monkey Madness, `mm_food_shop`) and the refusals.
use api::game_data::for_revision;
use api::selected::ClientRevision;
use api::shop_facts::{restock_for, RestockFact, RestockRefusal};
use api::test_support::local_asset_path;

#[test]
fn restock_facts_follow_the_shop_inv_rows() {
    if local_asset_path(
        "",
        concat!(env!("CARGO_MANIFEST_DIR"), "/data/game-data/289.json"),
        "revision 289 game data for shop restock test",
    )
    .is_none()
        || !api::test_support::embedded_game_data_available()
    {
        return;
    }
    let data = for_revision(ClientRevision::R289).expect("selected game data");
    let id = |alias: &str| data.item_by_alias(alias).expect(alias).id;

    // One bread per 100 ticks at the baker (stock1=bread,10,100).
    assert_eq!(
        restock_for(&data, "baker_merchant", id("bread")),
        RestockFact::Every { ticks: 100 }
    );
    // Slower rows keep their own rate (stock2=cake,3,800).
    assert_eq!(
        restock_for(&data, "baker_merchant", id("cake")),
        RestockFact::Every { ticks: 800 }
    );
    // An inv without restock=yes never restocks, whatever its rows say.
    assert_eq!(
        restock_for(&data, "mm_solihib", id("banana")),
        RestockFact::Never(RestockRefusal::InvDoesNotRestock {
            inv: "mm_food_shop".into()
        })
    );
    // An item the baker does not list is not a stock row.
    assert_eq!(
        restock_for(&data, "baker_merchant", id("logs")),
        RestockFact::Never(RestockRefusal::ItemNotStocked {
            inv: "bakery".into(),
            obj: "logs".into()
        })
    );
    // A config that owns no shop.
    assert_eq!(
        restock_for(&data, "hans", id("bread")),
        RestockFact::Never(RestockRefusal::UnknownKeeper)
    );
    assert_eq!(
        restock_for(&data, "baker_merchant", -1),
        RestockFact::Never(RestockRefusal::UnknownItem { id: -1 })
    );
}
