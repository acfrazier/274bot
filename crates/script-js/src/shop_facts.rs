//! Posted shop object for the `content` payload, keyed by inventory alias.

use api::game_data::SelectedGameData;
use api::selected::FactError;
use api::shop_facts::ShopRecord;
use serde::ser::SerializeMap as _;
use serde::Serialize;

/// Posted shops object borrowed directly from the selected core, keyed by inventory alias.
///
/// Publication needs no NPC keeper join or prepared-family cache.
/// Serialization keeps the product's insertion order in every configuration.
/// Shops follow the generated order, and each record keeps its declared field
/// order. `serde_json::Map` cannot hold that order without the
/// `preserve_order` feature, so this type writes the object directly.
/// Default serializes an empty object when a host has no selected revision.
#[derive(Debug, Default)]
pub(crate) struct ContentShops<'a> {
    shops: &'a [ShopRecord],
}

impl Serialize for ContentShops<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.shops.len()))?;
        for shop in self.shops {
            map.serialize_entry(&shop.inv, shop)?;
        }
        map.end()
    }
}

/// `__rs2b0t_host.content.shops` object keyed by inv, in generated order.
pub(crate) fn content_json_value(data: &SelectedGameData) -> Result<ContentShops<'_>, FactError> {
    Ok(ContentShops {
        shops: data.shop_records()?,
    })
}
