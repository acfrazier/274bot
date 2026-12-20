//! The loc rows a snapshot publishes, shared by every snapshot of one client.
use super::super::super::loc_cache;
use super::super::*;
use super::{api_layer, loc_view, LocViewRequest, LocWord, SceneSquare};
use std::sync::Arc;

fn current_key(client: &Client) -> LocRowsKey {
    LocRowsKey {
        region: client.region_build_generation(),
        locs: client.loc_generation(),
        level: client.minusedlevel,
        base: (client.map_build_base_x, client.map_build_base_z),
        varp: if client.revision() == client::io::ClientRevision::R377 {
            client.gens.varp
        } else {
            0
        },
        world: client.world().is_some(),
    }
}

fn shared_rows(client: &Client, key: LocRowsKey) -> Option<Arc<LocRows>> {
    client
        .derived
        .get::<LocRows>()
        .filter(|rows| rows.key == Some(key))
}

fn build_rows(client: &Client, key: LocRowsKey) -> Box<[LocView]> {
    let mut count = 0;
    client.for_each_loc_on_level(key.level, |_, _, _, _| count += 1);
    let mut rows = Vec::with_capacity(count);
    client.for_each_loc_on_level(key.level, |sx, sz, layer, word| {
        let request = LocViewRequest {
            word: LocWord {
                typecode: word.typecode,
                info: i32::from(word.info),
            },
            layer: api_layer(layer),
            base: key.base,
            level: key.level,
            square: SceneSquare { sx, sz },
            client,
        };
        rows.push(loc_view(request, None));
    });
    rows.into_boxed_slice()
}

impl Snap<'_> {
    /// Publish the loc rows of the client's current scene state. Every
    /// snapshot of one client shares one exact-size row list: the first to
    /// see a state builds it and leaves it on the client's derived slot.
    pub(in crate::snapshot) fn publish_loc_rows(&mut self, client: &Client) {
        let key = current_key(client);
        if self.loc.key == Some(key) {
            return;
        }
        if let Some(rows) = shared_rows(client, key) {
            self.loc = rows;
            return;
        }
        if let Some(global) = loc_cache::global_key(client, key) {
            if let Some(rows) = loc_cache::lookup(&global) {
                client.derived.set(rows.clone());
                self.loc = rows;
                return;
            }
            let rows = Arc::new(LocRows {
                key: Some(key),
                rows: build_rows(client, key),
            });
            loc_cache::insert(global, rows.clone());
            client.derived.set(rows.clone());
            self.loc = rows;
            return;
        }
        let rows = Arc::new(LocRows {
            key: Some(key),
            rows: build_rows(client, key),
        });
        client.derived.set(rows.clone());
        self.loc = rows;
    }
}
