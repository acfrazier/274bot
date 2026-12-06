//! The server profile a session is bound to and whether it targets a local
//! development server.

use std::sync::Arc;

use super::errors::{ProfileError, ProfileFault};

/// Whether a profile targets a local development server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileClass {
    /// A local server: debug commands and teleports are allowed.
    Local,
    /// A remote server.
    Remote,
}

impl ProfileClass {
    pub(crate) fn from_host(class: host_play::ProfileClass) -> Self {
        match class {
            host_play::ProfileClass::Local => Self::Local,
            host_play::ProfileClass::Remote => Self::Remote,
        }
    }

    pub(crate) fn to_host(self) -> host_play::ProfileClass {
        match self {
            Self::Local => host_play::ProfileClass::Local,
            Self::Remote => host_play::ProfileClass::Remote,
        }
    }
}

/// The server profile a session is bound to, shared by everything that
/// reads it.
pub struct BoundProfile(pub(super) Arc<host_play::ServerProfile>);

impl BoundProfile {
    pub(crate) fn host(&self) -> &Arc<host_play::ServerProfile> {
        &self.0
    }

    /// Another handle on the same profile.
    pub fn share(&self) -> Self {
        Self(Arc::clone(&self.0))
    }

    /// Whether `other` is this same binding.
    pub fn same_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// A stable identity for this binding while it lives.
    pub fn key(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// The operator-facing label (`name · revision N`).
    pub fn label(&self) -> String {
        self.0.label()
    }

    /// The client revision number.
    pub fn revision(&self) -> i32 {
        self.0.revision().as_i32()
    }

    /// Local or remote.
    pub fn class(&self) -> ProfileClass {
        ProfileClass::from_host(self.0.profile_class())
    }

    /// Refuse bot operation on a profile that forbids it.
    pub fn require_bot_operation(&self) -> Result<(), ProfileError> {
        self.0
            .require_bot_operation()
            .map_err(|error| ProfileError(ProfileFault::BotOperationRefused(error)))
    }

    /// The vault this profile keeps its accounts in.
    pub fn vault_path(&self) -> &std::path::Path {
        self.0.vault_path()
    }

    /// The rs2b0t catalogue root this profile names, if any.
    pub fn catalog_root(&self) -> Option<&std::path::Path> {
        self.0.catalog_root()
    }

    /// The navigation world, once loaded.
    pub fn world(&self) -> Option<Arc<nav_planner::world::NavWorld>> {
        self.0.world()
    }

    /// Process-lifetime ownership key for the loaded navigation world.
    pub fn nav_pack_id(&self) -> Option<nav_planner::contract::PackId> {
        self.0.nav_pack_id()
    }

    /// Path to the profile's bound map-flags sidecar.
    pub fn nav_flags_path(&self) -> &std::path::Path {
        self.0.nav_flags()
    }

    /// Lazy paint-reach source for the profile.
    pub fn walk_reach_source(&self) -> Option<Arc<crate::walk_map::WalkReachSource>> {
        self.0
            .reach_source()
            .map(crate::walk_map::WalkReachSource::from_host)
            .map(Arc::new)
    }

    /// The selected game data, once loaded.
    pub fn game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        self.0.game_data()
    }

    /// The opt-in debug command catalogue of this profile.
    #[cfg(feature = "debug-catalog")]
    pub fn debug_catalog(&self) -> Result<Arc<api::debug_commands::DebugCatalog>, ProfileError> {
        self.0
            .debug_catalog()
            .map_err(|error| ProfileError(ProfileFault::DebugCatalog(error)))
    }

    /// The world numbers of the profile's public world list, for profiles
    /// that publish one.
    pub fn public_world_numbers(&self) -> Option<impl ExactSizeIterator<Item = u16> + '_> {
        self.0
            .public_worlds()
            .map(|worlds| public_world_numbers_of(worlds))
    }
}

/// The world numbers of a published world list, in list order.
fn public_world_numbers_of(
    worlds: &host_play::public_worlds::PublicWorlds,
) -> impl ExactSizeIterator<Item = u16> + '_ {
    worlds.worlds.iter().map(|world| world.number)
}
