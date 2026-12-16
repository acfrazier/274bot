//! Content-derived debugproc and engine-cheat metadata.

use crate::domain::ClientRevision;
use serde::Deserialize;

const MAX_COMMAND_BYTES: usize = 80;

/// An error while loading or decoding the opt-in debug catalog.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DebugCatalogError {
    /// This build embeds no local debug catalog.
    #[error("Debug catalog local data is unavailable")]
    LocalDataUnavailable,
    /// The catalog bytes failed to decode as JSON.
    #[error("{message}")]
    Decode {
        /// The revision whose catalog failed.
        revision: ClientRevision,
        /// The exact decoder message.
        message: std::sync::Arc<str>,
    },
    /// The decoded catalog declares an unsupported schema version.
    #[error("Debug catalog schema mismatch")]
    SchemaMismatch,
}

const DEBUG_ARGUMENT_KINDS: &[&str] = &[
    "int",
    "string",
    "obj",
    "npc",
    "loc",
    "seq",
    "spotanim",
    "interface",
    "stat",
    "varp",
    "inv",
    "idkit",
    "namedobj",
    "coord",
];

/// One positional value accepted by a debug command.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DebugArgument {
    pub name: String,
    pub kind: String,
    pub optional: bool,
}

/// One content debugproc or engine cheat exposed by the DebugPanel.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DebugCommand {
    /// The exact wire token. Content debugprocs retain their `~` prefix.
    pub name: String,
    pub category: String,
    pub description: String,
    pub args: Vec<DebugArgument>,
    pub destructive: bool,
    pub production_only: bool,
}

/// One selected-content name usable by a typed debug argument picker.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DebugName {
    pub id: i32,
    pub alias: String,
    pub name: String,
}

/// Separately loaded catalog; the panel owns its lifetime.
#[derive(Debug)]
pub struct DebugCatalog {
    revision: ClientRevision,
    debug_commands: Vec<DebugCommand>,
    debug_names: std::collections::HashMap<String, Vec<DebugName>>,
    items: Option<std::sync::Arc<crate::game_data::SelectedGameData>>,
}

impl DebugCatalog {
    /// Decode only on explicit Local Debug-tab demand.
    #[cfg(all(
        feature = "debug-catalog",
        feature = "embedded-game-data",
        not(no_local_game_data)
    ))]
    pub fn load(
        revision: ClientRevision,
        items: std::sync::Arc<crate::game_data::SelectedGameData>,
    ) -> Result<Self, DebugCatalogError> {
        let bytes: &[u8] = match revision {
            ClientRevision::R274 => include_bytes!("../data/game-data/274/debug.json"),
            ClientRevision::R289 => include_bytes!("../data/game-data/289/debug.json"),
            #[cfg(not(no_local_game_data_377))]
            ClientRevision::R377 => include_bytes!("../data/game-data/377/debug.json"),
            #[cfg(no_local_game_data_377)]
            ClientRevision::R377 => return Err(DebugCatalogError::LocalDataUnavailable),
        };
        Self::decode(bytes, revision, items)
    }

    #[cfg(all(
        feature = "debug-catalog",
        not(all(feature = "embedded-game-data", not(no_local_game_data)))
    ))]
    pub fn load(
        _revision: ClientRevision,
        _items: std::sync::Arc<crate::game_data::SelectedGameData>,
    ) -> Result<Self, DebugCatalogError> {
        Err(DebugCatalogError::LocalDataUnavailable)
    }

    pub fn decode(
        bytes: &[u8],
        revision: ClientRevision,
        items: std::sync::Arc<crate::game_data::SelectedGameData>,
    ) -> Result<Self, DebugCatalogError> {
        #[derive(Deserialize)]
        struct WireCatalog {
            schema_version: u16,
            #[serde(rename = "revision")]
            _revision: i32,
            debug_commands: Vec<DebugCommand>,
            debug_names: std::collections::HashMap<String, Vec<DebugName>>,
        }

        let catalog: WireCatalog =
            serde_json::from_slice(bytes).map_err(|error| DebugCatalogError::Decode {
                revision,
                message: std::sync::Arc::from(error.to_string()),
            })?;
        if catalog.schema_version != 1 {
            return Err(DebugCatalogError::SchemaMismatch);
        }
        Ok(Self {
            revision,
            debug_commands: catalog.debug_commands,
            debug_names: catalog.debug_names,
            items: Some(items),
        })
    }

    /// The caller-selected client revision used for this catalog.
    pub fn revision(&self) -> ClientRevision {
        self.revision
    }

    pub fn commands(&self) -> &[DebugCommand] {
        &self.debug_commands
    }

    /// Exact identity first, then display names, prefixes and substrings.
    /// Each pass is bounded; only returned rows are copied.
    pub fn search_names(&self, kind: &str, query: &str, limit: usize) -> Vec<DebugName> {
        let kind = kind.trim().to_ascii_lowercase();
        if kind == "obj" || kind == "namedobj" {
            return match self.items.as_ref() {
                Some(items) => search_names(item_name_rows(items), query, limit),
                None => Vec::new(),
            };
        }
        let family = if kind == "varbit" { "varp" } else { &kind };
        let Some(rows) = self.debug_names.get(family) else {
            return Vec::new();
        };
        search_names(
            rows.iter()
                .map(|row| (row.id, row.alias.as_str(), row.name.as_str())),
            query,
            limit,
        )
    }
}

/// The selected items' rows for the name search: id, alias and display
/// name, skipping items without an alias.
fn item_name_rows(
    items: &crate::game_data::SelectedGameData,
) -> impl Iterator<Item = (i32, &str, &str)> + Clone + '_ {
    items.items().iter().filter_map(|item| {
        let alias = item.alias.as_deref()?;
        Some((item.id, alias, item.name.as_deref().unwrap_or(alias)))
    })
}

fn search_names<'a>(
    rows: impl Iterator<Item = (i32, &'a str, &'a str)> + Clone,
    query: &str,
    limit: usize,
) -> Vec<DebugName> {
    let wanted = query.trim();
    if wanted.is_empty() || limit == 0 {
        return Vec::new();
    }
    let needle = wanted.as_bytes();
    let numeric = wanted.parse::<i32>().ok();
    let mut hits = Vec::new();
    for rank in 0..4 {
        for (id, alias, name) in rows.clone() {
            let identity = if alias.eq_ignore_ascii_case(wanted) || numeric == Some(id) {
                IdentityMatch::Exact
            } else if name.eq_ignore_ascii_case(wanted) {
                IdentityMatch::Named
            } else {
                IdentityMatch::Neither
            };
            if rank_matches(rank, identity, alias, name, needle) {
                hits.push(DebugName {
                    id,
                    alias: alias.into(),
                    name: name.into(),
                });
                if hits.len() == limit {
                    return hits;
                }
            }
        }
    }
    hits
}

/// Whether `text` starts with `needle`, ignoring ASCII case.
fn text_starts_with(text: &[u8], needle: &[u8]) -> bool {
    text.get(..needle.len())
        .is_some_and(|s| s.eq_ignore_ascii_case(needle))
}

/// Whether `text` holds `needle`, ignoring ASCII case.
fn text_contains(text: &[u8], needle: &[u8]) -> bool {
    text.windows(needle.len())
        .any(|s| s.eq_ignore_ascii_case(needle))
}

/// How a row's identity matched the query before the rank passes: an
/// exact identity match, a display-name match, or neither.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IdentityMatch {
    Exact,
    Named,
    Neither,
}

/// The search's rank table for one row: 0 exact identity, 1 display
/// name, 2 prefix, 3 substring. Each pass excludes the stronger matches
/// before it, so a row is returned by its weakest true pass only.
fn rank_matches(
    rank: usize,
    identity: IdentityMatch,
    alias: &str,
    name: &str,
    needle: &[u8],
) -> bool {
    match rank {
        0 => identity == IdentityMatch::Exact,
        1 => identity == IdentityMatch::Named,
        2 => {
            identity == IdentityMatch::Neither
                && (text_starts_with(alias.as_bytes(), needle)
                    || text_starts_with(name.as_bytes(), needle))
        }
        _ => {
            identity == IdentityMatch::Neither
                && !text_starts_with(alias.as_bytes(), needle)
                && !text_starts_with(name.as_bytes(), needle)
                && (text_contains(alias.as_bytes(), needle)
                    || text_contains(name.as_bytes(), needle))
        }
    }
}

impl DebugCommand {
    /// Compose the exact cheat body and reject malformed shapes before it can
    /// reach the single existing CLIENT_CHEAT path.
    pub fn format_command(&self, values: &[String]) -> Result<String, String> {
        self.check_wire_name()?;
        self.check_argument_kinds()?;
        if values.len() > self.args.len() {
            return Err(format!(
                "{} expects at most {} argument(s), got {}",
                self.name,
                self.args.len(),
                values.len()
            ));
        }
        let value_count = self.trim_optional_trailing(values);
        self.check_values(values, value_count)?;
        let command = self.compose(values, value_count);
        if command.len() > MAX_COMMAND_BYTES {
            return Err(format!(
                "{} is {} bytes; debug cheats are limited to {} bytes",
                self.name,
                command.len(),
                MAX_COMMAND_BYTES
            ));
        }
        Ok(command)
    }

    /// The wire name exists and carries no control or whitespace character.
    fn check_wire_name(&self) -> Result<(), String> {
        if self.name.is_empty() {
            return Err("debug command has no wire name".to_string());
        }
        if !self.name.is_ascii()
            || self
                .name
                .chars()
                .any(|character| character.is_control() || character.is_whitespace())
        {
            return Err(format!("{} has an invalid wire name", self.name));
        }
        Ok(())
    }

    /// Every declared argument kind is one the catalog accepts.
    fn check_argument_kinds(&self) -> Result<(), String> {
        for argument in &self.args {
            if !DEBUG_ARGUMENT_KINDS.contains(&argument.kind.as_str()) {
                return Err(format!(
                    "{} has unsupported argument kind {}",
                    self.name, argument.kind
                ));
            }
        }
        Ok(())
    }

    /// Drop trailing empty values whose arguments are optional.
    fn trim_optional_trailing(&self, values: &[String]) -> usize {
        let mut value_count = values.len();
        while value_count > 0
            && values[value_count - 1].is_empty()
            && self.args[value_count - 1].optional
        {
            value_count -= 1;
        }
        value_count
    }

    /// Every carried value is a non-empty single ASCII token, and an `int`
    /// argument parses as a signed 32-bit integer.
    fn check_values(&self, values: &[String], value_count: usize) -> Result<(), String> {
        for (index, argument) in self.args.iter().enumerate() {
            if index >= value_count {
                if !argument.optional {
                    return Err(format!(
                        "{} argument {} is required at position {}",
                        self.name,
                        argument.name,
                        index + 1
                    ));
                }
                continue;
            }
            let value = &values[index];
            if value.is_empty() {
                return Err(format!("{} argument {} is empty", self.name, argument.name));
            }
            if !value.is_ascii()
                || value
                    .chars()
                    .any(|character| character.is_control() || character.is_whitespace())
            {
                return Err(format!(
                    "{} argument {} is not a single ASCII token",
                    self.name, argument.name
                ));
            }
            if argument.kind == "int" && value.parse::<i32>().is_err() {
                return Err(format!(
                    "{} argument {} is not a signed 32-bit integer",
                    self.name, argument.name
                ));
            }
        }
        Ok(())
    }

    /// The cheat body: the wire name then each carried value, space joined.
    fn compose(&self, values: &[String], value_count: usize) -> String {
        let mut command = self.name.clone();
        for value in values.iter().take(value_count) {
            command.push(' ');
            command.push_str(value);
        }
        command
    }
}
