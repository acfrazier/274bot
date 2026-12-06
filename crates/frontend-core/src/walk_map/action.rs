use std::fmt;

/// Stable categories for map interaction refusals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkActionErrorKind {
    NoSelection,
    Blocked,
    NoOrigin,
    OriginNotStandable,
    NoFocus,
    Stale,
    NoNavigation,
    NoPath,
    SearchIncomplete,
    BlockedByZones,
    InsufficientItems,
    RiskRefused,
    MembersOnly,
    Unauthorized,
    WrongAction,
    InvalidCoordinates,
    RunningScript,
}

/// Typed error projection for a map command. Details remain formatted by the
/// host so wording and route diagnostics stay identical across frontends.
#[derive(Debug)]
pub struct WalkActionError(host_play::walk_map::ActionError);

impl WalkActionError {
    pub(crate) fn from_host(error: host_play::walk_map::ActionError) -> Self {
        Self(error)
    }

    pub(crate) fn into_host(self) -> host_play::walk_map::ActionError {
        self.0
    }

    /// Stable reason code for UI branching.
    pub fn kind(&self) -> WalkActionErrorKind {
        use host_play::walk_map::ActionError as E;
        match &self.0 {
            E::NoSelection => WalkActionErrorKind::NoSelection,
            E::Blocked => WalkActionErrorKind::Blocked,
            E::NoOrigin => WalkActionErrorKind::NoOrigin,
            E::OriginNotStandable => WalkActionErrorKind::OriginNotStandable,
            E::NoFocus => WalkActionErrorKind::NoFocus,
            E::Stale => WalkActionErrorKind::Stale,
            E::NoNavigation => WalkActionErrorKind::NoNavigation,
            E::NoPath => WalkActionErrorKind::NoPath,
            E::SearchIncomplete { .. } => WalkActionErrorKind::SearchIncomplete,
            refusal => refusal_error_kind(refusal),
        }
    }

    /// Short reason used in group walk reports.
    pub fn short(&self) -> &'static str {
        self.0.short()
    }

    /// Host-supplied diagnostic text for route refusals that carry one. A
    /// zone refusal keeps its zones in typed form instead
    /// ([`host_play::walk_map::BlockedZones`]), logged once by the host.
    pub fn detail(&self) -> Option<&str> {
        use host_play::walk_map::ActionError as E;
        match &self.0 {
            E::SearchIncomplete { detail }
            | E::InsufficientItems { detail }
            | E::RiskRefused { detail, .. } => Some(detail),
            _ => None,
        }
    }

    /// The operator-facing brief: the host's short summary of the refusal.
    /// A refusal with detail (the blocking zones, the whole route text) was
    /// written to the log once by [`host_play::walk_map::WalkRequest::run`],
    /// so the brief only points at it.
    pub fn brief(&self) -> crate::Brief {
        let brief = crate::Brief::new(self.0.summary());
        if self.0.detail_items().is_empty() {
            brief
        } else {
            brief.logged_by_producer()
        }
    }
}

/// The refusal categories a map command error can carry: zone, item and risk
/// refusals first, then the permission and eligibility refusals.
fn refusal_error_kind(error: &host_play::walk_map::ActionError) -> WalkActionErrorKind {
    use host_play::walk_map::ActionError as E;
    match error {
        E::BlockedByZones { .. } => WalkActionErrorKind::BlockedByZones,
        E::InsufficientItems { .. } => WalkActionErrorKind::InsufficientItems,
        E::RiskRefused { .. } => WalkActionErrorKind::RiskRefused,
        E::MembersOnly => WalkActionErrorKind::MembersOnly,
        E::Unauthorized => WalkActionErrorKind::Unauthorized,
        E::WrongAction => WalkActionErrorKind::WrongAction,
        E::InvalidCoordinates => WalkActionErrorKind::InvalidCoordinates,
        E::RunningScript => WalkActionErrorKind::RunningScript,
        // `kind` routes the nine movement and search refusals before here.
        _ => unreachable!("kind routes every non-refusal error before this helper"),
    }
}

impl fmt::Display for WalkActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for WalkActionError {}

/// Walk confirmation or teleport action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkActionKind {
    Walk,
    Teleport,
}

impl WalkActionKind {
    pub(crate) fn to_host(self) -> host_play::walk_map::ActionKind {
        match self {
            Self::Walk => host_play::walk_map::ActionKind::Walk,
            Self::Teleport => host_play::walk_map::ActionKind::Teleport,
        }
    }
}
