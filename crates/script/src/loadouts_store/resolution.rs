//! Resolution of a saved loadout name (script and compat settings) to its row.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadoutResolutionError {
    NoLoadouts {
        requested: String,
    },
    Unknown {
        requested: String,
        available: Vec<String>,
    },
    Ambiguous {
        requested: String,
        matching: Vec<String>,
        available: Vec<String>,
    },
}

impl std::fmt::Display for LoadoutResolutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoLoadouts { requested } => write!(
                f,
                "The saved loadout setting {requested:?} cannot select a loadout because no loadouts exist. Available loadouts: []"
            ),
            Self::Unknown {
                requested,
                available,
            } => write!(
                f,
                "The saved loadout setting {requested:?} does not match a loadout. Available loadouts: {available:?}"
            ),
            Self::Ambiguous {
                requested,
                matching,
                available,
            } => write!(
                f,
                "The saved loadout setting {requested:?} is ambiguous after trimming and ignoring ASCII case. Matching loadouts: {matching:?}. Available loadouts: {available:?}"
            ),
        }
    }
}

impl std::error::Error for LoadoutResolutionError {}

/// Resolve the saved script setting without changing exact Quester Path lookup.
/// Exact names win; blank uses the first row; other names need one unique
/// trimmed, ASCII case-insensitive match.
pub fn resolve_script_loadout<'a>(
    rows: &'a [Loadout],
    wanted: &str,
) -> Result<&'a Loadout, LoadoutResolutionError> {
    if rows.is_empty() {
        return Err(LoadoutResolutionError::NoLoadouts {
            requested: wanted.to_string(),
        });
    }

    if let Some(row) = rows.iter().find(|row| row.name == wanted) {
        return Ok(row);
    }
    let trimmed = wanted.trim();
    if trimmed.is_empty() {
        return rows
            .first()
            .ok_or_else(|| LoadoutResolutionError::NoLoadouts {
                requested: wanted.to_string(),
            });
    }
    unique_trimmed_match(rows, wanted, trimmed)
}

/// The one row whose trimmed name equals `trimmed` ignoring ASCII case. None
/// is `Unknown`, and several are `Ambiguous`.
fn unique_trimmed_match<'a>(
    rows: &'a [Loadout],
    wanted: &str,
    trimmed: &str,
) -> Result<&'a Loadout, LoadoutResolutionError> {
    let mut matching = rows
        .iter()
        .filter(|row| row.name.trim().eq_ignore_ascii_case(trimmed));
    let Some(row) = matching.next() else {
        return Err(LoadoutResolutionError::Unknown {
            requested: wanted.to_string(),
            available: available_names(rows),
        });
    };
    if matching.next().is_some() {
        return Err(LoadoutResolutionError::Ambiguous {
            requested: wanted.to_string(),
            matching: matching_names(rows, trimmed),
            available: available_names(rows),
        });
    }
    Ok(row)
}

/// Every saved loadout name, in row order.
fn available_names(rows: &[Loadout]) -> Vec<String> {
    rows.iter().map(|row| row.name.clone()).collect()
}

/// The saved loadout names whose trimmed form equals `trimmed` ignoring ASCII case.
fn matching_names(rows: &[Loadout], trimmed: &str) -> Vec<String> {
    rows.iter()
        .filter(|row| row.name.trim().eq_ignore_ascii_case(trimmed))
        .map(|row| row.name.clone())
        .collect()
}

/// Resolve a configured `loadout` field; scripts without that setting are not
/// made dependent on operator loadouts.
pub fn resolve_script_loadout_setting<'a>(
    rows: &'a [Loadout],
    wanted: Option<&str>,
) -> Result<Option<&'a Loadout>, LoadoutResolutionError> {
    wanted
        .map(|wanted| resolve_script_loadout(rows, wanted))
        .transpose()
}
/// Resolve the compat JS loadout setting. A blank setting keeps the first
/// saved row when one exists, but an empty store means no selection so the
/// script can use its own defaults. Explicit names retain strict resolution.
pub fn resolve_compat_script_loadout_setting<'a>(
    rows: &'a [Loadout],
    wanted: Option<&str>,
) -> Result<Option<&'a Loadout>, LoadoutResolutionError> {
    if rows.is_empty() && wanted.is_some_and(|wanted| wanted.trim().is_empty()) {
        return Ok(None);
    }
    resolve_script_loadout_setting(rows, wanted)
}

/// Exact case-sensitive lookup for Quester Path loadout names.
pub(crate) fn select_loadout<'a>(
    rows: impl IntoIterator<Item = &'a Loadout>,
    wanted: &str,
) -> Option<&'a Loadout> {
    rows.into_iter().find(|row| row.name == wanted)
}
