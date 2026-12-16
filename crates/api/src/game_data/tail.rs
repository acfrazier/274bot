use super::*;

/// One filtered item row for native editors. `alias` and `id` distinguish
/// equal display names without guessing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemSearchHit {
    pub name: String,
    pub alias: String,
    pub id: i32,
}

impl GameItem {
    /// Primary loadout slot from generated `wear_position`, or none for
    /// appearance-only wearpos values (arms/head/jaw) and unequippable rows.
    pub fn loadout_slot(&self) -> Option<&'static str> {
        WornSlot::from_wearpos(self.wear_position).map(WornSlot::id)
    }

    pub fn is_two_handed(&self) -> bool {
        self.wear_position == WornSlot::RightHand.wearpos()
            && (self.wear_position_2 == WornSlot::LeftHand.wearpos()
                || self.wear_position_3 == WornSlot::LeftHand.wearpos())
    }

    pub fn is_certificate(&self) -> bool {
        self.certificate_template != -1
    }
}

pub(super) fn teleport_key(value: &str) -> String {
    let stripped = strip_color_tags(value);
    let joined = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut lower = joined.trim().to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("cast ") {
        lower = rest.trim().to_string();
    }
    if let Some(rest) = lower.strip_suffix(" teleport") {
        lower = rest.trim().to_string();
    }
    lower
}

fn strip_color_tags(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' {
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == '@') {
                i += rel + 2;
                out.push(' ');
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub(super) fn search_items<'a, I>(items: I, query: &str, limit: usize) -> Vec<ItemSearchHit>
where
    I: Iterator<Item = &'a GameItem>,
{
    let q = query.trim().to_ascii_lowercase();
    items
        .filter(|item| search_item_matches(item, &q))
        .take(limit)
        .map(|item| ItemSearchHit {
            name: item.name.clone().unwrap_or_default(),
            alias: item.alias.clone().unwrap_or_default(),
            id: item.id,
        })
        .collect()
}

fn search_item_matches(item: &GameItem, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let name = item.name.as_deref().unwrap_or("");
    name.to_ascii_lowercase().contains(q)
        || item
            .alias
            .as_deref()
            .is_some_and(|alias| alias.to_ascii_lowercase().contains(q))
        || item.id.to_string() == q
}

/// Decode selected game data from caller-provided local bytes read from `path`.
///
/// `path` is named in any decode diagnostic so the developer can regenerate
/// the file that carried the bytes.
pub fn decode_game_data(
    bytes: &[u8],
    revision: ClientRevision,
    path: &Path,
) -> Result<Arc<SelectedGameData>, GameDataError> {
    preflight_combat_facts_version(bytes)?;
    let data = SelectedGameData::decode(bytes, revision)
        .map_err(|message| decode_error(revision, message, path))?;
    validate_prayer_layout(&data, revision)?;
    Ok(data)
}

/// Decode quest identity facts from caller-provided local bytes.
pub fn decode_quest_identity(bytes: &[u8]) -> Result<(QuestIdentityFacts, u16), FactError> {
    crate::quest_facts::decode(bytes)
}

/// Load one revision exactly once and share it for the process lifetime.
#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
pub fn for_revision(revision: ClientRevision) -> Result<Arc<SelectedGameData>, GameDataError> {
    let (cell, bytes) = match revision {
        ClientRevision::R274 => (&DATA_274, REVISION_274),
        ClientRevision::R289 => (&DATA_289, REVISION_289),
        #[cfg(not(no_local_game_data_377))]
        ClientRevision::R377 => (&DATA_377, REVISION_377),
        #[cfg(no_local_game_data_377)]
        ClientRevision::R377 => return Err(GameDataError::LocalDataUnavailable),
    };
    match cell.get_or_init(|| init_embedded_game_data(bytes, revision)) {
        Ok(data) => Ok(Arc::clone(data)),
        Err(error) => Err(error.clone()),
    }
}

#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
fn init_embedded_game_data(
    bytes: &'static [u8],
    revision: ClientRevision,
) -> Result<Arc<SelectedGameData>, GameDataError> {
    preflight_combat_facts_version(GzDecoder::new(bytes))?;
    let data = SelectedGameData::decode(GzDecoder::new(bytes), revision)
        .map_err(|message| embedded_decode_error(revision, message))?;
    validate_prayer_layout(&data, revision)?;
    Ok(data)
}

/// Local game data is absent in tool-only or toy-scale builds.
#[cfg(not(all(feature = "embedded-game-data", not(no_local_game_data))))]
pub fn for_revision(_revision: ClientRevision) -> Result<Arc<SelectedGameData>, GameDataError> {
    Err(GameDataError::LocalDataUnavailable)
}

fn decode_error(revision: ClientRevision, message: String, path: &Path) -> GameDataError {
    GameDataError::Decode {
        revision,
        message: Arc::from(message),
        path: path.display().to_string(),
    }
}

/// A decode diagnostic for data compiled into this binary: it names the
/// workspace-relative source file, never the build machine's own path.
#[cfg(all(feature = "embedded-game-data", not(no_local_game_data)))]
fn embedded_decode_error(revision: ClientRevision, message: String) -> GameDataError {
    GameDataError::Decode {
        revision,
        message: Arc::from(message),
        path: format!(
            "crates/api/data/game-data/{}.json (embedded when this build was compiled)",
            revision.as_i32()
        ),
    }
}

fn validate_prayer_layout(
    data: &SelectedGameData,
    revision: ClientRevision,
) -> Result<(), GameDataError> {
    let rows = data.prayers.len();
    let supported = crate::prayer::PRAYER_COUNT;
    if rows > supported {
        return Err(GameDataError::PrayerLayout {
            revision,
            rows,
            supported,
            detail: Arc::from(format!(
                "generated game data prayer layout mismatch for revision {}: {} rows exceed the supported count {}",
                revision.as_i32(),
                rows,
                supported,
            )),
        });
    }
    for (index, prayer) in data.prayers.iter().enumerate() {
        let expected = crate::prayer::PRAYER_VARP0 + index as i32;
        if prayer.varp != expected {
            return Err(GameDataError::PrayerLayout {
                revision,
                rows,
                supported,
                detail: Arc::from(format!(
                    "generated game data prayer layout mismatch for revision {}: row {index} has varp {}, expected {expected}",
                    revision.as_i32(),
                    prayer.varp,
                )),
            });
        }
    }
    Ok(())
}
