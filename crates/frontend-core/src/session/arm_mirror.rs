//! The arm mirror a profile write applies: what a running slot learns once
//! the write is durable. Each write delivers its own setting unless a later
//! write with the same setting replaces it.

use super::*;
use crate::scripts::LiveSettings;
use vault::RandomEventPolicy;

#[derive(PartialEq)]
pub struct ArmMirror(pub(super) ArmMirrorKind);

impl std::fmt::Debug for ArmMirror {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.0, f)
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum ArmMirrorKind {
    /// No live effect.
    None,
    /// Signals the script coordinator after the profile assignment is durable.
    ScriptAssignment,
    AutoLogin(bool),
    Guardian {
        random_events: bool,
        lamp_skill: String,
        lamp_auto: bool,
    },
    RandomEventPolicy {
        event: String,
        policy: RandomEventPolicy,
    },
    /// The Cure poison setting's post-write mirror.
    Survival {
        new: crate::profile_draft::CurePoison,
    },
    /// Memory mode (`ProfileSettings.lowmem`), applied at the next handshake; a
    /// failed write restores the durable value.
    Memory(bool),
    /// Handshake-time settings (password, world) for the next login, and
    /// the whole bag for the run captured at edit time when the save
    /// changed its profile-global settings (the clue duel partner).
    Remember(Option<LiveSettings>),
    /// A card's parameters: posted to the run captured at edit time, if
    /// any, and reported through [`OperatorSession::take_settings_writes`].
    ScriptSettings {
        /// The card's identity key (its bag in the profile).
        card: String,
        live: Option<LiveSettings>,
    },
    /// Native drafts are prepared off-pump before staging or writing the row.
    NativeSettings {
        id: script::CompiledId,
        bag: Arc<serde_json::Map<String, serde_json::Value>>,
        live: Option<LiveSettings>,
        /// Only an accepted unassigned-target copy originates assignment intent.
        assign: bool,
    },
}

impl ArmMirror {
    pub fn none() -> Self {
        Self(ArmMirrorKind::None)
    }

    pub(crate) fn script_assignment() -> Self {
        Self(ArmMirrorKind::ScriptAssignment)
    }

    pub fn auto_login(on: bool) -> Self {
        Self(ArmMirrorKind::AutoLogin(on))
    }

    pub fn guardian(random: &GuardianRandom) -> Self {
        Self(ArmMirrorKind::Guardian {
            random_events: random.random_events,
            lamp_skill: random.lamp_skill.clone(),
            lamp_auto: random.lamp_auto,
        })
    }

    pub fn random_event_policy(event: String, policy: crate::GuardianPolicy) -> Self {
        let policy = policy.to_vault();
        Self(ArmMirrorKind::RandomEventPolicy { event, policy })
    }

    pub fn survival(new: crate::CurePoison) -> Self {
        Self(ArmMirrorKind::Survival { new })
    }

    pub fn memory(lowmem: bool) -> Self {
        Self(ArmMirrorKind::Memory(lowmem))
    }

    pub fn remember(live: Option<LiveSettings>) -> Self {
        Self(ArmMirrorKind::Remember(live))
    }

    pub fn script_settings(card: String, live: Option<LiveSettings>) -> Self {
        Self(ArmMirrorKind::ScriptSettings { card, live })
    }
    pub(crate) fn script_settings_identity(&self) -> Option<String> {
        match &self.0 {
            ArmMirrorKind::ScriptSettings { card, .. } => Some(card.clone()),
            ArmMirrorKind::NativeSettings { id, .. } => Some(script::compiled_identity_key(*id)),
            _ => None,
        }
    }

    pub fn native_settings(
        id: crate::scripts::CompiledCardId,
        bag: Arc<serde_json::Map<String, serde_json::Value>>,
        live: Option<LiveSettings>,
        assign: bool,
    ) -> Self {
        let id = id.to_script();
        Self(ArmMirrorKind::NativeSettings {
            id,
            bag,
            live,
            assign,
        })
    }

    pub(crate) fn is_native_settings(&self) -> bool {
        matches!(&self.0, ArmMirrorKind::NativeSettings { .. })
    }

    /// Whether this mirror, committed with `earlier`, supersedes it: the same
    /// setting replaces it, and a profile save replaces earlier handshake settings
    /// and partner (it captured the current run).
    pub(super) fn replaces(&self, earlier: &Self) -> bool {
        match (&self.0, &earlier.0) {
            (ArmMirrorKind::AutoLogin(_), ArmMirrorKind::AutoLogin(_))
            | (ArmMirrorKind::Guardian { .. }, ArmMirrorKind::Guardian { .. })
            | (ArmMirrorKind::Survival { .. }, ArmMirrorKind::Survival { .. })
            | (ArmMirrorKind::Remember(_), ArmMirrorKind::Remember(_))
            | (ArmMirrorKind::Memory(_), ArmMirrorKind::Memory(_))
            | (ArmMirrorKind::ScriptAssignment, ArmMirrorKind::ScriptAssignment) => true,
            (
                ArmMirrorKind::RandomEventPolicy { event: later, .. },
                ArmMirrorKind::RandomEventPolicy { event, .. },
            ) => later == event,
            (
                ArmMirrorKind::ScriptSettings { card: later, .. },
                ArmMirrorKind::ScriptSettings { card, .. },
            ) => later == card,
            _ => false,
        }
    }
}
