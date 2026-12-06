use std::fmt;
use std::mem::size_of;
use std::sync::Arc;

use crate::map_cache::ReadyCatalogue;
use api::snapshot::WorldTile;
use client::dash3d::CollisionFlag;
use nav_planner::contract::PackId;
use nav_planner::map::formats::{ClientPois, Coverage, ServicePois, MAX_POIS};
use nav_planner::map::identity::{CatalogueIdentity, Digest};
use nav_planner::map::poi::{
    CapabilityEvidence, Eligibility, EntityKind, PoiKind, PoiRecord, SourceSpace,
};
use nav_planner::map::{MapError, Text};
use nav_planner::tile::Tile;
use nav_planner::transport::{EdgeFacts, EdgeFactsRef, TransportKind};
use nav_planner::world::NavWorld;

mod display;
mod entry;
mod index;
mod search;

pub use display::{display_name_into, DisplayName};
pub use entry::Entry;
pub use search::Search;

use index::transport_name;
use search::{normalize, normalize_into};

pub const BANK_API_NOTE: &str = "Map-discovered bank. Frozen bank API roster is separate: nearestBank may omit map discoveries, including Canifis. Walking here does not change that roster or prove banking eligibility.";
// The shipped 0.2.9 world measured 3,406 entries and 358,291 index bytes.
// These limits leave 12,978 entries and 690,285 index bytes of headroom.
const MAX_ENTRIES: usize = 16384;
const INDEX_BUDGET: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceStatus {
    Available,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meaning {
    /// A physical entity, never the stand tile itself.
    Access,
    Annotation,
    PlaceLabel,
    Transport,
    TeleportLanding,
}

#[derive(Clone, Copy)]
enum Origin {
    Records {
        client: Option<u16>,
        service: Option<u16>,
    },
    /// Range in the compact sorted edge-index array, not cloned transport data.
    Edges {
        start: u32,
        count: u32,
        teleport: bool,
    },
}
#[derive(Clone, Copy)]
enum NameRef {
    Source,
    Entry(u32),
    Spell(u32),
}
struct Indexed {
    origin: Origin,
    name: NameRef,
    target: Option<Tile>,
    search: Box<str>,
}

enum ClientInput {
    Fixture(Arc<ClientPois>),
    Ready(Arc<ReadyCatalogue>),
}
impl std::ops::Deref for ClientInput {
    type Target = ClientPois;
    fn deref(&self) -> &ClientPois {
        match self {
            Self::Fixture(pois) => pois,
            Self::Ready(ready) => ready.pois(),
        }
    }
}

/// One shared instance per open map, holding Arcs to inputs and tiny reference
/// indices. Closing the surface drops it; no process-static or slot-owned copy.
pub struct Catalogue {
    world: Arc<NavWorld>,
    identity: CatalogueIdentity,
    nav: PackId,
    key: Digest,
    client: Option<ClientInput>,
    services: Option<Arc<ServicePois>>,
    game_data: Option<Arc<api::game_data::SelectedGameData>>,
    entries: Vec<Indexed>,
    edges: Vec<u32>,
    /// Entry indices of the place labels, in shown-name order ([`Self::towns`]).
    towns: Vec<u32>,
}
impl Catalogue {
    pub fn new(
        world: Arc<NavWorld>,
        identity: CatalogueIdentity,
        client: Option<Arc<ClientPois>>,
        services: Option<Arc<ServicePois>>,
    ) -> Result<Self, MapError> {
        Self::build(world, identity, client.map(ClientInput::Fixture), services)
    }

    /// Retain D's ready owner rather than cloning its decoded POI payload.
    pub fn from_ready(
        world: Arc<NavWorld>,
        identity: CatalogueIdentity,
        client: Option<Arc<ReadyCatalogue>>,
        services: Option<Arc<ServicePois>>,
    ) -> Result<Self, MapError> {
        Self::build(world, identity, client.map(ClientInput::Ready), services)
    }

    fn build(
        world: Arc<NavWorld>,
        identity: CatalogueIdentity,
        client: Option<ClientInput>,
        services: Option<Arc<ServicePois>>,
    ) -> Result<Self, MapError> {
        let catalogue_key = identity.key()?;
        validate_inputs(client.as_ref(), services.as_deref())?;
        let count = edge_budget(&world)?;
        let nav = nav_planner::producer::identity(&world)
            .map_err(|_| MapError::Invalid("navigation world ownership"))?
            .pack();
        // Availability remains a runtime generation. World ownership is the
        // separate PackId, not a file digest.
        let mut generation = [0u8; 34];
        generation[..32].copy_from_slice(&catalogue_key.0 .0);
        generation[32] = u8::from(client.is_some());
        generation[33] = u8::from(services.is_some());
        let mut result = Self {
            world,
            identity,
            nav,
            key: Digest::of(&generation),
            client,
            services,
            game_data: None,
            entries: Vec::new(),
            edges: Vec::with_capacity(count),
            towns: Vec::new(),
        };
        result.index_records()?;
        result.index_edges(false)?;
        result.index_edges(true)?;
        result.index_towns();
        result.shrink_indices();
        if result.index_bytes() > INDEX_BUDGET {
            return Err(MapError::Limit("map search/index bytes"));
        }
        Ok(result)
    }

    fn shrink_indices(&mut self) {
        self.entries.shrink_to_fit();
        self.edges.shrink_to_fit();
        self.towns.shrink_to_fit();
    }

    /// Optional display names from the already bound selected game facts. No
    /// spell/item name or destination roster is invented when these are absent.
    pub fn with_game_data(
        mut self,
        data: Arc<api::game_data::SelectedGameData>,
    ) -> Result<Self, MapError> {
        for indexed in &mut self.entries {
            let Origin::Edges {
                start,
                count,
                teleport: true,
            } = indexed.origin
            else {
                continue;
            };
            let edges = &self.edges[start as usize..(start + count) as usize];
            if let Some((i, spell)) = data.teleports().iter().enumerate().find(|(_, spell)| {
                let to = WorldTile {
                    x: spell.x,
                    z: spell.z,
                    level: spell.plane,
                };
                edges_reach(&self.world, edges, to)
            }) {
                indexed.name = NameRef::Spell(i as u32);
                let mut search = normalize(&spell.name);
                search.push(' ');
                search.push_str(&indexed.search);
                indexed.search = search.into_boxed_str();
            }
        }
        self.game_data = Some(data);
        let mut generation = [0u8; 33];
        generation[..32].copy_from_slice(&self.key.0);
        generation[32] = 1;
        self.key = Digest::of(&generation);
        if self.index_bytes() > INDEX_BUDGET {
            return Err(MapError::Limit("map search/index bytes"));
        }
        Ok(self)
    }
    pub fn key(&self) -> Digest {
        self.key
    }
    pub fn nav_pack_id(&self) -> PackId {
        self.nav
    }
    pub fn identity(&self) -> CatalogueIdentity {
        self.identity
    }
    pub fn world(&self) -> &Arc<NavWorld> {
        &self.world
    }
    pub fn client_status(&self) -> SourceStatus {
        if self.client.is_some() {
            SourceStatus::Available
        } else {
            SourceStatus::Unavailable
        }
    }
    pub fn service_status(&self) -> SourceStatus {
        if self.services.is_some() {
            SourceStatus::Available
        } else {
            SourceStatus::Unavailable
        }
    }
    pub fn client_coverage(&self) -> Option<&Coverage> {
        self.client.as_ref().map(|p| &p.coverage)
    }
    pub fn service_coverage(&self) -> Option<&Coverage> {
        self.services.as_ref().map(|p| &p.coverage)
    }
    pub fn coverage_messages(&self) -> impl Iterator<Item = &'static str> {
        [
            self.client
                .is_none()
                .then_some("Client POIs unavailable / finish profile cache preparation"),
            self.services
                .is_none()
                .then_some("Tellers and place labels unavailable without navpois"),
        ]
        .into_iter()
        .flatten()
    }
    pub fn entries(&self) -> impl ExactSizeIterator<Item = Entry<'_>> {
        (0..self.entries.len()).map(|index| Entry {
            catalogue: self,
            index,
        })
    }
    pub fn entry(&self, index: usize) -> Option<Entry<'_>> {
        self.entries.get(index).map(|_| Entry {
            catalogue: self,
            index,
        })
    }
    /// The WalkTo town list: every place label of this catalogue
    /// ([`PoiKind::Label`], the selected content's `maps/labels.txt` baked
    /// into navpois), ordered by shown name. There is no fixed roster:
    /// without navpois the list is empty. A label is a view hint; selecting
    /// one arms Walk only when its own anchor is walkable.
    pub fn towns(&self) -> impl ExactSizeIterator<Item = Entry<'_>> {
        self.towns.iter().map(|&index| Entry {
            catalogue: self,
            index: index as usize,
        })
    }
    /// Exact owned index/search payload, excluding shared input documents/world.
    pub fn index_bytes(&self) -> usize {
        self.entries.capacity() * size_of::<Indexed>()
            + self.edges.capacity() * size_of::<u32>()
            + self.towns.capacity() * size_of::<u32>()
            + self.entries.iter().map(|e| e.search.len()).sum::<usize>()
    }
    fn records(&self, origin: Origin) -> [Option<&PoiRecord>; 2] {
        match origin {
            Origin::Records { client, service } => [
                client.map(|i| {
                    &self
                        .client
                        .as_ref()
                        .expect("client document is present for Records origins")
                        .records
                        .as_slice()[i as usize]
                }),
                service.map(|i| {
                    &self
                        .services
                        .as_ref()
                        .expect("services document is present for Records origins")
                        .records
                        .as_slice()[i as usize]
                }),
            ],
            _ => [None, None],
        }
    }
}

pub(super) fn tile(t: WorldTile) -> Tile {
    Tile {
        x: t.x,
        z: t.z,
        level: t.level,
    }
}
pub(super) fn world_tile(t: Tile) -> WorldTile {
    WorldTile {
        x: t.x,
        z: t.z,
        level: t.level,
    }
}
fn anchor_tile(r: &PoiRecord) -> Tile {
    Tile {
        x: r.display.x.floor() as i32,
        z: r.display.z.floor() as i32,
        level: i32::from(r.effective_plane),
    }
}
pub(super) fn safe_standable(world: &NavWorld, t: WorldTile) -> bool {
    // WorldCollision's old APIs subtract i32 coordinates; bound externally
    // supplied map clicks before entering them, including i32::MIN/MAX.
    let dx = i64::from(t.x) - i64::from(world.collision.origin.x);
    let dz = i64::from(t.z) - i64::from(world.collision.origin.z);
    if !(0..4).contains(&t.level)
        || dx < 0
        || dz < 0
        || dx >= world.collision.width as i64
        || dz >= world.collision.height as i64
    {
        return false;
    }
    let index = t.level as usize * world.collision.width * world.collision.height
        + dz as usize * world.collision.width
        + dx as usize;
    index < world.collision.walk.len()
        && index / 64 < world.collision.blocked.len()
        && world.collision.standable(t)
}
fn adjacent_stand(world: &NavWorld, r: &PoiRecord) -> Option<Tile> {
    let x = i64::from(r.key.x);
    let z = i64::from(r.key.z);
    let east = x + i64::from(r.footprint.width);
    let north = z + i64::from(r.footprint.length);
    let candidates = (z..north)
        .flat_map(|z| {
            [
                (x - 1, z, CollisionFlag::W_E as u32),
                (east, z, CollisionFlag::W_W as u32),
            ]
        })
        .chain((x..east).flat_map(|x| {
            [
                (x, z - 1, CollisionFlag::W_N as u32),
                (x, north, CollisionFlag::W_S as u32),
            ]
        }));
    candidates
        .filter_map(|(x, z, face)| {
            let t = Tile {
                x: i32::try_from(x).ok()?,
                z: i32::try_from(z).ok()?,
                level: i32::from(r.effective_plane),
            };
            (safe_standable(world, world_tile(t))
                && world.collision.walkable_word(t.x, t.z, t.level) & face == 0)
                .then_some(t)
        })
        .min_by_key(|t| {
            let dx = (i64::from(t.x) - i64::from(r.key.x)).abs();
            let dz = (i64::from(t.z) - i64::from(r.key.z)).abs();
            (dx.max(dz), dx + dz, t.x, t.z)
        })
}

const _: () = assert!(MAX_POIS <= u16::MAX as usize);

/// Validate the client and service documents a catalogue is built from.
fn validate_inputs(
    client: Option<&ClientInput>,
    services: Option<&ServicePois>,
) -> Result<(), MapError> {
    if let Some(client) = client {
        client.validate()?;
    }
    if let Some(services) = services {
        services.validate()?;
    }
    Ok(())
}

/// The edge count of the walk and teleport overlays, which must fit the index budget.
fn edge_budget(world: &NavWorld) -> Result<usize, MapError> {
    let count = world
        .graph
        .edge_count()
        .checked_add(world.graph.teleport_count())
        .ok_or(MapError::Limit("nav overlay count"))?;
    if count
        .checked_mul(size_of::<u32>())
        .is_none_or(|bytes| bytes > INDEX_BUDGET)
    {
        return Err(MapError::Limit("map search/index bytes"));
    }
    Ok(count)
}

/// Whether one of the walk edges `edges` is a teleport that lands on `to`.
fn edges_reach(world: &NavWorld, edges: &[u32], to: WorldTile) -> bool {
    edges.iter().any(|&j| {
        let edge = world
            .graph
            .teleport(j as usize)
            .expect("teleport index in range");
        edge.loc_id() == 0 && edge.to() == to
    })
}
