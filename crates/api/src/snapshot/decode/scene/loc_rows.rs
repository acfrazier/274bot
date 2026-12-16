//! The loc rows a snapshot publishes, shared by every snapshot of one client.
use super::super::local_world_tile;
use super::super::*;
use super::{api_layer, loc_view, LocViewRequest, LocWord, SceneSquare};
use std::sync::Arc;

/// The loc rows one client state publishes, shared by every snapshot of
/// that client. `key` is `None` for offline seeded rows.
#[derive(Clone)]
pub(in crate::snapshot) struct LocRows {
    key: Option<LocRowsKey>,
    rows: Box<[LocView]>,
}

/// Everything a client's loc rows depend on.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LocRowsKey {
    region: u64,
    locs: u64,
    level: i32,
    base: (i32, i32),
    /// Revision 377 resolves loc names through varps.
    varp: u64,
    /// The origin the row distances are measured from.
    origin: Option<(i32, i32)>,
    /// Rows read from a resident 3D world rather than the region.
    world: bool,
}

impl LocRows {
    /// The shared empty list every snapshot starts with.
    pub(in crate::snapshot) fn empty() -> Arc<LocRows> {
        static EMPTY: std::sync::LazyLock<Arc<LocRows>> = std::sync::LazyLock::new(|| {
            Arc::new(LocRows {
                key: None,
                rows: Box::new([]),
            })
        });
        EMPTY.clone()
    }

    /// Offline fixture rows.
    pub(in crate::snapshot) fn seeded(rows: Vec<LocView>) -> Arc<LocRows> {
        Arc::new(LocRows {
            key: None,
            rows: rows.into_boxed_slice(),
        })
    }

    pub(in crate::snapshot) fn rows(&self) -> &[LocView] {
        &self.rows
    }
}

impl Serialize for LocRows {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.rows.iter())
    }
}

/// The key of the rows `client` publishes now.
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
        origin: local_world_tile(client),
        world: client.world().is_some(),
    }
}

/// The rows another snapshot of `client` already published for `key`.
fn shared_rows(client: &Client, key: LocRowsKey) -> Option<Arc<LocRows>> {
    client
        .derived
        .get::<LocRows>()
        .filter(|rows| rows.key == Some(key))
}

/// Build the rows of `key` from the client's scene, in sweep order.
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
            local_tile: key.origin,
            client,
        };
        rows.push(loc_view(request, None));
    });
    rows.into_boxed_slice()
}

impl GameSnapshot {
    /// Publish the loc rows of the client's current scene state. Every
    /// snapshot of one client shares one exact-size row list: the first to
    /// see a state builds it and leaves it on the client's derived slot.
    pub(super) fn publish_loc_rows(&mut self, client: &Client) {
        let key = current_key(client);
        if self.loc.key == Some(key) {
            return;
        }
        if let Some(rows) = shared_rows(client, key) {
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

    /// Re-measure loc distances from a new local origin. Snapshots of one
    /// client share the re-measured rows the same way they share a build.
    pub(in crate::snapshot) fn refresh_loc_distances(
        &mut self,
        client: &Client,
        origin: (i32, i32),
    ) {
        if self.loc.rows.is_empty() {
            return;
        }
        let (lx, lz) = origin;
        let Some(key) = self.loc.key.map(|key| LocRowsKey {
            origin: Some(origin),
            ..key
        }) else {
            for loc in Arc::make_mut(&mut self.loc).rows.iter_mut() {
                loc.distance = loc
                    .tile
                    .chebyshev_xz(WorldTile::new(lx, lz, loc.tile.level));
            }
            return;
        };
        if self.loc.key == Some(key) {
            return;
        }
        if let Some(rows) = shared_rows(client, key) {
            self.loc = rows;
            return;
        }
        let mut rows = self.loc.rows.clone();
        for loc in rows.iter_mut() {
            loc.distance = loc
                .tile
                .chebyshev_xz(WorldTile::new(lx, lz, loc.tile.level));
        }
        let rows = Arc::new(LocRows {
            key: Some(key),
            rows,
        });
        client.derived.set(rows.clone());
        self.loc = rows;
    }
}
