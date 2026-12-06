//! What a play session launches from: the connection settings, the shared
//! client template a prepared server profile yields, and its one-use final
//! validation.

pub use host_play::local_state::StateRoot;
pub use host_play::local_state::{
    LocalStateService, ServerRoster, ServerRosterEdit, ServerRosterError, ServerRosterMutation,
    ServerRosterMutationError,
};

#[cfg(feature = "scenario-luau")]
pub use host_play::scenario_luau::{
    FileLaunch, FileOptions, FilePlan, FileRun, FileShotRequest, FileSource,
};

#[cfg(feature = "scenario-luau")]
pub use host_play::mint_live_entries;

mod errors;
#[cfg(feature = "scenario-luau")]
mod file_options;
mod instance;
mod launcher;
mod play;
mod preparation;
mod profile_args;
mod profile_view;
mod progress;
mod vault_passphrase;

pub use errors::{ProfileError, SubmitError};
pub use instance::{acquire_instance, acquire_instance_for, InstancePermit, StateRootLockError};
pub use launcher::{debug_teleport_authorized, ProfileLauncher};
pub(crate) use play::LaunchParts;
pub use play::{
    default_scatter_tile_for, PlayConfig, PlayLaunch, ProfileTemplate, ValidatedProfile,
};
pub use preparation::{
    PreparationCompletion, PreparationJob, ProfilePreparation, ValidationJob, ValidationPending,
};
pub use profile_args::{parse_profile_args, ProfileArgs, ProfileEnv};
pub use profile_view::{BoundProfile, ProfileClass};
pub use progress::{ProgressStage, ProgressUnit, ProgressView};
pub use vault_passphrase::{
    is_removed_passphrase_flag, obtain_passphrase, removed_passphrase_flag_error,
    warn_legacy_passphrase_env, Passphrase, PassphraseError, PassphraseMode, UnlockError,
    UnlockStage,
};
pub(crate) use vault_passphrase::{open_vault_typed, reset_vault};

#[cfg(feature = "scenario-luau")]
pub use file_options::parse_file_options;
