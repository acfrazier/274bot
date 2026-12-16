//! The shared client template: the cache and interface tables every slot
//! reads, the navigation families, and the template load itself.

use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::Arc;

use api::snapshot::WorldTile;
use client_adapter::config::{Cache, IfType, IfTypeMut};
use client_adapter::io::JagFile;
use client_adapter::Client;
use client_adapter::ClientRevision;
use nav_planner::world::NavWorld;

use super::super::{progress, scatter, ServerProfile};
use super::wilderness_levels_of;

/// Decode config/interfaces with the selected revision's decoder and retain
/// every revision-specific sidecar. No 377 input reaches a legacy unpacker.
type IfaceTables = (Cache, Vec<Option<Box<IfType>>>, Vec<Option<Arc<IfTypeMut>>>);

pub(super) struct SharedClientTables {
    pub(super) cache: Arc<Cache>,
    pub(super) ifaces: Arc<Vec<Option<Box<IfType>>>>,
    pub(super) ifaces_mut: Arc<Vec<Option<Arc<IfTypeMut>>>>,
}

impl From<IfaceTables> for SharedClientTables {
    fn from((cache, ifaces, ifaces_mut): IfaceTables) -> Self {
        Self {
            cache: Arc::new(cache),
            ifaces: Arc::new(ifaces),
            ifaces_mut: Arc::new(ifaces_mut),
        }
    }
}

/// Validated assets shared by one process profile. Revision 377's location
/// decode depends on memory mode, so each requested mode has its own tables.
/// Mutable interface overlays remain per client.
pub struct SharedClientTemplate {
    pub(super) profile: Arc<ServerProfile>,
    pub(super) game_data: Option<Arc<api::game_data::SelectedGameData>>,
    pub(super) tables: SharedClientTables,
    pub(super) highmem_377: std::sync::OnceLock<Result<SharedClientTables, String>>,
    pub(super) world: Option<Arc<NavWorld>>,
    pub(super) scatter: std::sync::OnceLock<Vec<WorldTile>>,
}

/// One-use ordering ticket for Play construction. Resource identities are
/// checked when the template is loaded; this type only proves handoff order.
/// Private fields prevent callers from constructing Play without the ticket.
pub struct ValidatedTemplate {
    pub(super) template: Arc<SharedClientTemplate>,
}

impl ValidatedTemplate {
    /// The exact template whose profile produced this validation proof.
    pub fn template(&self) -> &Arc<SharedClientTemplate> {
        &self.template
    }
}

fn prepare_navigation_families(
    data: &api::game_data::SelectedGameData,
    worker: &mut api::selected::FamilyPreparation,
) -> Result<(), api::selected::FactError> {
    data.prepare_quests(worker)?;
    let _ = data.prepare_recipes(worker);
    let _ = data.prepare_gathering(worker);
    if data.revision() == client_adapter::io::ClientRevision::R289.as_i32() {
        data.prepare_prereq_steps(worker)?;
    }
    Ok(())
}

impl SharedClientTemplate {
    pub fn load(profile: Arc<ServerProfile>) -> Result<Arc<Self>, String> {
        Self::load_with_progress(profile, &progress::ProfileProgressObserver::default())
    }

    /// Blocking convenience for callers outside the preparation worker.
    /// Worker callers must pass their capability to `load_on_worker`.
    pub fn load_with_progress(
        profile: Arc<ServerProfile>,
        observer: &progress::ProfileProgressObserver,
    ) -> Result<Arc<Self>, String> {
        Self::load_inner(profile, observer, None)
    }

    pub(crate) fn load_on_worker(
        profile: Arc<ServerProfile>,
        observer: &progress::ProfileProgressObserver,
        worker: &mut api::selected::FamilyPreparation,
    ) -> Result<Arc<Self>, String> {
        Self::load_inner(profile, observer, Some(worker))
    }

    fn load_inner(
        profile: Arc<ServerProfile>,
        observer: &progress::ProfileProgressObserver,
        worker: Option<&mut api::selected::FamilyPreparation>,
    ) -> Result<Arc<Self>, String> {
        observer.report(progress::ProfileProgress::steps(
            progress::ProfileProgressStage::LoadingGameData,
            0,
            4,
        ));
        let tables = load_template_checked(
            profile.client().cache_dir(),
            profile.revision(),
            true,
            observer,
        )?;
        let game_data = profile.game_data();
        prepare_game_families(game_data.as_ref(), worker)?;
        observer.report(progress::ProfileProgress::steps(
            progress::ProfileProgressStage::LoadingGameData,
            4,
            4,
        ));
        let world = profile.world();
        if profile.revision().is_377() {
            if let Some(world) = world.as_deref() {
                crate::admission::bind_377_tables(world, game_data.clone())
                    .map_err(|reason| format!("revision 377 combat tables: {reason:?}"))?;
            }
        }
        Ok(Arc::new(Self {
            profile,
            game_data,
            tables: tables.into(),
            highmem_377: std::sync::OnceLock::new(),
            world,
            scatter: std::sync::OnceLock::new(),
        }))
    }

    pub fn profile(&self) -> &Arc<ServerProfile> {
        &self.profile
    }
    pub fn game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        self.game_data.clone()
    }
    pub fn world(&self) -> Option<Arc<NavWorld>> {
        self.world.clone()
    }
    pub fn wilderness_rules(&self) -> Arc<dyn script::surface::WildernessLevels> {
        wilderness_levels_of(self.world.as_deref())
    }

    /// Return the consuming handoff required by [`run_prepared_template`].
    /// Navigation is the already-loaded world; a post-load disk edit does not
    /// replace it.
    pub fn validate_for_play(self: &Arc<Self>) -> Result<ValidatedTemplate, String> {
        self.validate_for_play_with_progress(&progress::ProfileProgressObserver::default())
    }

    pub fn validate_for_play_with_progress(
        self: &Arc<Self>,
        observer: &progress::ProfileProgressObserver,
    ) -> Result<ValidatedTemplate, String> {
        observer.report(progress::ProfileProgress::steps(
            progress::ProfileProgressStage::FinalChecks,
            1,
            1,
        ));
        Ok(ValidatedTemplate {
            template: Arc::clone(self),
        })
    }

    /// Stable account scatter over this template's selected navigation world.
    /// The seed vector is shared once per template, as are the world tables.
    pub fn scatter_tile_for(&self, uid: i32) -> WorldTile {
        let tiles = self
            .scatter
            .get_or_init(|| scatter::shuffled_for_world(self.world.as_deref()));
        tiles[(uid.unsigned_abs() as usize) % tiles.len()]
    }

    /// This constructor is usable for protocol qualification before bot action
    /// support is released. It does not start a host loop or any bot policy.
    pub fn prepare_client(&self, uid: i32, lowmem: bool) -> Result<Client, String> {
        let tables = if self.profile.revision().is_377() && !lowmem {
            self.highmem_377
                .get_or_init(|| {
                    let observer = progress::ProfileProgressObserver::default();
                    load_template_checked(
                        self.profile.client().cache_dir(),
                        self.profile.revision(),
                        false,
                        &observer,
                    )
                    .map(SharedClientTables::from)
                })
                .as_ref()
                .map_err(Clone::clone)?
        } else {
            &self.tables
        };
        let mut client = crate::prepare_client_with_profile(
            Arc::clone(self.profile.client()),
            uid,
            crate::ClientFlags {
                members: self.profile.map_members(),
                lowmem,
            },
            Arc::clone(&tables.cache),
            Arc::clone(&tables.ifaces),
            Arc::clone(&tables.ifaces_mut),
        )?;
        client.set_cheat_admission(match self.profile.profile_class() {
            crate::ProfileClass::Local => client_adapter::CheatAdmission::Granted,
            crate::ProfileClass::Remote => {
                client_adapter::CheatAdmission::Remote(self.profile.transport())
            }
        });
        Ok(client)
    }
}

/// Prepare the navigation families of the bound game data: on the enclosing
/// job's worker when it has one, otherwise on a preparation of its own.
fn prepare_game_families(
    game_data: Option<&Arc<api::game_data::SelectedGameData>>,
    worker: Option<&mut api::selected::FamilyPreparation>,
) -> Result<(), String> {
    let Some(data) = game_data else {
        return Ok(());
    };
    if let Some(worker) = worker {
        prepare_navigation_families(data, worker)
            .map_err(|error| format!("navigation family preparation: {error:?}"))?;
    } else {
        let data = Arc::clone(data);
        let input =
            script::preparation::PreparationInput::new(1, 0, 8 * 1024 * 1024, 2 * 1024 * 1024)
                .map_err(|error| format!("navigation family charge: {error}"))?;
        script::preparation::submit(
            script::preparation::PreparationKind::Profile,
            api::identity::Scope::Process,
            input,
            move |worker| prepare_navigation_families(&data, worker),
        )
        .map_err(|error| format!("navigation family preparation: {error}"))?
        .join()
        .map_err(|error| format!("navigation family preparation: {error}"))?
        .map_err(|error| format!("navigation family preparation: {error:?}"))?;
    }
    Ok(())
}

/// One mutable interface entry, shared behind an `Arc` as the template keeps it.
fn share_mutable_iface(entry: Option<Box<IfTypeMut>>) -> Option<Arc<IfTypeMut>> {
    entry.map(|b| Arc::new(*b))
}

/// Decode config/interfaces with the selected revision's decoder and retain
/// every revision-specific sidecar. No 377 input reaches a legacy unpacker.
fn load_template_checked(
    cache_dir: &Path,
    revision: ClientRevision,
    lowmem: bool,
    observer: &progress::ProfileProgressObserver,
) -> Result<IfaceTables, String> {
    if revision.is_377() {
        return load_377_tables(cache_dir, lowmem, observer);
    }
    load_classic_tables(cache_dir, observer)
}

/// The revision 377 archives, decoded with the 377 decoder and their
/// revision-specific sidecars kept on the cache.
fn load_377_tables(
    cache_dir: &Path,
    lowmem: bool,
    observer: &progress::ProfileProgressObserver,
) -> Result<IfaceTables, String> {
    observer.report(progress::ProfileProgress::steps(
        progress::ProfileProgressStage::LoadingGameData,
        1,
        4,
    ));
    let cache_path = cache_dir
        .to_str()
        .ok_or("revision 377 cache directory is not valid UTF-8")?;
    let mut loaded = client_adapter::config::runtime_377::load_cache_377(cache_path, lowmem)
        .map_err(|error| format!("revision 377 config/interface archives: {error}"))?;
    require_template_tables(&loaded.cache, &loaded.ifaces, cache_dir)?;
    loaded.cache.revision_377 = Some(Box::new(client_adapter::config::CacheRevision377 {
        config: loaded.cache_fields_377,
        interfaces: loaded.interface_fields_377,
    }));
    observer.report(progress::ProfileProgress::steps(
        progress::ProfileProgressStage::LoadingGameData,
        3,
        4,
    ));
    Ok((loaded.cache, loaded.ifaces, loaded.ifaces_mut))
}

/// The classic archives, unpacked under a panic guard.
fn load_classic_tables(
    cache_dir: &Path,
    observer: &progress::ProfileProgressObserver,
) -> Result<IfaceTables, String> {
    let config =
        std::fs::read(cache_dir.join("config")).map_err(|e| format!("config archive: {e}"))?;
    let interface = std::fs::read(cache_dir.join("interface"))
        .map_err(|e| format!("interface archive: {e}"))?;
    observer.report(progress::ProfileProgress::steps(
        progress::ProfileProgressStage::LoadingGameData,
        1,
        4,
    ));
    std::panic::catch_unwind(AssertUnwindSafe(|| {
        let cache = Cache::unpack(&JagFile::new(config));
        observer.report(progress::ProfileProgress::steps(
            progress::ProfileProgressStage::LoadingGameData,
            2,
            4,
        ));
        let (ifaces, mutable) = IfType::unpack(&JagFile::new(interface));
        observer.report(progress::ProfileProgress::steps(
            progress::ProfileProgressStage::LoadingGameData,
            3,
            4,
        ));
        require_template_tables(&cache, &ifaces, cache_dir)?;
        Ok((
            cache,
            ifaces,
            mutable.into_iter().map(share_mutable_iface).collect(),
        ))
    }))
    .map_err(|_| {
        format!(
            "invalid config/interface archives at {}",
            cache_dir.display()
        )
    })?
}

fn require_template_tables(
    cache: &Cache,
    ifaces: &[Option<Box<IfType>>],
    cache_dir: &Path,
) -> Result<(), String> {
    if cache.objs.is_empty()
        || cache.npcs.is_empty()
        || cache.locs.is_empty()
        || !ifaces.iter().any(Option::is_some)
    {
        return Err(format!(
            "missing required config/interface tables at {}",
            cache_dir.display()
        ));
    }
    Ok(())
}

/// The template's tables from the cache directory, unpacked without
/// reporting. An unreadable or invalid archive yields empty tables.
pub(super) fn load_template(cache_dir: &str) -> IfaceTables {
    let cache = match std::fs::read(format!("{cache_dir}/config")) {
        Ok(bytes) => {
            std::panic::catch_unwind(AssertUnwindSafe(|| Cache::unpack(&JagFile::new(bytes))))
                .unwrap_or_default()
        }
        Err(_) => Cache::default(),
    };
    let (ifaces, ifaces_mut) = match std::fs::read(format!("{cache_dir}/interface")) {
        Ok(bytes) => std::panic::catch_unwind(AssertUnwindSafe(|| {
            let (ifaces, ifaces_mut) = IfType::unpack(&JagFile::new(bytes));
            (
                ifaces,
                ifaces_mut.into_iter().map(share_mutable_iface).collect(),
            )
        }))
        .unwrap_or_default(),
        Err(_) => (Vec::new(), Vec::new()),
    };
    (cache, ifaces, ifaces_mut)
}
