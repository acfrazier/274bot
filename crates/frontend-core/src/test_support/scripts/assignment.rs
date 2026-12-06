//! Script assignment fixtures: the newtype panel and TUI tests save and
//! compare, and the seam helpers that write them.

use std::path::Path;

use crate::scripts::{CompiledCardId, Scripts};
use crate::session::OperatorSession;

use super::super::VaultFixture;

/// A script assignment a test saves with
/// [`Scripts::persist_assignment`]: the catalog card, file, compiled card or
/// missing file a profile last ran. Panel and TUI tests never name the vault
/// crate; the assignment they compare and save is this newtype.
#[derive(Debug, PartialEq, Eq)]
pub struct Assignment {
    assignment: vault::ScriptAssignment,
}

impl Assignment {
    /// A catalog assignment for `name`.
    pub fn catalog(name: &str) -> Self {
        Self {
            assignment: vault::ScriptAssignment {
                source_kind: "catalog".into(),
                identity: name.into(),
                display_name: name.into(),
                unavailable: None,
            },
        }
    }

    /// A file assignment with an explicit stored identity.
    pub fn file(identity: &str, display_name: &str) -> Self {
        Self {
            assignment: vault::ScriptAssignment {
                source_kind: "file".into(),
                identity: identity.into(),
                display_name: display_name.into(),
                unavailable: None,
            },
        }
    }

    /// A compiled-card assignment.
    pub fn compiled(id: CompiledCardId) -> Self {
        Self {
            assignment: script::compiled_assignment(id.to_script()),
        }
    }

    /// A missing-file assignment that stays present with `reason`.
    pub fn missing_file(path: &Path, display_name: &str, reason: &str) -> Self {
        Self {
            assignment: script::missing_file_assignment(path, display_name, reason),
        }
    }

    /// Wrap a seam assignment (frontend-core-internal plumbing).
    pub(crate) fn from_assignment(assignment: vault::ScriptAssignment) -> Self {
        Self { assignment }
    }

    /// The seam assignment (frontend-core-internal plumbing).
    pub(crate) fn into_assignment(self) -> vault::ScriptAssignment {
        self.assignment
    }

    /// The stored kind (`catalog`, `file`, `builtin` or `compiled`).
    pub fn source_kind(&self) -> &str {
        &self.assignment.source_kind
    }

    /// The canonical identity: register name, stored file path or id.
    pub fn identity(&self) -> &str {
        &self.assignment.identity
    }

    /// The picker label (never used to look a card up).
    pub fn display_name(&self) -> &str {
        &self.assignment.display_name
    }

    /// Why the stored identity cannot currently resolve, if any.
    pub fn unavailable(&self) -> Option<&str> {
        self.assignment.unavailable.as_deref()
    }

    /// The persistence key.
    pub fn key(&self) -> String {
        self.assignment.key()
    }
}

impl VaultFixture {
    /// `username`'s saved assignment, as the heading shows it (tests).
    pub fn assignment_of(&self, username: &str) -> Option<Assignment> {
        self.vault
            .get(username)
            .and_then(|profile| profile.settings.script_assignment.clone())
            .map(Assignment::from_assignment)
    }
}

impl Scripts {
    /// Save `profile`'s last successful assignment from a test fixture
    /// (tests). The vault conversion stays inside frontend-core.
    pub fn persist_test_assignment<Io>(
        &mut self,
        core: &mut OperatorSession<Io>,
        profile: &str,
        assignment: Assignment,
    ) -> bool {
        self.persist_assignment(core, profile, assignment.into_assignment())
    }

    /// `profile`'s last successful assignment as a test fixture (tests).
    pub fn test_assignment<Io>(core: &OperatorSession<Io>, profile: &str) -> Option<Assignment> {
        Self::profile_assignment(core, profile).map(Assignment::from_assignment)
    }
}

#[cfg(feature = "js")]
/// Save the library card's assignment on `profile`: false when the card is
/// missing or the write refuses (tests).
pub fn assign_loaded<Io>(
    scripts: &mut Scripts,
    core: &mut OperatorSession<Io>,
    profile: &str,
    source: crate::scripts::CardSource,
    lookup: &str,
) -> bool {
    let Some(card) = scripts.card_snapshot(source, lookup) else {
        return false;
    };
    scripts.persist_assignment(core, profile, card.assignment().into_assignment())
}

/// Save a compiled card's assignment on `profile`: false when the write
/// refuses (tests).
pub fn assign_compiled<Io>(
    scripts: &mut Scripts,
    core: &mut OperatorSession<Io>,
    profile: &str,
    id: CompiledCardId,
) -> bool {
    scripts.persist_assignment(core, profile, Assignment::compiled(id).into_assignment())
}

/// A compiled card's persistence identity key (tests).
pub fn compiled_identity_key(id: CompiledCardId) -> String {
    script::compiled_identity_key(id.to_script())
}
