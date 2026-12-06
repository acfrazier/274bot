use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use api::identity::RequestId;
use api::local_state::StoreVersion;

use super::super::Retry;
use crate::servers::{LaunchProfile, Servers};

pub(crate) const DOMAIN: &str = "servers";
pub(crate) const SEEN_PRESET_SCHEMA: &str =
    "CREATE TABLE IF NOT EXISTS seen_preset (key TEXT PRIMARY KEY) STRICT, WITHOUT ROWID;";

pub(crate) const SCHEMA: &str = "
CREATE TABLE server_profile (
    name_key TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    position INTEGER NOT NULL UNIQUE CHECK (position >= 0),
    revision INTEGER NOT NULL CHECK (revision IN (274, 289, 377)),
    transport TEXT NOT NULL CHECK (transport IN ('tcp', 'wss')),
    login_key BLOB NOT NULL,
    vault TEXT NOT NULL COLLATE NOCASE UNIQUE,
    members INTEGER CHECK (members IN (0, 1)),
    plaintext INTEGER NOT NULL CHECK (plaintext IN (0, 1))
) STRICT;
CREATE TABLE server_world (
    profile TEXT NOT NULL REFERENCES server_profile(name_key),
    position INTEGER NOT NULL CHECK (position >= 0),
    number INTEGER NOT NULL CHECK (number BETWEEN 1 AND 65535),
    host TEXT NOT NULL,
    port INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    node_id INTEGER NOT NULL CHECK (node_id > 0),
    asset_host TEXT NOT NULL,
    asset_port INTEGER NOT NULL CHECK (asset_port BETWEEN 1 AND 65535),
    PRIMARY KEY (profile, position),
    UNIQUE (profile, number)
) STRICT, WITHOUT ROWID;
";

/// An immutable, versioned launch roster shared by selection and bound Play.
#[derive(Clone, Debug)]

pub struct ServerRoster {
    pub(crate) version: StoreVersion,
    pub(crate) servers: Arc<Servers>,
}

impl ServerRoster {
    /// The validated saved roster, without additions from the preset catalog.
    pub fn servers(&self) -> &Servers {
        &self.servers
    }

    /// The durable version future roster edits must check before replacement.
    pub fn version(&self) -> StoreVersion {
        self.version
    }
}

/// A pending or refused launch roster. No refusal selects default profiles.
#[derive(Clone, Debug, thiserror::Error)]
pub enum ServerRosterError {
    /// The writer has not yet published its first durable snapshot.
    #[error("Server profiles are still loading")]
    NotReady,
    /// The source or database could not supply a complete validated roster.
    #[error("{0}")]
    Refused(String),
}

/// One requested mutation to the root-wide saved server roster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerRosterEdit {
    /// Add a new custom server profile to the end of the roster.
    Add(LaunchProfile),
    /// Add a named preset from the shipped catalog through the same checks.
    AddPreset(String),
    /// Replace the existing profile matching `target` (case-insensitive),
    /// preserving its roster position.
    Edit {
        target: String,
        profile: LaunchProfile,
    },
    /// Remove the existing profile matching `target` (case-insensitive).
    /// Any S8 vault binding and profile rows for that server are preserved.
    Remove { target: String },
}

impl ServerRosterEdit {
    pub fn action_label(&self) -> &'static str {
        match self {
            Self::Add(_) => "add",
            Self::AddPreset(_) => "add-preset",
            Self::Edit { .. } => "edit",
            Self::Remove { .. } => "remove",
        }
    }

    pub fn target_label(&self) -> &str {
        match self {
            Self::Add(profile) => &profile.name,
            Self::AddPreset(name) => name,
            Self::Edit { target, .. } | Self::Remove { target } => target,
        }
    }
}

/// Why a server roster edit was refused before commit.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ServerRosterMutationError {
    /// Another write changed the roster since the version this edit expected.
    #[error(
        "Server roster changed before this edit ran (expected version {}, found version {}). \
         Reload the roster and retry.",
        expected.get(),
        found.get()
    )]
    Conflict {
        expected: StoreVersion,
        found: StoreVersion,
    },
    /// The named server profile or shipped preset does not exist.
    #[error("{0}")]
    NotFound(String),
    /// The resulting roster failed `Servers::validate`.
    #[error("Invalid server roster: {0}")]
    Validation(String),
    /// S8 server-to-vault binding enforcement refused the edit.
    #[error("{0}")]
    Binding(String),
    /// The resulting roster exceeded the SQLite row or transaction page bound.
    #[error("{0}")]
    Capacity(String),
    /// The local-state service could not complete the edit.
    #[error("{0}")]
    Unavailable(String),
}

pub(crate) type ServerMutationOutcome =
    Result<(StoreVersion, ServerRoster), (ServerRosterMutationError, Option<ServerRoster>)>;

/// Non-blocking handle for one submitted server roster mutation.
/// Frame and slot threads poll [`Self::try_take`]; startup/CLI/test callers
/// may wait with [`Self::wait`].
pub struct ServerRosterMutation {
    pub(crate) request: RequestId,
    pub(crate) rx: mpsc::Receiver<Result<ServerRoster, ServerRosterMutationError>>,
}

impl ServerRosterMutation {
    /// The host request identity minted for this mutation.
    pub fn request(&self) -> RequestId {
        self.request
    }

    /// Poll for completion without blocking the caller thread.
    pub fn try_take(&self) -> Option<Result<ServerRoster, ServerRosterMutationError>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(
                ServerRosterMutationError::Unavailable("The state service has stopped".into()),
            )),
        }
    }

    /// Wait on a startup/control/CLI thread, never on a frame or slot thread.
    pub fn wait(&self, timeout: Duration) -> Result<ServerRoster, ServerRosterMutationError> {
        match self.rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(ServerRosterMutationError::Unavailable(
                "Timed out waiting for the server roster edit".into(),
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(
                ServerRosterMutationError::Unavailable("The state service has stopped".into()),
            ),
        }
    }
}

pub(crate) struct ServerEditJob {
    pub(crate) request: RequestId,
    pub(crate) expected: StoreVersion,
    pub(crate) edit: ServerRosterEdit,
    pub(crate) retry: Retry,
    pub(crate) reply: mpsc::SyncSender<Result<ServerRoster, ServerRosterMutationError>>,
}

impl ServerEditJob {
    pub(crate) fn fail(&self, detail: impl Into<String>) {
        let _ = self
            .reply
            .try_send(Err(ServerRosterMutationError::Unavailable(detail.into())));
    }
}

#[derive(Default)]
pub(crate) struct ServerState {
    pub(crate) snapshot: Option<ServerRoster>,
    pub(crate) refusal: Option<ServerRosterError>,
    pub(crate) queued: bool,
    pub(crate) retry: Retry,
    pub(crate) edits: VecDeque<ServerEditJob>,
}

impl ServerState {
    pub(crate) fn reject(&mut self, detail: impl Into<String>) {
        self.snapshot = None;
        self.queued = false;
        self.refusal = Some(ServerRosterError::Refused(detail.into()));
    }

    pub(crate) fn abandon(&mut self) {
        for job in self.edits.drain(..) {
            job.fail("The state service has stopped");
        }
    }
}
