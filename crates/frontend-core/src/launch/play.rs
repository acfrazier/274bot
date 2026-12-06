//! What a play session launches from: the connection settings, the shared
//! client template a prepared server profile yields, and its one-use final
//! validation.

use std::sync::Arc;

use api::snapshot::WorldTile;
use host_play::{PlayOptions, SharedClientTemplate, ValidatedTemplate};

use super::vault_passphrase::LEGACY_LOCAL_SERVER;

/// Connection and client settings for a play session.
pub struct PlayConfig(pub(super) Box<PlayOptions>);

impl PlayConfig {
    /// Settings for a direct play session over TCP to `host`:`port`, with
    /// the client cache in `cache_dir` (a headless driver's play).
    pub fn direct(host: &str, port: u16, cache_dir: &str, lowmem: bool) -> Self {
        Self(Box::new(PlayOptions {
            host: host.to_string(),
            transport: host_play::Transport::Tcp,
            port,
            cache_dir: cache_dir.to_string(),
            lowmem,
            mainland: false,
        }))
    }

    /// The same settings, copied.
    pub fn duplicate(&self) -> Self {
        Self(Box::new((*self.0).clone()))
    }

    /// The game host name.
    pub fn host(&self) -> &str {
        &self.0.host
    }

    /// The game port.
    pub fn port(&self) -> u16 {
        self.0.port
    }

    /// The client cache directory.
    pub fn cache_dir(&self) -> &str {
        &self.0.cache_dir
    }

    /// Whether slots start in low-memory mode.
    pub fn lowmem(&self) -> bool {
        self.0.lowmem
    }

    /// Whether a fresh slot hops to the mainland once in a loaded scene.
    pub fn mainland(&self) -> bool {
        self.0.mainland
    }

    /// Set whether a fresh slot hops to the mainland.
    pub fn set_mainland(&mut self, mainland: bool) {
        self.0.mainland = mainland;
    }
}

/// The shared client template of a prepared server profile: cache,
/// interfaces and navigation decoded once for every slot.
pub struct ProfileTemplate(pub(super) Arc<SharedClientTemplate>);

impl ProfileTemplate {
    /// A template over an explicit host-play template (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_host(template: Arc<SharedClientTemplate>) -> Self {
        Self(template)
    }

    pub(crate) fn host_template(&self) -> &Arc<SharedClientTemplate> {
        &self.0
    }

    /// Another handle on the same template.
    pub fn share(&self) -> Self {
        Self(Arc::clone(&self.0))
    }

    /// Whether this profile's map treats the world as members.
    pub fn map_members(&self) -> bool {
        self.0.profile().map_members()
    }

    /// The scatter seed tile this profile gives the login `uid`.
    pub fn scatter_tile_for(&self, uid: i32) -> WorldTile {
        self.0.scatter_tile_for(uid)
    }
}

/// A template that passed the final resource validation, consumed by the
/// play session it launches.
pub struct ValidatedProfile(pub(super) ValidatedTemplate);

impl ValidatedProfile {
    /// Whether this validation is for `template`.
    pub fn is_for(&self, template: &ProfileTemplate) -> bool {
        Arc::ptr_eq(self.0.template(), template.host_template())
    }
}

/// How [`crate::OperatorSession::start_play`] launches its play session.
pub struct PlayLaunch {
    source: LaunchSource,
    mainland: bool,
    auto_world: Option<u16>,
    keep_world_state: bool,
}

enum LaunchSource {
    Validated(ValidatedTemplate),
    Template(Arc<SharedClientTemplate>),
    Direct(Box<PlayOptions>),
}

impl PlayLaunch {
    /// Launch from a validated profile template.
    pub fn validated(validated: ValidatedProfile, mainland: bool) -> Self {
        Self::new(LaunchSource::Validated(validated.0), mainland)
    }

    /// Launch from a prepared profile template (validated at launch).
    pub fn template(template: &ProfileTemplate, mainland: bool) -> Self {
        Self::new(LaunchSource::Template(Arc::clone(&template.0)), mainland)
    }

    /// Launch straight from connection settings (the legacy local 274 path).
    pub fn direct(config: &PlayConfig) -> Self {
        Self::new(LaunchSource::Direct(config.0.clone()), config.0.mainland)
    }

    fn new(source: LaunchSource, mainland: bool) -> Self {
        Self {
            source,
            mainland,
            auto_world: None,
            keep_world_state: false,
        }
    }

    /// Log every slot into world `number` automatically.
    pub fn with_auto_world(mut self, number: u16) -> Self {
        self.auto_world = Some(number);
        self
    }

    /// Keep a navigation world state beside each slot's published snapshot
    /// (read through [`crate::OperatorSession::with_slot_world_state`]).
    pub fn keeping_world_state(mut self) -> Self {
        self.keep_world_state = true;
        self
    }

    pub(crate) fn into_parts(self) -> (LaunchParts, Option<u16>, bool) {
        let parts = match self.source {
            LaunchSource::Validated(validated) => LaunchParts::Validated(validated, self.mainland),
            LaunchSource::Template(template) => LaunchParts::Template(template, self.mainland),
            LaunchSource::Direct(options) => LaunchParts::Direct(*options),
        };
        (parts, self.auto_world, self.keep_world_state)
    }

    /// The server profile this launch binds its vault to (the resolved
    /// roster name; the legacy local 274 server for a direct connection).
    pub(crate) fn vault_server(&self) -> String {
        match &self.source {
            LaunchSource::Validated(validated) => validated.template().profile().name().into(),
            LaunchSource::Template(template) => template.profile().name().into(),
            LaunchSource::Direct(_) => LEGACY_LOCAL_SERVER.into(),
        }
    }
}

pub(crate) enum LaunchParts {
    Validated(ValidatedTemplate, bool),
    Template(Arc<SharedClientTemplate>, bool),
    Direct(PlayOptions),
}

impl LaunchParts {
    pub(crate) fn map_members(&self) -> bool {
        match self {
            Self::Validated(validated, _) => validated.template().profile().map_members(),
            Self::Template(template, _) => template.profile().map_members(),
            Self::Direct(_) => false,
        }
    }
}

/// The scatter seed tile the legacy local profile gives the login `uid`.
pub fn default_scatter_tile_for(uid: i32) -> WorldTile {
    host_play::scatter_tile_for(uid)
}
