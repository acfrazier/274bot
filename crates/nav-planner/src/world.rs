//! The router's world, loaded from the baked nav pack: the whole-world
//! [`WorldCollision`] walk surface plus the transport [`TransportGraph`]
//! and the content-derived bank stand table ([`crate::pack::BankStand`]).
//! The V21 pack stores the compact packed walk surface and the
//! transport edges, so the Dijkstra router ([`crate::router::find`])
//! consumes one artifact — live harnesses load this and route on the
//! packed collision. The legacy 274N grid pack (boolean walk bytes +
//! doors) still loads through [`NavWorld::from_grid`] as a fallback for
//! old `.navpack` files.

use std::any::Any;
use std::collections::HashMap;
use std::io::{Cursor, Read, Seek};
use std::path::Path;
#[cfg(any(test, feature = "test-support"))]
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use api::snapshot::{GameSnapshot, WorldTile};

use crate::collision::{WorldCollision, SQ_BLOCKED, WALK_BLOCK_FLAGS};
use crate::contract::{NavIdentity, SearchGraphEnvelope};
use crate::grid::StepGrid;
use crate::pack::{decode_any_reader, BankStand, PackError, PackTable, SectionEntry, SectionId};
use crate::reachability::ReachabilityAtlas;
use crate::transport::{
    observe_values, EdgeFacts, TransportEdge, TransportGraph, TransportGraphBuilder, TransportKind,
    WildernessRules,
};
use crate::world_state::{LocState, WorldState};

/// A fully-blocked stamp: every directional `PL_WALK_*` mask, so the
/// router's directional step test rejects the tile from any direction
/// (a 274N grid walk byte is boolean; there are no half-open faces to keep).
const BLOCKED: u32 = SQ_BLOCKED | WALK_BLOCK_FLAGS;

/// The whole-world collision + transport graph + bank stand table the
/// router consumes.
pub struct NavWorld {
    pub collision: WorldCollision,
    pub graph: TransportGraph,
    reachability: ReachabilityAtlas,
    banks: Vec<BankStand>,
    /// The validated directory locates optional payloads without reading them.
    pack_table: Option<PackTable>,
    named_banks: OnceLock<Arc<api::named_banks::NamedBankFacts>>,
    shop_keepers: OnceLock<Arc<api::service_pick::ShopKeeperFacts>>,
    ground_stands: OnceLock<Arc<crate::service_pick::RowStands>>,
    transport_item_names: OnceLock<TransportItemNames>,
    risk_facts: OnceLock<Box<dyn Any + Send + Sync>>,
    /// Shared compatibility lookup rules, cloned once and retained per world.
    wilderness_rules: OnceLock<Arc<WildernessRules>>,
    /// The one facade identity of this loaded world, minted on first use
    /// (`crate::producer`) and shared by every lease and view over it.
    pub(crate) lease_identity: OnceLock<NavIdentity>,
    pub(crate) search_envelope: OnceLock<SearchGraphEnvelope>,
}

struct TransportItemNames {
    by_id: HashMap<i32, String>,
    max_name_bytes: usize,
}

/// Why selected shop placements could not be bound to a navigation world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ShopKeeperBindError {
    /// This world already owns its selected-content shop placements.
    #[error("shop keeper facts already bound")]
    AlreadyBound,
}

impl NavWorld {
    /// Cache the admission layer's immutable facts once per bound world.
    /// The higher layer owns the concrete type, avoiding a nav → script dependency.
    /// One admission implementation must use one concrete type for this world.
    pub fn risk_facts<T: Any + Send + Sync>(&self, build: impl FnOnce() -> T) -> &T {
        self.risk_facts
            .get_or_init(|| Box::new(build()))
            .downcast_ref()
            .expect("one admission fact type per navigation world")
    }

    /// Attach the world's `state_is` observations to a route state built from
    /// a snapshot. This is the `&NavWorld` entry point used by routes that do
    /// not carry a [`crate::contract::NavLease`]; the lease entry point is
    /// [`WorldState::with_loc_state`]. A pack without state variables leaves
    /// the state untouched (and any stale observation cleared).
    pub fn attach_loc_state(&self, mut state: WorldState, snapshot: &GameSnapshot) -> WorldState {
        state.loc_state = None;
        if !self.graph.has_state_vars() {
            return state;
        }
        let Ok(identity) = crate::producer::identity(self) else {
            return state;
        };
        let observed = observe_values(self.graph.state_vars(), snapshot);
        state.loc_state = (!observed.is_empty()).then(|| {
            Box::new(LocState {
                pack: identity.pack(),
                observed,
            })
        });
        state
    }

    /// Shared compatibility rules derived from this world's packed graph.
    pub fn wilderness_rules(&self) -> Arc<WildernessRules> {
        Arc::clone(
            self.wilderness_rules
                .get_or_init(|| Arc::new(self.graph.wilderness.clone())),
        )
    }

    /// Cached once per immutable world. The producer prepares this before
    /// publication; synthetic fixtures initialize it on first identity query.
    /// Search preflight copies only these scalars.
    pub(crate) fn search_graph_envelope(&self) -> SearchGraphEnvelope {
        *self
            .search_envelope
            .get_or_init(|| SearchGraphEnvelope::from_graph(&self.graph))
    }

    /// The baked bank stands ([`BankStand`]) the banking session walks to
    /// and opens, ordered by tile.
    pub fn banks(&self) -> &[BankStand] {
        &self.banks
    }

    /// Borrowed reachability atlas. Unlabeled on synthetic worlds.
    pub fn reachability(&self) -> &ReachabilityAtlas {
        &self.reachability
    }

    /// The explicitly bound selected-content roster. Reading an unbound world
    /// never initializes it: a later profile bind must still resolve geometry.
    pub fn named_bank_facts(&self) -> Option<&Arc<api::named_banks::NamedBankFacts>> {
        self.named_banks.get()
    }

    /// Pinned `keepers.npc` and selected NPC placements, resolved once against
    /// this world's collision. Every bot shares these rows and access rings.
    pub fn shop_keeper_facts(&self) -> Option<&Arc<api::service_pick::ShopKeeperFacts>> {
        self.shop_keepers.get()
    }

    /// Stand tiles of every ground spawn of `data`, resolved against this
    /// world's collision on first use and shared by every bot after that. A
    /// world that never gets a ground pick never builds them. `data` must be
    /// the revision this world was baked for: the first caller fixes the rows.
    pub fn ground_stands(
        &self,
        data: &api::game_data::SelectedGameData,
    ) -> &Arc<crate::service_pick::RowStands> {
        self.ground_stands.get_or_init(|| {
            Arc::new(crate::service_pick::resolve_ground_stands(
                data.obj_spawns(),
                &self.collision,
            ))
        })
    }

    /// Selected-cache display names for transport resources, bound once with
    /// the bank facts. An unbound/unknown item stays unnamed, never guessed.
    pub fn transport_item_name(&self, id: i32) -> Option<&str> {
        self.transport_item_names
            .get()?
            .by_id
            .get(&id)
            .map(String::as_str)
    }

    /// Maximum byte length of a selected name returned by
    /// [`Self::transport_item_name`]. Cached at binding; never scans at admission.
    /// Zero means no names are bound. Numeric-id fallbacks and formatting text
    /// are the caller's separate charge.
    pub fn transport_item_name_bytes_bound(&self) -> usize {
        self.transport_item_names
            .get()
            .map_or(0, |names| names.max_name_bytes)
    }

    /// Bind bank placements and transport-item names, without loading shops.
    /// A repeated bind is rejected; different data is never silently ignored.
    pub fn bind_named_bank_facts(
        &self,
        data: &api::game_data::SelectedGameData,
    ) -> Result<(), &'static str> {
        if self.named_banks.get().is_some() {
            return Err("bank facts already bound");
        }
        let catalog =
            api::named_banks::bank_catalog().map_err(|_| "local bank catalog unavailable")?;
        let facts = Arc::new(crate::named_banks::resolve(
            catalog,
            data.bank_placements()
                .map_or(&[], |facts| facts.rows.as_slice()),
            |tile| self.collision.standable(tile),
        ));
        self.named_banks
            .set(facts)
            .map_err(|_| "bank facts already bound")?;
        let names = self.selected_item_names(data);
        self.transport_item_names
            .set(names)
            .map_err(|_| "item names already bound")?;
        Ok(())
    }

    /// Distinct item ids referenced by this world's transport edges, sorted.
    fn transport_item_ids(&self) -> Vec<i32> {
        let mut ids: Vec<_> = self
            .graph
            .edges()
            .chain(self.graph.teleports())
            .flat_map(|edge| edge.item_req().iter().chain(edge.consumed_req()))
            .map(|&(id, _)| id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Selected-cache display names for the world's transport item ids, bound
    /// with the bank facts. An unbound/unknown item stays unnamed, never
    /// guessed. `max_name_bytes` caches the widest returned name length.
    fn selected_item_names(&self, data: &api::game_data::SelectedGameData) -> TransportItemNames {
        let mut max_name_bytes = 0;
        let by_id = self
            .transport_item_ids()
            .into_iter()
            .filter_map(|id| {
                let name = data.item_by_id(id)?.name.as_ref()?;
                max_name_bytes = max_name_bytes.max(name.len());
                Some((id, name.clone()))
            })
            .collect();
        TransportItemNames {
            by_id,
            max_name_bytes,
        }
    }

    /// Bind selected shop placements once, before a shop consumer starts.
    /// Bank-only worlds do not need the process-wide shop catalog or these rows.
    pub fn bind_shop_keeper_facts(
        &self,
        data: &api::game_data::SelectedGameData,
    ) -> Result<(), ShopKeeperBindError> {
        if self.shop_keepers.get().is_some() {
            return Err(ShopKeeperBindError::AlreadyBound);
        }
        self.shop_keepers
            .set(Arc::new(crate::service_pick::resolve_shop_keepers(
                data,
                &self.collision,
            )))
            .map_err(|_| ShopKeeperBindError::AlreadyBound)
    }

    /// Decode already-read pack bytes into the router's world. Whole-world
    /// packs (collision + transport graph + bank stands) load directly;
    /// legacy 274N grid packs fall back to [`Self::from_grid`] on the same
    /// buffer. The fallback triggers on bad magic only — a `274V` pack with
    /// a stale version stays [`PackError::BadVersion`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PackError> {
        Self::from_reader(&mut Cursor::new(bytes), bytes.len())
    }

    /// Stream a bounded pack or legacy 274N grid into the router's world.
    /// The decoder dispatches only by magic, so a stale 274V version is
    /// reported as `BadVersion` rather than falling through to the grid.
    /// The reader must allow seeks so unknown optional sections can be skipped.
    pub fn from_reader(reader: &mut (impl Read + Seek), length: usize) -> Result<Self, PackError> {
        let (mut world, table) = decode_any_reader(reader, length, Self::from_decoded, |grid| {
            Self::from_grid(&grid)
        })?;
        world.pack_table = table;
        Ok(world)
    }

    /// Locate a payload in the file this world was decoded from. Legacy grids
    /// and worlds constructed in memory have no section directory.
    pub fn pack_section(&self, id: SectionId) -> Option<&SectionEntry> {
        self.pack_table.as_ref()?.get(id)
    }

    /// Load the baked nav pack (`$NAV_PACK` or the default path) into the
    /// Stream the file without a second allocation for the pack bytes.
    pub fn load_pack(path: &Path) -> Result<Self, PackError> {
        let mut file = std::fs::File::open(path).map_err(PackError::Io)?;
        let length = usize::try_from(file.metadata().map_err(PackError::Io)?.len())
            .map_err(|_| PackError::BadLength("pack file length exceeds usize".into()))?;
        Self::from_reader(&mut file, length)
    }

    /// Build the router's world from already-decoded parts (the pack
    /// decode and external fixtures share this; `banks` is the baked
    /// stand table [`Self::banks`] reads).
    pub fn from_parts(
        collision: WorldCollision,
        graph: TransportGraph,
        banks: Vec<BankStand>,
    ) -> Self {
        let atlas = ReachabilityAtlas::unlabeled(&collision)
            .expect("synthetic world collision geometry is a valid unlabeled atlas");
        Self::from_decoded(collision, graph, banks, atlas)
    }

    /// Bind already-decoded pack parts including the reachability atlas.
    pub fn from_decoded(
        collision: WorldCollision,
        graph: TransportGraph,
        banks: Vec<BankStand>,
        reachability: ReachabilityAtlas,
    ) -> Self {
        NavWorld {
            collision,
            graph,
            reachability,
            banks,
            pack_table: None,
            named_banks: OnceLock::new(),
            shop_keepers: OnceLock::new(),
            ground_stands: OnceLock::new(),
            transport_item_names: OnceLock::new(),
            risk_facts: OnceLock::new(),
            wilderness_rules: OnceLock::new(),
            lease_identity: OnceLock::new(),
            search_envelope: OnceLock::new(),
        }
    }

    /// `$NAV_PACK` or the host-play build's revision-289 pack under this
    /// Cargo test executable's profile directory. Tests never read the
    /// operator's home directory.
    #[cfg(any(test, feature = "test-support"))]
    pub fn default_pack_path() -> PathBuf {
        if let Some(path) = std::env::var_os("NAV_PACK") {
            return PathBuf::from(path);
        }

        let profile_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent()?.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| {
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target")
                    .join(option_env!("PROFILE").unwrap_or("debug"))
            });
        profile_dir.join("nav/289/274bot.navpack")
    }

    /// Optional whole-world tests skip only when no pack exists by default.
    /// An explicitly selected or unreadable pack is a failed test, not a skip.
    #[cfg(any(test, feature = "test-support"))]
    pub fn load_default_pack_or_skip() -> Option<Self> {
        let path = Self::default_pack_path();
        match Self::load_pack(&path) {
            Ok(w) => Some(w),
            Err(PackError::Io(e))
                if e.kind() == std::io::ErrorKind::NotFound
                    && std::env::var_os("NAV_PACK").is_none() =>
            {
                eprintln!(
                    "SKIP: could not load nav pack at {} ({e:?}); set NAV_PACK or build host-play's revision-289 pack",
                    path.display()
                );
                None
            }
            Err(e) => panic!(
                "could not load selected nav pack at {}: {e}",
                path.display()
            ),
        }
    }

    /// Derive the router's world from a 274N grid pack. Walkable tiles
    /// carry no flags; every blocked tile carries [`BLOCKED`] (the 274N
    /// grid has no per-direction data, so a blocked tile is a wall on all
    /// faces). Each pack door edge becomes a 1-tick `Door` transport
    /// edge; the pack stores both directions, so the graph indexes `at`
    /// exactly as the grid authored them.
    pub fn from_grid(grid: &StepGrid) -> Self {
        // The 274N grid is one level-0 plane; the 4-plane buffer keeps
        // upper-level lookups on their own (empty) planes instead of
        // panicking or reusing level 0.
        let plane = grid.width * grid.height;
        let mut flags = vec![0u32; 4 * plane];
        for z in 0..grid.height {
            for x in 0..grid.width {
                let t = crate::tile::Tile {
                    x: grid.origin.x + x as i32,
                    z: grid.origin.z + z as i32,
                    level: grid.origin.level,
                };
                flags[z * grid.width + x] = if grid.walkable(t) { 0 } else { BLOCKED };
            }
        }
        let (walk, blocked) = crate::collision::pack_walk(&flags);
        let collision = WorldCollision {
            origin: WorldTile {
                x: grid.origin.x,
                z: grid.origin.z,
                level: grid.origin.level,
            },
            width: grid.width,
            height: grid.height,
            walk,
            blocked,
            flags: None,
        };
        let mut graph = TransportGraphBuilder::default();
        for d in &grid.doors {
            graph.edges.push(TransportEdge {
                extra: None,
                takeoff: None,
                worn_all_req: Vec::new(),
                forbidden_held: Vec::new(),
                forbidden_worn: Vec::new(),
                kind: TransportKind::Door,
                player_delta: None,
                at: WorldTile {
                    x: d.from.x,
                    z: d.from.z,
                    level: d.from.level,
                },
                to: WorldTile {
                    x: d.to.x,
                    z: d.to.z,
                    level: d.to.level,
                },
                loc_id: d.loc_id,
                option: 1,
                ticks: 1,
                dir: None,
                open_loc_id: None,
                skill_req: vec![],
                item_req: vec![],
                consumed_req: vec![],
                item_returns: vec![],
                quest_req: vec![],
                varp_req: vec![],
                worn_req: vec![],
                members_req: false,
                wildy_cap: None,
                quest_gates: None,
            });
        }
        let graph = graph.build_indexed(&collision);
        Self::from_parts(collision, graph, Vec::new())
    }
}
