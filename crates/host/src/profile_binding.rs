//! Bind a launch selection into the frozen profile and template preparation.
//!
//! The bind steps live in submodules: archives, the client session and
//! navigation loads in `assemble`, `nav`, `game_data`, the world fallback in
//! `fallback`, and the bounded template preparation in `template`.

use super::*;
use assemble::bind_with_cache;
use fallback::WorldFallback;
use template::TemplateStage;

#[path = "profile_binding/archives.rs"]
mod archives;
#[path = "profile_binding/assemble.rs"]
mod assemble;
#[path = "profile_binding/fallback.rs"]
mod fallback;
#[path = "profile_binding/game_data.rs"]
mod game_data;
#[path = "profile_binding/nav.rs"]
mod nav;
#[path = "profile_binding/template.rs"]
mod template;

pub use nav::DeferredReach;
pub use template::{TemplatePreparation, TemplateStep, TEMPLATE_STEP_WAIT};

#[cfg(feature = "debug-catalog")]
impl ServerProfile {
    /// Decode on Debug-tab demand. Closing the tab releases its heap.
    pub fn debug_catalog(&self) -> Result<Arc<api::debug_commands::DebugCatalog>, String> {
        if self.profile_class() != ProfileClass::Local {
            return Err("Debug commands require a Local profile".into());
        }
        let data = self.game_data().ok_or_else(|| {
            format!(
                "Debug catalog unavailable: {}",
                self.game_data_status().detail()
            )
        })?;
        let catalog = api::debug_commands::DebugCatalog::load(self.revision(), data)
            .map_err(|error| error.to_string())?;
        Ok(Arc::new(catalog))
    }
}

impl ProfileSelection {
    pub fn selection(&self) -> &LaunchProfile {
        &self.profile
    }
    pub fn name(&self) -> &str {
        &self.profile.name
    }
    pub fn revision(&self) -> ClientRevision {
        parse_revision(&self.profile.revision.to_string()).expect("validated profile revision")
    }
    pub fn transport(&self) -> Transport {
        self.profile.client_transport()
    }
    pub fn profile_class(&self) -> ProfileClass {
        self.class
    }
    pub fn game_host(&self) -> &str {
        &self.game_host
    }
    pub fn game_port(&self) -> u16 {
        self.game_port
    }
    pub fn asset_host(&self) -> &str {
        &self.asset_host
    }
    pub fn asset_port(&self) -> u16 {
        self.asset_port
    }
    pub fn public_worlds(&self) -> Option<&Arc<PublicWorlds>> {
        self.public_worlds.as_ref()
    }
    /// Engine install selected by the read-only native profile resolver.
    pub fn engine_dir(&self) -> &Path {
        &self.engine_dir
    }
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }
    pub fn unpack_dir(&self) -> &Path {
        &self.unpack_dir
    }
    pub fn nav_pack(&self) -> &Path {
        &self.nav_pack
    }
    pub fn nav_flags(&self) -> &Path {
        &self.nav_flags
    }
    pub fn content_dir(&self) -> &Path {
        &self.content_dir
    }
    pub fn vault_path(&self) -> &Path {
        &self.vault_path
    }
    pub fn state_root(&self) -> &Path {
        &self.state_root
    }
    pub fn catalog_root(&self) -> Option<&Path> {
        self.catalog_root.as_deref()
    }
    pub fn world_members(&self) -> &WorldMembersFact {
        &self.world_members
    }
    pub fn map_members(&self) -> bool {
        self.world_members.map_members()
    }
    /// Bind may attach generated facts only when this is true.
    pub fn supported_server(&self) -> bool {
        self.supported_server
    }
    pub fn label(&self) -> String {
        format!(
            "{} · {}:{} · revision {}",
            self.profile.name,
            self.game_host,
            self.game_port,
            self.revision().as_i32()
        )
    }
    pub fn require_bot_operation(&self) -> Result<(), String> {
        require_bot_operation(self.revision())
    }

    /// Validate and freeze identities without network traffic or filesystem writes.
    pub fn bind(&self) -> Result<Arc<ServerProfile>, String> {
        self.bind_with_progress(&ProfileProgressObserver::default())
    }

    pub fn bind_with_progress(
        &self,
        observer: &ProfileProgressObserver,
    ) -> Result<Arc<ServerProfile>, String> {
        self.bind_with_resource_root(
            observer,
            std::env::current_exe()
                .ok()
                .map(|exe| install_resource_root(&exe))
                .as_deref(),
        )
    }

    /// Bind with an explicit install resource root.
    pub fn bind_with_resource_root(
        &self,
        observer: &ProfileProgressObserver,
        resource_root: Option<&Path>,
    ) -> Result<Arc<ServerProfile>, String> {
        self.bind_inner(observer, resource_root, false, &mut None)
    }

    /// Negotiate the selected endpoint before freezing a complete owned cache.
    /// Unlike `bind`, this is the application preparation path and may use the
    /// selected update server. All bots must share the resulting profile.
    pub fn bind_runtime(&self) -> Result<Arc<ServerProfile>, String> {
        self.bind_runtime_with_progress(&ProfileProgressObserver::default())
    }

    pub fn bind_runtime_with_progress(
        &self,
        observer: &ProfileProgressObserver,
    ) -> Result<Arc<ServerProfile>, String> {
        let mut fallback = WorldFallback::new(self);
        let mut selected = self.clone();
        loop {
            let mut fill_error = None;
            let error = match selected.bind_inner(
                observer,
                std::env::current_exe()
                    .ok()
                    .map(|exe| install_resource_root(&exe))
                    .as_deref(),
                true,
                &mut fill_error,
            ) {
                Ok(profile) => return Ok(profile),
                Err(error) => error,
            };
            if !fill_error.is_some_and(|fill_error| fallback.next(&mut selected, &fill_error)) {
                return Err(error);
            }
        }
    }

    fn bind_inner(
        &self,
        observer: &ProfileProgressObserver,
        resource_root: Option<&Path>,
        runtime: bool,
        fill_error: &mut Option<client_adapter::unpack::RuntimeCacheError>,
    ) -> Result<Arc<ServerProfile>, String> {
        let runtime_cache = if runtime {
            observer.report(ProfileProgress::steps(
                ProfileProgressStage::PreparingCache,
                0,
                1,
            ));
            let prepared =
                client_adapter::unpack::prepare_runtime_cache(&runtime_cache_request(self))
                    .map_err(|error| {
                        let message = error.to_string();
                        *fill_error = Some(error);
                        message
                    })?;
            observer.report(ProfileProgress::steps(
                ProfileProgressStage::PreparingCache,
                1,
                1,
            ));
            Some(prepared)
        } else {
            None
        };
        bind_with_cache(self, observer, resource_root, runtime, runtime_cache)
    }

    /// Bind the immutable profile and decode the shared process resources.
    pub fn prepare_template(&self) -> Result<Arc<crate::SharedClientTemplate>, String> {
        self.prepare_template_with_progress(&ProfileProgressObserver::default())
    }

    pub fn prepare_template_with_progress(
        &self,
        observer: &ProfileProgressObserver,
    ) -> Result<Arc<crate::SharedClientTemplate>, String> {
        crate::SharedClientTemplate::load_with_progress(
            self.bind_runtime_with_progress(observer)?,
            observer,
        )
    }

    /// [`Self::prepare_template_with_progress`] in bounded steps for the
    /// WorkAdmission worker. See [`TemplatePreparation`].
    pub fn begin_template_preparation(&self) -> TemplatePreparation {
        TemplatePreparation {
            fallback: WorldFallback::new(self),
            selected: self.clone(),
            last_total: None,
            stage: TemplateStage::Start,
        }
    }

    /// Start at Load with this revision's embedded game data (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn begin_template_load_for_test(&self) -> Result<TemplatePreparation, String> {
        let mut profile = self.bind()?;
        Arc::get_mut(&mut profile)
            .expect("the fixture profile is not shared yet")
            .game_data =
            Some(api::game_data::for_revision(self.revision()).map_err(|error| error.to_string())?);
        let mut preparation = self.begin_template_preparation();
        preparation.stage = TemplateStage::Load(profile);
        Ok(preparation)
    }
}

fn runtime_cache_request(
    selection: &ProfileSelection,
) -> client_adapter::unpack::RuntimeCacheRequest<'_> {
    client_adapter::unpack::RuntimeCacheRequest {
        revision: client_adapter::convert::to_client_revision(selection.revision()),
        transport: client_adapter::convert::to_client_transport(selection.transport()),
        jag_source: &selection.cache_dir,
        snapshot_root: &selection.unpack_dir,
        asset_host: &selection.asset_host,
        asset_port: selection.asset_port,
        game_host: &selection.game_host,
        game_port: selection.game_port,
    }
}
