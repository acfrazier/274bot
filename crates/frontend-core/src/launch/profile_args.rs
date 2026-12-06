//! Production server-profile inputs: the command-line flags a front end
//! parses them from, and the ambient inputs (environment, home, state root)
//! a profile resolves against.

use std::path::Path;

use super::errors::{ProfileError, ProfileFault};

/// Production server-profile inputs from the command line.
#[derive(Debug)]
pub struct ProfileArgs(pub(super) host_play::ProfileOptions);

impl ProfileArgs {
    /// Profile inputs from explicit host-play options (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_host(options: host_play::ProfileOptions) -> Self {
        Self(options)
    }

    /// The same inputs, copied.
    pub fn duplicate(&self) -> Self {
        Self(self.0.clone())
    }

    /// Parsed numeric client revision for offline map-bundle tooling.
    pub fn revision_number(&self) -> Result<Option<u16>, ProfileError> {
        revision_number_of(self.0.revision.as_deref())
            .map_err(|error| ProfileError(ProfileFault::Arguments(error)))
    }

    /// Cache directory selected for offline map-bundle tooling.
    pub fn cache_dir(&self) -> Option<&Path> {
        self.0.cache_dir.as_deref()
    }

    /// Unpacked cache root selected for offline map-bundle tooling.
    pub fn unpack_dir(&self) -> Option<&Path> {
        self.0.unpack_dir.as_deref()
    }

    /// Whether a revision was named.
    pub fn has_revision(&self) -> bool {
        self.0.revision.is_some()
    }

    /// Whether a cache directory was named.
    pub fn has_cache_dir(&self) -> bool {
        self.0.cache_dir.is_some()
    }

    /// Whether an unpack directory was named.
    pub fn has_unpack_dir(&self) -> bool {
        self.0.unpack_dir.is_some()
    }

    /// The host-play options (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn as_host(&self) -> &host_play::ProfileOptions {
        &self.0
    }
}

/// Split the server-profile flags out of `args`; the rest are returned for
/// the front end's own parser.
pub fn parse_profile_args(
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<(ProfileArgs, Vec<String>), ProfileError> {
    host_play::parse_profile_args(args)
        .map(|(options, rest)| (ProfileArgs(options), rest))
        .map_err(|error| ProfileError(ProfileFault::Arguments(error)))
}

/// The ambient inputs (environment, home, state root) a profile resolves
/// against, captured once.
pub struct ProfileEnv {
    pub(super) environment: host_play::profile::ProfileEnvironment,
    pub(super) state_root: host_play::local_state::StateRoot,
}

impl ProfileEnv {
    /// Capture the process environment and its state root now.
    pub fn capture() -> Self {
        let environment = host_play::profile::ProfileEnvironment::capture();
        let state_root = host_play::local_state::StateRoot::new(
            environment.home.clone().unwrap_or_default().join(".274bot"),
        );
        Self {
            environment,
            state_root,
        }
    }

    /// Capture the process environment with the composition root's resolved
    /// state path.
    pub fn capture_with_root(state_root: host_play::local_state::StateRoot) -> Self {
        Self {
            environment: host_play::profile::ProfileEnvironment::capture(),
            state_root,
        }
    }

    /// An explicit environment (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_host(environment: host_play::profile::ProfileEnvironment) -> Self {
        let state_root = host_play::local_state::StateRoot::new(
            environment.home.clone().unwrap_or_default().join(".274bot"),
        );
        Self {
            environment,
            state_root,
        }
    }

    /// An explicit environment and state root (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_host_with_root(
        environment: host_play::profile::ProfileEnvironment,
        state_root: host_play::local_state::StateRoot,
    ) -> Self {
        Self {
            environment,
            state_root,
        }
    }
}

/// The parsed numeric client revision, as the `u16` the map tooling takes.
fn revision_number_of(revision: Option<&str>) -> Result<Option<u16>, String> {
    let Some(revision) = revision else {
        return Ok(None);
    };
    host_play::parse_revision(revision)
        .map(|revision| revision.as_i32() as u16)
        .map(Some)
}
