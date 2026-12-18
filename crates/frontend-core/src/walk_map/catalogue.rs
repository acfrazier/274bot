use std::sync::Arc;
use std::time::SystemTime;

use nav_planner::contract::PackId;
use nav_planner::map::formats::ClientPois;
use nav_planner::map::identity::{CatalogueIdentity, Digest};
use nav_planner::map::MapError;
use nav_planner::pack::SectionId;
use nav_planner::world::NavWorld;

use crate::launch::BoundProfile;

use super::cache::WalkMapCacheError;
use super::controller::{probe_due, WalkMapController};
use super::entry::{WalkMapEntry, WalkSourceStatus};
use super::services::WalkServices;

/// A shared indexed map catalogue. The world and source documents remain shared.
pub struct WalkCatalogue(pub(super) host::walk_map::Catalogue);

impl WalkCatalogue {
    /// Build a catalogue from explicit, already-decoded map inputs.
    pub fn new(
        world: Arc<NavWorld>,
        identity: CatalogueIdentity,
        client: Option<Arc<ClientPois>>,
        services: Option<WalkServices>,
    ) -> Result<Self, MapError> {
        host::walk_map::Catalogue::new(world, identity, client, services.map(|services| services.0))
            .map(Self)
    }

    pub(crate) fn from_ready(
        world: Arc<NavWorld>,
        profile: &BoundProfile,
        ready: Arc<WalkReadyCatalogue>,
    ) -> Result<(Self, bool), WalkMapCacheError> {
        let identity = ready.identity();
        let services = profile
            .world()
            .and_then(|bound| host::load_navpois(profile.host().nav_pack(), &bound).ok())
            .map(Arc::new);
        let catalogue = host::walk_map::Catalogue::from_ready(
            world,
            identity,
            Some(Arc::clone(&ready.0)),
            services,
        )
        .map(Self)
        .map_err(WalkMapCacheError::map_error)?;
        match profile.game_data() {
            Some(data) => catalogue
                .0
                .with_game_data(data)
                .map(Self)
                .map(|catalogue| (catalogue, true))
                .map_err(WalkMapCacheError::map_error),
            None => Ok((catalogue, false)),
        }
    }

    pub fn with_game_data(
        self,
        data: Arc<api::game_data::SelectedGameData>,
    ) -> Result<Self, MapError> {
        self.0.with_game_data(data).map(Self)
    }

    pub fn world(&self) -> &Arc<NavWorld> {
        self.0.world()
    }
    pub fn identity(&self) -> CatalogueIdentity {
        self.0.identity()
    }
    pub fn nav_pack_id(&self) -> PackId {
        self.0.nav_pack_id()
    }
    pub fn key(&self) -> Digest {
        self.0.key()
    }
    pub fn client_status(&self) -> WalkSourceStatus {
        WalkSourceStatus::from_host(self.0.client_status())
    }
    pub fn service_status(&self) -> WalkSourceStatus {
        WalkSourceStatus::from_host(self.0.service_status())
    }
    pub fn coverage_messages(&self) -> impl Iterator<Item = &'static str> {
        self.0.coverage_messages()
    }
    pub fn entries(&self) -> impl ExactSizeIterator<Item = WalkMapEntry<'_>> {
        self.0.entries().map(WalkMapEntry)
    }
    pub fn entry(&self, index: usize) -> Option<WalkMapEntry<'_>> {
        self.0.entry(index).map(WalkMapEntry)
    }
    /// The WalkTo town list shared by the panel and the TUI: every place
    /// label of this catalogue, by shown name. See [`walk_towns_unavailable`]
    /// for the reason shown when it is empty.
    pub fn towns(&self) -> impl ExactSizeIterator<Item = WalkMapEntry<'_>> {
        self.0.towns().map(WalkMapEntry)
    }
}

impl WalkMapController {
    pub fn bind_catalogue<Io>(
        &mut self,
        core: &crate::OperatorSession<Io>,
        profile: &BoundProfile,
        world: Arc<NavWorld>,
        ready: Arc<WalkReadyCatalogue>,
        current: Option<&WalkCatalogue>,
    ) -> Option<Arc<WalkCatalogue>> {
        let nav = nav_planner::producer::identity(&world)
            .ok()
            .map(|identity| identity.pack());
        let same = current.is_some_and(|catalogue| {
            catalogue.identity() == ready.identity()
                && Some(catalogue.nav_pack_id()) == nav
                && catalogue.client_status() == WalkSourceStatus::Available
        });
        if same && (self.named || profile.game_data().is_none() && core.game_data().is_none()) {
            return None;
        }
        if self
            .failed
            .as_ref()
            .is_some_and(|failed| failed.matches_binding(profile, nav, &ready))
            && !probe_due(&mut self.last_retry)
        {
            return None;
        }
        let inputs = WalkCatalogueBuildInputs::new(profile, &world, &ready);
        if self.failed.as_ref() == Some(&inputs) {
            return None;
        }
        let result = core
            .walk_catalogue_from_ready(profile, world, ready)
            .and_then(|(catalogue, named)| attach_game_data(core, catalogue, named));
        self.finish_binding(inputs, result)
    }

    fn finish_binding(
        &mut self,
        inputs: WalkCatalogueBuildInputs,
        result: Result<(WalkCatalogue, bool), WalkMapCacheError>,
    ) -> Option<Arc<WalkCatalogue>> {
        match result {
            Ok((catalogue, named)) => {
                self.named = named;
                self.failed = None;
                self.last_retry = None;
                Some(Arc::new(catalogue))
            }
            Err(error) => {
                api::host_log!(
                    stderr;
                    api::hostlog::Category::Lifecycle,
                    api::hostlog::Level::Error,
                    "WalkTo map catalogue: {error}"
                );
                self.failed = Some(inputs);
                self.last_retry = Some(std::time::Instant::now());
                self.named = false;
                None
            }
        }
    }
}

fn attach_game_data<Io>(
    core: &crate::OperatorSession<Io>,
    catalogue: WalkCatalogue,
    named: bool,
) -> Result<(WalkCatalogue, bool), WalkMapCacheError> {
    match (named, core.game_data()) {
        (false, Some(data)) => catalogue
            .with_game_data(data)
            .map(|catalogue| (catalogue, true))
            .map_err(WalkMapCacheError::map_error),
        _ => Ok((catalogue, named)),
    }
}

/// Caption of the WalkTo town list in both frontends.
pub const WALK_TOWNS_TITLE: &str = "Towns";

/// Why the town list has no rows, or `None` when it has some. The towns are
/// the map catalogue's place labels, so they appear when it is loaded.
pub fn walk_towns_unavailable(catalogue: Option<&WalkCatalogue>) -> Option<&'static str> {
    match catalogue {
        None => Some("Towns appear when the map catalogue has loaded."),
        Some(catalogue) if catalogue.towns().len() == 0 => {
            Some("This map has no place labels, so there are no towns to list.")
        }
        Some(_) => None,
    }
}

/// Published catalogue lease with the ready directory's pruning lock.
pub struct WalkReadyCatalogue(Arc<host::map_cache::ReadyCatalogue>);

impl WalkReadyCatalogue {
    pub(super) fn from_host(ready: Arc<host::map_cache::ReadyCatalogue>) -> Self {
        Self(ready)
    }
    pub fn identity(&self) -> CatalogueIdentity {
        self.0.manifest().identity
    }
    /// Wrap an already-opened catalogue fixture for frontend error-path tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_test_fixture(ready: Arc<host::map_cache::ReadyCatalogue>) -> Self {
        Self::from_host(ready)
    }
}

/// Inputs that determine a failed map-catalogue bind.
///
/// Frontends compare this key before retrying a failed build. The file stamps
/// detect changes to the pack or its legacy POI siblings without reading payloads.
#[derive(Debug, PartialEq, Eq)]
pub struct WalkCatalogueBuildInputs {
    profile: usize,
    profile_nav: Option<PackId>,
    world_nav: Option<PackId>,
    catalogue: CatalogueIdentity,
    catalogue_publication: CataloguePublication,
    navpois: NavPoisInputStamp,
}

/// A serial distinguishes replaced publications without retaining them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CataloguePublication(u64);

impl CataloguePublication {
    fn matches(&self, ready: &WalkReadyCatalogue) -> bool {
        self.0 == ready.0.publication()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NavPoisInputStamp {
    Embedded(Option<FileInputStamp>),
    Siblings {
        beside_pack: Option<FileInputStamp>,
        shared: Option<FileInputStamp>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileInputStamp {
    length: u64,
    modified: Option<SystemTime>,
}

impl WalkCatalogueBuildInputs {
    /// Capture the profile, pack, catalogue and navpois inputs for one bind.
    pub fn new(profile: &BoundProfile, world: &NavWorld, ready: &WalkReadyCatalogue) -> Self {
        let nav_pack = profile.host().nav_pack();
        Self {
            profile: profile.key(),
            profile_nav: profile.nav_pack_id(),
            world_nav: nav_planner::producer::identity(world)
                .ok()
                .map(|identity| identity.pack()),
            catalogue: ready.identity(),
            catalogue_publication: CataloguePublication(ready.0.publication()),
            navpois: if profile
                .world()
                .is_some_and(|bound| bound.pack_section(SectionId::POIS).is_some())
            {
                NavPoisInputStamp::Embedded(file_input_stamp(nav_pack))
            } else {
                NavPoisInputStamp::Siblings {
                    beside_pack: file_input_stamp(&nav_pack.with_extension("navpois")),
                    shared: file_input_stamp(&nav_pack.with_file_name("274bot.navpois")),
                }
            },
        }
    }
    /// Compare the non-file inputs before the next throttled navpois probe.
    pub fn matches_binding(
        &self,
        profile: &BoundProfile,
        world_nav: Option<PackId>,
        ready: &WalkReadyCatalogue,
    ) -> bool {
        self.profile == profile.key()
            && self.profile_nav == profile.nav_pack_id()
            && self.world_nav == world_nav
            && self.catalogue == ready.identity()
            && self.catalogue_publication.matches(ready)
    }
}

fn file_input_stamp(path: &std::path::Path) -> Option<FileInputStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileInputStamp {
        length: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// Peek at a profile's already-published catalogue without starting demand.
pub fn peek_walk_catalogue(profile: &BoundProfile) -> Option<Arc<WalkReadyCatalogue>> {
    host::peek_map_catalogue(profile.host())
        .map(WalkReadyCatalogue::from_host)
        .map(Arc::new)
}
