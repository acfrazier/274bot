//! Value types of the operator session: queued removals and spawns, the
//! observed transitions, selection and removal reports, script-start
//! settlements, the arm mirror a write applies, and the memory notice.

use super::*;
use crate::scripts::{LiveSettings, SettingsResult};
use host::{FrameBuf, SlotInput};
use host_play::SlotArm;
use vault::RandomEventPolicy;

/// A removal is owned by the exact arm that received its clean-logout
/// request. `io` stays here while that worker drains so re-adding the member
/// reattaches the same surface devices without a second client lifetime.
pub(super) struct PendingRemoval<Io> {
    pub(super) started: Instant,
    pub(super) arm: Arc<SlotArm>,
    pub(super) io: Option<Io>,
    pub(super) op: OperationId,
}

/// A spawn queued while the previous worker of the same name is still stopping.
/// Its surface IO stays in `slots`; a later Log in replaces the arm.
pub(super) struct DeferredSpawn {
    pub(super) profile: Profile,
    pub(super) input: Option<Arc<SlotInput>>,
    pub(super) mailbox: Option<Arc<FrameBuf>>,
    pub(super) arm: Option<Arc<SlotArm>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransitionKind {
    SlotUp,
    LoginError,
    Ingame,
    Scene,
    Welcome,
    WelcomeFailure,
}

/// One observed status change since the previous poll.
#[derive(Debug, PartialEq, Eq)]
pub struct Transition {
    kind: TransitionKind,
    error: Option<String>,
    state: Option<i32>,
    text: Option<String>,
}

impl Transition {
    pub const SLOT_UP: Self = Self {
        kind: TransitionKind::SlotUp,
        error: None,
        state: None,
        text: None,
    };
    pub const INGAME: Self = Self {
        kind: TransitionKind::Ingame,
        error: None,
        state: None,
        text: None,
    };

    /// Scene-state change.
    pub fn scene(state: i32) -> Self {
        Self {
            kind: TransitionKind::Scene,
            error: None,
            state: Some(state),
            text: None,
        }
    }

    /// Login error text.
    pub fn login_error(error: impl Into<String>) -> Self {
        Self {
            kind: TransitionKind::LoginError,
            error: Some(error.into()),
            state: None,
            text: None,
        }
    }

    /// Welcome-modal line.
    pub fn welcome(text: impl Into<String>) -> Self {
        Self {
            kind: TransitionKind::Welcome,
            error: None,
            state: None,
            text: Some(text.into()),
        }
    }

    /// Welcome-modal dismiss failure.
    pub fn welcome_failure(error: impl Into<String>) -> Self {
        Self {
            kind: TransitionKind::WelcomeFailure,
            error: Some(error.into()),
            state: None,
            text: None,
        }
    }

    pub(crate) fn kind(&self) -> TransitionKind {
        self.kind
    }

    /// Login or welcome-failure text, when this carries one.
    pub fn error(&self) -> Option<&str> {
        match self.kind {
            TransitionKind::LoginError | TransitionKind::WelcomeFailure => self.error.as_deref(),
            _ => None,
        }
    }

    /// Scene state, when this is a scene change.
    pub fn state(&self) -> Option<i32> {
        self.state
    }

    /// Welcome line, when this is a welcome.
    pub fn text(&self) -> Option<&str> {
        match self.kind {
            TransitionKind::Welcome => self.text.as_deref(),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct SlotTransition {
    pub(crate) slot: String,
    pub(crate) transition: Transition,
}

impl SlotTransition {
    /// The slot that changed.
    pub fn slot(&self) -> &str {
        &self.slot
    }

    /// What changed.
    pub fn transition(&self) -> &Transition {
        &self.transition
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionKind {
    Unchanged,
    Changed,
}

/// Selection change result. `previous` is the bot that lost selection.
#[derive(Debug, PartialEq, Eq)]
pub struct Selection {
    kind: SelectionKind,
    previous: Option<String>,
}

impl Selection {
    pub const UNCHANGED: Self = Self {
        kind: SelectionKind::Unchanged,
        previous: None,
    };

    pub(crate) fn changed(previous: Option<String>) -> Self {
        Self {
            kind: SelectionKind::Changed,
            previous,
        }
    }

    /// Whether selection stayed the same.
    pub fn is_unchanged(&self) -> bool {
        self.kind == SelectionKind::Unchanged
    }

    /// The bot that lost selection, when selection changed.
    pub fn previous(&self) -> Option<&str> {
        match self.kind {
            SelectionKind::Changed => self.previous.as_deref(),
            SelectionKind::Unchanged => None,
        }
    }
}

/// What a removal did to the selection.
#[derive(Debug, PartialEq, Eq)]
pub struct Removal {
    pub(crate) op: OperationId,
    /// The removed member was selected and its neighbour is now selected.
    pub(crate) reselected: Option<String>,
    /// The removed member was selected and no member remains to select.
    pub(crate) selection_cleared: bool,
}

impl Removal {
    /// The removal's operation.
    pub fn op(&self) -> OperationId {
        self.op
    }

    /// The neighbour now selected, when the removed member was selected.
    pub fn reselected(&self) -> Option<&str> {
        self.reselected.as_deref()
    }

    /// Whether the removed member was selected and no member remains.
    pub fn selection_cleared(&self) -> bool {
        self.selection_cleared
    }
}

pub(super) enum ScriptStartKind {
    Compiled {
        id: script::CompiledId,
        bag: serde_json::Map<String, serde_json::Value>,
    },
    #[cfg(feature = "js")]
    Load {
        js: String,
        checked: script_js::CheckedLoad,
        bag: Option<serde_json::Map<String, serde_json::Value>>,
        siblings: Vec<(String, String)>,
    },
    #[cfg(feature = "luau")]
    Luau {
        source: String,
        bag: Option<serde_json::Map<String, serde_json::Value>>,
    },
}

/// A script Start request. Native configuration/factory preparation and Load
/// isolate setup both settle asynchronously through the host.
pub struct ScriptStart(pub(super) ScriptStartKind);

impl ScriptStart {
    /// Start a compiled card.
    pub fn compiled(
        id: crate::scripts::CompiledCardId,
        bag: serde_json::Map<String, serde_json::Value>,
    ) -> Self {
        let id = id.to_script();
        Self(ScriptStartKind::Compiled { id, bag })
    }

    #[cfg(feature = "js")]
    /// Start a loaded JS/TS card with the checked identity from its
    /// preparation; Start never classifies the execution source again.
    pub fn load(
        js: String,
        checked: script_js::CheckedLoad,
        bag: Option<serde_json::Map<String, serde_json::Value>>,
        siblings: Vec<(String, String)>,
    ) -> Self {
        Self(ScriptStartKind::Load {
            js,
            checked,
            bag,
            siblings,
        })
    }

    #[cfg(feature = "luau")]
    /// Start a Luau file with its already-erased source and resolved settings.
    pub fn luau(source: String, bag: serde_json::Map<String, serde_json::Value>) -> Self {
        Self(ScriptStartKind::Luau {
            source,
            bag: Some(bag),
        })
    }

    pub(crate) fn is_compiled(&self) -> bool {
        matches!(self.0, ScriptStartKind::Compiled { .. })
    }
}

/// A Load Start whose isolate setup settled (or was cancelled by removal:
/// `outcome == None`). Front ends consume these to commit assignments and
/// record load diagnostics.
#[derive(Debug, PartialEq, Eq)]
pub struct StartSettled {
    pub(crate) slot: String,
    pub(crate) op: OperationId,
    pub(crate) outcome: Option<script::StartOutcome>,
}

impl StartSettled {
    /// The slot whose Start settled.
    pub fn slot(&self) -> &str {
        &self.slot
    }

    /// The Start operation.
    pub fn op(&self) -> OperationId {
        self.op
    }

    /// Isolate setup outcome, or `None` if removal cancelled it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn outcome(&self) -> Option<&script::StartOutcome> {
        self.outcome.as_ref()
    }
}

/// What a running slot learns once a profile write is durable. Each write delivers
/// its own setting unless a later write with the same setting replaces it.
#[derive(PartialEq)]
pub struct ArmMirror(pub(super) ArmMirrorKind);

/// A script assignment command's profile write after it settles.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ScriptAssignmentWrite {
    pub(super) op: OperationId,
    pub(super) result: SettingsResult,
}

impl ScriptAssignmentWrite {
    pub(crate) fn op(&self) -> OperationId {
        self.op
    }

    pub(crate) fn result(&self) -> &SettingsResult {
        &self.result
    }
}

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

    pub fn guardian(random_events: bool, lamp_skill: String, lamp_auto: bool) -> Self {
        Self(ArmMirrorKind::Guardian {
            random_events,
            lamp_skill,
            lamp_auto,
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

pub(super) struct PendingWrite {
    pub(super) label: &'static str,
    pub(super) mirror: ArmMirror,
    pub(super) member: String,
    pub(super) copy_start_hold: Option<native_settings::NativeCopyHold>,
    pub(super) copy_abandoned: bool,
}

/// The memory mode applied at the last login against the queued setting.
/// Automatic socket reconnects keep that mode; a clean logout permits a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryNotice {
    /// The slot's detail mode as the login handshake sent it.
    pub login_lowmem: bool,
    /// The effective setting for the next handshake (profile or session override).
    pub desired_lowmem: bool,
    /// A Relog-now is in flight: logout issued or its login half queued.
    pub relog_pending: bool,
    /// Whether the slot currently has a connected session to relog.
    pub connected: bool,
    /// The host's handshake gate: a dirty reconnect keeps the applied mode.
    pub login_applies_memory: bool,
}

impl MemoryNotice {
    pub const NEXT_LOGIN_NOTE: &'static str = "The entire memory mode applies at the next login.";

    /// Whether a different mode is queued for the next login.
    pub fn differs(self) -> bool {
        self.login_lowmem != self.desired_lowmem
    }

    pub fn can_relog(self) -> bool {
        self.connected && self.differs() && !self.relog_pending
    }

    pub fn mode_name(lowmem: bool) -> &'static str {
        if lowmem {
            "lowmem"
        } else {
            "highmem"
        }
    }

    /// Shared panel/TUI notice, including the queued action's disabled state.
    pub fn notice_text(self) -> &'static str {
        if self.relog_pending {
            "Relog queued — login follows once logged out."
        } else if !self.connected {
            if !self.login_applies_memory {
                return "Connection dropped — Log in keeps the current mode. Relog after connecting to apply the queued mode.";
            }
            "Applies at the next Log in."
        } else {
            "Applies at the next login. Relog now to apply it."
        }
    }

    /// Applied mode first; a queued setting must never look like a live switch.
    pub fn status_text(lowmem: bool, notice: Option<Self>) -> std::borrow::Cow<'static, str> {
        match notice {
            Some(n) if n.differs() => std::borrow::Cow::Owned(format!(
                "{} ({} {})",
                Self::mode_name(n.login_lowmem),
                if !n.connected && !n.login_applies_memory {
                    "queued"
                } else {
                    "next login"
                },
                Self::mode_name(n.desired_lowmem)
            )),
            Some(n) => std::borrow::Cow::Borrowed(Self::mode_name(n.login_lowmem)),
            None => std::borrow::Cow::Borrowed(Self::mode_name(lowmem)),
        }
    }
}
