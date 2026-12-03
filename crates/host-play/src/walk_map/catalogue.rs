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
        if let Some(client) = &client {
            client.validate()?;
        }
        if let Some(services) = &services {
            services.validate()?;
        }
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
        result.entries.shrink_to_fit();
        result.edges.shrink_to_fit();
        result.towns.shrink_to_fit();
        if result.index_bytes() > INDEX_BUDGET {
            return Err(MapError::Limit("map search/index bytes"));
        }
        Ok(result)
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
                edges.iter().any(|&j| {
                    let edge = self
                        .world
                        .graph
                        .teleport(j as usize)
                        .expect("teleport index in range");
                    edge.loc_id() == 0
                        && edge.to()
                            == WorldTile {
                                x: spell.x,
                                z: spell.z,
                                level: spell.plane,
                            }
                })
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
    /// Collect the place labels once per build. The normalized search text
    /// is the shown name in lower case, so the sort compares it directly.
    fn index_towns(&mut self) {
        let mut towns: Vec<u32> = (0..self.entries.len())
            .filter(|&index| {
                self.entry(index)
                    .is_some_and(|entry| matches!(entry.kind(), PoiKind::Label { .. }))
            })
            .map(|index| index as u32)
            .collect();
        towns.sort_unstable_by(|&a, &b| {
            self.entries[a as usize]
                .search
                .cmp(&self.entries[b as usize].search)
                .then(a.cmp(&b))
        });
        self.towns = towns;
    }
    fn index_records(&mut self) -> Result<(), MapError> {
        // At most 8192 small references, never all world LOC placements.
        let clients = self
            .client
            .as_ref()
            .map_or(&[][..], |p| p.records.as_slice());
        let services = self
            .services
            .as_ref()
            .map_or(&[][..], |p| p.records.as_slice());
        let mut rows: Vec<(bool, u16)> = (0..clients.len())
            .map(|i| (false, i as u16))
            .chain((0..services.len()).map(|i| (true, i as u16)))
            .collect();
        let record = |(service, i): (bool, u16)| {
            if service {
                &services[i as usize]
            } else {
                &clients[i as usize]
            }
        };
        rows.sort_unstable_by_key(|&i| placement(record(i)));
        let mut i = 0;
        while i < rows.len() {
            let first = record(rows[i]);
            let mut client = None;
            let mut service = None;
            let mut end = i;
            while end < rows.len() && placement(record(rows[end])) == placement(first) {
                let other = record(rows[end]);
                if first.footprint != other.footprint || first.key.source != other.key.source {
                    return Err(MapError::Invalid("conflicting placement provenance"));
                }
                let (is_service, index) = rows[end];
                let slot = if is_service {
                    &mut service
                } else {
                    &mut client
                };
                if slot.replace(index).is_some() {
                    return Err(MapError::Duplicate("normalized placement"));
                }
                end += 1;
            }
            let origin = Origin::Records { client, service };
            let target = if matches!(first.key.entity, EntityKind::Loc | EntityKind::Npc) {
                let supplied = self
                    .records(origin)
                    .into_iter()
                    .flatten()
                    .find_map(|r| r.walk_target);
                match supplied {
                    Some(t) if safe_standable(&self.world, t.tile.into()) => {
                        Some(tile(t.tile.into()))
                    }
                    Some(_) => return Err(MapError::Invalid("unwalkable POI stand")),
                    None => adjacent_stand(&self.world, first),
                }
            } else {
                let anchor = anchor_tile(first);
                safe_standable(&self.world, world_tile(anchor)).then_some(anchor)
            };
            let mut search = String::new();
            for r in self.records(origin).into_iter().flatten() {
                normalize_into(&mut search, r.name.as_str());
            }
            self.entries.push(Indexed {
                origin,
                name: NameRef::Source,
                target,
                search: search.into_boxed_str(),
            });
            i = end;
        }
        Ok(())
    }
    fn index_edges(&mut self, teleport: bool) -> Result<(), MapError> {
        let graph = &self.world.graph;
        let source = |index: usize| {
            if teleport {
                graph.teleport(index)
            } else {
                graph.edge(index)
            }
        };
        let source_len = if teleport {
            graph.teleport_count()
        } else {
            graph.edge_count()
        };
        let begin = self.edges.len();
        self.edges.extend(
            (0..source_len)
                .filter(|&i| {
                    source(i).is_some_and(|edge| edge.kind() != TransportKind::EssenceExit)
                })
                .map(|i| i as u32),
        );
        self.edges[begin..].sort_unstable_by_key(|&i| {
            edge_key(source(i as usize).expect("edge index in range"), teleport)
        });
        let mut at = begin;
        while at < self.edges.len() {
            let edge = source(self.edges[at] as usize).expect("edge index in range");
            let mut end = at + 1;
            while end < self.edges.len()
                && edge_key(
                    source(self.edges[end] as usize).expect("edge index in range"),
                    teleport,
                ) == edge_key(edge, teleport)
            {
                end += 1;
            }
            if self.entries.len() == MAX_ENTRIES {
                return Err(MapError::Limit("merged POI count"));
            }
            let anchor = if teleport { edge.to() } else { edge.at() };
            let label = transport_name(edge.kind());
            // Cache/service names are matched by actual definition+placement,
            // not a town-radius join. Unknown nav labels remain honest kinds/IDs.
            let matched = self.entries.iter().position(|e| {
                self.records(e.origin).into_iter().flatten().any(|r| {
                    r.key.id as i64 == i64::from(edge.loc_id())
                        && r.key.x == anchor.x
                        && r.key.z == anchor.z
                        && i32::from(r.effective_plane) == anchor.level
                })
            });
            let name = matched
                .and_then(|i| self.entry(i))
                .map_or(label, |e| e.name());
            let search = normalize(&format!(
                "{name} {label} {} {} {} {}",
                edge.loc_id(),
                anchor.x,
                anchor.z,
                anchor.level
            ))
            .into_boxed_str();
            self.entries.push(Indexed {
                name: matched.map_or(NameRef::Source, |i| NameRef::Entry(i as u32)),
                origin: Origin::Edges {
                    start: at as u32,
                    count: (end - at) as u32,
                    teleport,
                },
                target: safe_standable(&self.world, anchor).then_some(tile(anchor)),
                search,
            });
            at = end;
        }
        Ok(())
    }
}

/// Borrowed view; evidence, bank corroboration and requirements are not copied.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    catalogue: &'a Catalogue,
    index: usize,
}
impl<'a> Entry<'a> {
    pub fn index(self) -> usize {
        self.index
    }
    pub fn records(self) -> impl Iterator<Item = &'a PoiRecord> {
        self.catalogue
            .records(self.data().origin)
            .into_iter()
            .flatten()
    }
    pub fn name(self) -> &'a str {
        match self.data().name {
            NameRef::Entry(i) => {
                return self
                    .catalogue
                    .entry(i as usize)
                    .expect("NameRef::Entry indexes a live catalogue entry")
                    .name()
            }
            NameRef::Spell(i) => {
                return &self
                    .catalogue
                    .game_data
                    .as_ref()
                    .expect("teleport names require loaded game data")
                    .teleports()[i as usize]
                    .name
            }
            NameRef::Source => {}
        }
        self.records()
            .last()
            .map(|r| r.name.as_str())
            .unwrap_or_else(|| {
                transport_name(
                    self.transports()
                        .next()
                        .expect("Edges origins carry at least one transport")
                        .kind(),
                )
            })
    }
    /// Stored names keep `/` as a world-map line break. Lists and canvas
    /// labels show a space instead; search still splits on `/`.
    pub fn display_name(self) -> DisplayName<'a> {
        DisplayName::new(self.name())
    }
    pub fn kind(self) -> PoiKind {
        self.records().last().map(|r| r.kind).unwrap_or_else(|| {
            if self.meaning() == Meaning::TeleportLanding {
                PoiKind::Teleport
            } else {
                PoiKind::Transport
            }
        })
    }
    pub fn meaning(self) -> Meaning {
        match self.data().origin {
            Origin::Edges { teleport: true, .. } => Meaning::TeleportLanding,
            Origin::Edges { .. } => Meaning::Transport,
            _ => match self
                .records()
                .next()
                .expect("non-Edges origins carry at least one record")
                .key
                .entity
            {
                EntityKind::Label => Meaning::PlaceLabel,
                EntityKind::MapFunction => Meaning::Annotation,
                _ => Meaning::Access,
            },
        }
    }
    pub fn anchor(self) -> Tile {
        self.records().next().map(anchor_tile).unwrap_or_else(|| {
            let edge = self
                .transports()
                .next()
                .expect("Edges origins carry at least one transport");
            tile(if self.meaning() == Meaning::TeleportLanding {
                edge.to()
            } else {
                edge.at()
            })
        })
    }
    pub fn walk_target(self) -> Option<Tile> {
        self.data().target
    }
    pub fn eligibility(self) -> Eligibility {
        self.records()
            .flat_map(|r| r.evidence.as_slice())
            .filter_map(|e| match e {
                CapabilityEvidence::SourceService { eligibility, .. } => Some(*eligibility),
                _ => None,
            })
            .max_by_key(|e| match e {
                Eligibility::Unknown => 0,
                Eligibility::Conditional => 1,
                Eligibility::Restricted => 2,
            })
            .unwrap_or(Eligibility::Unknown)
    }
    /// A cardinal, collision-valid tile is not proof of a permitted interaction
    /// side. A v1 POI does not carry LocType.forceapproach. WalkTo only walks.
    pub fn approach_known(self) -> bool {
        self.records().any(|r| r.walk_target.is_some())
    }
    pub fn provenance(self) -> &'static str {
        match self.data().origin {
            Origin::Records {
                client: Some(_),
                service: Some(_),
            } => "Client cache + navpois",
            Origin::Records {
                client: Some(_), ..
            } => "Client cache",
            Origin::Records { .. } => "navpois",
            Origin::Edges { .. } => "Navigation pack",
        }
    }
    pub fn bank_note(self) -> Option<&'static str> {
        matches!(self.kind(), PoiKind::Bank).then_some(BANK_API_NOTE)
    }
    /// Legacy packed anchors are corroboration only. Compare their raw plane to
    /// the raw source LOC, not its normalized bridge plane. They never add rows.
    pub fn packed_banks(self) -> impl Iterator<Item = &'a nav_planner::pack::BankStand> {
        self.catalogue.world.banks().iter().filter(move |bank| {
            self.records().any(|r| {
                let raw = match r.key.source {
                    SourceSpace::ClientVisual { plane, .. }
                    | SourceSpace::ServerGame { plane }
                    | SourceSpace::Game { plane } => plane,
                };
                matches!(r.kind, PoiKind::Bank)
                    && bank.tile.x == r.key.x
                    && bank.tile.z == r.key.z
                    && bank.tile.level == i32::from(raw)
                    && matches!(
                        (&bank.access, r.key.entity),
                        (nav_planner::pack::BankAccess::Booth { .. }, EntityKind::Loc)
                            | (nav_planner::pack::BankAccess::Npc { .. }, EntityKind::Npc)
                    )
            })
        })
    }
    pub fn transports(self) -> impl Iterator<Item = EdgeFactsRef<'a>> {
        let (indices, teleport) = match self.data().origin {
            Origin::Edges {
                start,
                count,
                teleport,
            } => (
                &self.catalogue.edges[start as usize..(start + count) as usize],
                teleport,
            ),
            _ => (&[][..], false),
        };
        let graph = &self.catalogue.world.graph;
        indices.iter().filter_map(move |&i| {
            let edge = if teleport {
                graph.teleport(i as usize)
            } else {
                graph.edge(i as usize)
            }?;
            Some(EdgeFactsRef::Compact(edge))
        })
    }
    fn data(self) -> &'a Indexed {
        &self.catalogue.entries[self.index]
    }
}

#[derive(Default)]
pub struct Search {
    key: Option<Digest>,
    query: String,
    results: Vec<usize>,
}
impl Search {
    /// Called on edit/publication, not each paint; unchanged input does no work.
    pub fn update(&mut self, catalogue: &Catalogue, query: &str) -> Result<bool, MapError> {
        if query.len() > Text::MAX_BYTES {
            return Err(MapError::Limit("search text"));
        }
        if self.key == Some(catalogue.key) && self.query == query {
            return Ok(false);
        }
        self.query.clear();
        self.query.push_str(query);
        self.key = Some(catalogue.key);
        let needle = normalize(query);
        self.results.clear();
        self.results.extend(
            catalogue
                .entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| e.search.contains(&needle).then_some(i)),
        );
        Ok(true)
    }
    pub fn results(&self) -> &[usize] {
        &self.results
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// World-map `/` is a line break in `maps/labels.txt`. Display sites show a
/// space; the stored name and search index stay unchanged. Formatting writes
/// the mapped slices directly, so list captions do not allocate a temporary
/// name `String` before `format!`.
#[derive(Clone, Copy, Debug)]
pub struct DisplayName<'a>(&'a str);

impl<'a> DisplayName<'a> {
    #[inline]
    pub const fn new(raw: &'a str) -> Self {
        Self(raw)
    }
}

impl fmt::Display for DisplayName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut rest = self.0;
        while let Some(i) = rest.find('/') {
            f.write_str(&rest[..i])?;
            f.write_str(" ")?;
            rest = &rest[i + 1..];
        }
        f.write_str(rest)
    }
}

/// Append the display form of `raw` onto `out` (`/` → space). The canvas
/// path writes into a reused buffer so slash names do not allocate a
/// temporary `String` per visible POI.
pub fn display_name_into(raw: &str, out: &mut String) {
    out.reserve(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('/') {
        out.push_str(&rest[..i]);
        out.push(' ');
        rest = &rest[i + 1..];
    }
    out.push_str(rest);
}

fn normalize(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    normalize_into(&mut result, s);
    result
}
fn normalize_into(result: &mut String, s: &str) {
    for word in s.split('/').flat_map(str::split_whitespace) {
        if !result.is_empty() {
            result.push(' ');
        }
        result.extend(word.chars().flat_map(char::to_lowercase));
    }
}
fn placement(r: &PoiRecord) -> (EntityKind, u32, i32, i32, u8, u8, u8) {
    (
        r.key.entity,
        r.key.id,
        r.key.x,
        r.key.z,
        r.effective_plane,
        r.key.shape,
        r.key.rotation,
    )
}
fn edge_key<'a>(e: impl EdgeFacts<'a>, teleport: bool) -> (i32, i32, i32, u8, i32) {
    let t = if teleport { e.to() } else { e.at() };
    (
        t.level,
        t.x,
        t.z,
        if teleport { 0 } else { e.kind() as u8 },
        if teleport { 0 } else { e.loc_id() },
    )
}
fn transport_name(kind: TransportKind) -> &'static str {
    match kind {
        TransportKind::Door => "Door",
        TransportKind::Ladder => "Ladder",
        TransportKind::Stairs => "Stairs",
        TransportKind::Boat => "Boat",
        TransportKind::Teleport => "Teleport landing",
        TransportKind::AgilityShortcut => "Agility shortcut",
        TransportKind::Glider => "Gnome glider",
        TransportKind::SpiritTree => "Spirit tree",
        TransportKind::Npc => "NPC transport",
        TransportKind::EssenceExit => "Observed essence exit",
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
