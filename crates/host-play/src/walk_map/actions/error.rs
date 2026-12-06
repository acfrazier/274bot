use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionError {
    NoSelection,
    Blocked,
    NoOrigin,
    OriginNotStandable,
    NoFocus,
    Stale,
    NoNavigation,
    NoPath,
    SearchIncomplete {
        detail: String,
    },
    /// `zones` is `None` on a pack without a zone table.
    BlockedByZones {
        zones: Option<BlockedZones>,
    },
    InsufficientItems {
        detail: String,
    },
    RiskRefused {
        refusal: script::native::WalkRefusal,
        detail: String,
    },
    MembersOnly,
    Unauthorized,
    WrongAction,
    InvalidCoordinates,
    RunningScript,
}
impl ActionError {
    /// The whole text of a variant that carries no data.
    fn fixed_text(&self) -> Option<&'static str> {
        match self {
            Self::NoSelection => Some("Select a map destination first"),
            Self::Blocked => Some("No walkable tile within radius 16 (or no proven POI stand)"),
            Self::NoOrigin => Some("Walk/Teleport unavailable: no observed player"),
            Self::OriginNotStandable => {
                Some("Walk unavailable: observed player tile is not standable")
            }
            Self::NoFocus => Some("Walk/Teleport unavailable: no focused running slot"),
            Self::Stale => Some("Map selection expired: nav identity or map binding changed"),
            Self::NoNavigation => Some("Navigation unavailable"),
            Self::NoPath => Some("No path to the selected destination with these routing options"),
            _ => self.fixed_text_rest(),
        }
    }

    /// The fixed text of the variants [`Self::fixed_text`] does not name directly.
    fn fixed_text_rest(&self) -> Option<&'static str> {
        match self {
            Self::BlockedByZones { zones: None } => Some(
                "No path without crossing a danger zone; tick \"Route through danger zones\" to walk anyway",
            ),
            Self::MembersOnly => Some("This route requires a members' world"),
            Self::Unauthorized => Some("Debug Teleport requires a local loopback engine target"),
            Self::WrongAction => Some("Map confirmation has a different action"),
            Self::InvalidCoordinates => Some("Enter x,z,plane (plane 0–3)"),
            Self::RunningScript => Some("running a script (stop the script to include it)"),
            _ => None,
        }
    }
}
impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(text) = self.fixed_text() {
            return f.write_str(text);
        }
        match self {
            Self::SearchIncomplete { detail } => write!(f, "Route search incomplete: {detail}"),
            Self::BlockedByZones { zones: Some(zones) } => {
                f.write_str("blocked by danger zones: ")?;
                for (index, item) in zones.items.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    f.write_str(item)?;
                }
                f.write_str("; tick \"Route through danger zones\" to walk anyway")
            }
            Self::InsufficientItems { detail } => {
                write!(f, "Insufficient route supplies: {detail}")
            }
            Self::RiskRefused { detail, .. } => f.write_str(detail),
            _ => Ok(()),
        }
    }
}
impl ActionError {
    /// The short reason a bulk report names for a slot this refused.
    pub fn short(&self) -> &'static str {
        match self {
            Self::NoSelection => "no destination selected",
            Self::Blocked => "destination blocked",
            Self::NoOrigin => "no position yet",
            Self::OriginNotStandable => "standing on a blocked tile",
            Self::NoFocus => "not logged in",
            Self::Stale => "stale",
            Self::NoNavigation => "navigation unavailable",
            Self::NoPath => "no path",
            _ => self.short_rest(),
        }
    }

    /// The short reasons of the variants [`Self::short`] does not name directly.
    fn short_rest(&self) -> &'static str {
        match self {
            Self::SearchIncomplete { .. } => "route search incomplete",
            Self::BlockedByZones { .. } => "blocked by danger zones",
            Self::InsufficientItems { .. } => "insufficient route supplies",
            Self::RiskRefused { .. } => "walk risk refused",
            Self::MembersOnly => "members-only path",
            Self::Unauthorized => "not authorised",
            Self::WrongAction => "wrong action",
            Self::InvalidCoordinates => "invalid coordinates",
            Self::RunningScript => "running a script",
            _ => unreachable!("short names every unit variant before delegating"),
        }
    }

    /// The variant name, with none of its payload: what the walk receipts
    /// (`refused=`, `reason=`) print. The payload text belongs to
    /// [`Self::detail_items`], written once by [`WalkRequest::run`].
    pub fn log_tag(&self) -> &'static str {
        match self {
            Self::NoSelection => "NoSelection",
            Self::Blocked => "Blocked",
            Self::NoOrigin => "NoOrigin",
            Self::OriginNotStandable => "OriginNotStandable",
            Self::NoFocus => "NoFocus",
            Self::Stale => "Stale",
            Self::NoNavigation => "NoNavigation",
            Self::NoPath => "NoPath",
            _ => self.log_tag_rest(),
        }
    }

    /// The tags of the variants [`Self::log_tag`] does not name directly.
    fn log_tag_rest(&self) -> &'static str {
        match self {
            Self::SearchIncomplete { .. } => "SearchIncomplete",
            Self::BlockedByZones { .. } => "BlockedByZones",
            Self::InsufficientItems { .. } => "InsufficientItems",
            Self::RiskRefused { .. } => "RiskRefused",
            Self::MembersOnly => "MembersOnly",
            Self::Unauthorized => "Unauthorized",
            Self::WrongAction => "WrongAction",
            Self::InvalidCoordinates => "InvalidCoordinates",
            Self::RunningScript => "RunningScript",
            _ => unreachable!("log_tag names every unit variant before delegating"),
        }
    }

    /// The operator-facing text: the cause and the count, at most
    /// [`api::hostlog::SUMMARY_CHARS`] characters, on one line. [`Display`]
    /// stays the whole text (scripts read it); this is what a front end shows.
    ///
    /// [`Display`]: fmt::Display
    pub fn summary(&self) -> Cow<'static, str> {
        use api::hostlog::{cut_chars, SUMMARY_CHARS};
        if let Some(text) = self.fixed_text() {
            return Cow::Borrowed(text);
        }
        let text = match self {
            Self::BlockedByZones { zones: Some(zones) } => format!(
                "Blocked by {} danger zone{}; tick \"Route through danger zones\" to walk anyway",
                zones.count(),
                if zones.count() == 1 { "" } else { "s" },
            ),
            Self::RiskRefused { refusal, .. } => format!("Walk refused: {refusal}"),
            Self::SearchIncomplete { .. } | Self::InsufficientItems { .. } => self.to_string(),
            _ => String::new(),
        };
        Cow::Owned(cut_chars(&single_line(&text), SUMMARY_CHARS).into_owned())
    }

    /// What the summary leaves out, to be logged once: every blocking zone,
    /// or the whole text when the summary cut it. Empty when the summary
    /// says everything.
    pub fn detail_items(&self) -> Vec<String> {
        match self {
            Self::BlockedByZones { zones: Some(zones) } => zones.items.clone(),
            Self::SearchIncomplete { .. }
            | Self::InsufficientItems { .. }
            | Self::RiskRefused { .. } => {
                let full = self.to_string();
                if self.summary() == single_line(&full) {
                    Vec::new()
                } else {
                    vec![full]
                }
            }
            _ => Vec::new(),
        }
    }
}

/// `text` with each line break or tab as one space.
fn single_line(text: &str) -> Cow<'_, str> {
    if text.contains(['\n', '\r', '\t']) {
        Cow::Owned(text.replace(['\n', '\r', '\t'], " "))
    } else {
        Cow::Borrowed(text)
    }
}
impl std::error::Error for ActionError {}
