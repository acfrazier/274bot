//! Bake request and input resolution: the content/config/game-data paths a
//! bake reads, plus the door-config closure that yields the openable door ids.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::DOOR_CONFIGS;

/// `content/` inputs of a revision-bound bake. `gates.loc` lives under the
/// content tree, sibling of `maps/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentInputs {
    pub maps_dir: PathBuf,
    pub doors_dir: PathBuf,
    pub gates: PathBuf,
}

/// Resolve the three content inputs of a bake from a `content/` root.
pub fn content_inputs(content_dir: &Path) -> ContentInputs {
    ContentInputs {
        maps_dir: content_dir.join("maps"),
        doors_dir: content_dir.join("scripts/doors/configs"),
        gates: content_dir.join("scripts/general_use/configs/gates.loc"),
    }
}

/// The loc-definition jag of a revision-bound cache directory: revisions 289
/// and 377 keep `config` inside the cache directory. Revision 274 reads the
/// server `data/pack/config` beside the `client/` cache directory.
pub fn config_jag_for(revision: u16, cache_dir: &Path) -> Result<PathBuf, crate::GenerationError> {
    if matches!(revision, 289 | 377) {
        Ok(cache_dir.join("config"))
    } else {
        cache_dir
            .parent()
            .map(|parent| parent.join("config"))
            .ok_or_else(|| crate::GenerationError::CachePathMissingParent {
                cache_dir: cache_dir.to_path_buf(),
            })
    }
}

/// One bake request: selected revision and direct local source paths.
pub struct BakeRequest<'a> {
    /// Revision selecting the game-data schema. `None` uses revision 274.
    pub revision: Option<u16>,
    /// Root containing `<revision>.json` and `<revision>/quests.json`.
    pub game_data_dir: &'a Path,
    pub maps_dir: &'a Path,
    pub doors_dir: &'a Path,
    pub gates: &'a Path,
    pub config_jag: &'a Path,
    /// Root of the matching Lost City engine checkout.
    pub engine_dir: &'a Path,
    /// Build an interpreter report without changing the baked graph or pack.
    pub nav_shadow: bool,
    /// Explicit packed server location table for revision-377 collision LocDefs.
    /// Required for revision 377; ignored for other revisions.
    pub server_loc_dat_377: Option<&'a Path>,
    /// A missing required config would bake a world that silently disagrees
    /// with the server. Only explicitly diagnostic callers should skip them.
    pub require_all_door_configs: bool,
}

/// What one bake produced, in the order the CLI summarises it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BakeSummary {
    pub mapsquares: usize,
    pub width: usize,
    pub height: usize,
    pub walkable: usize,
    pub edges: usize,
    pub banks: usize,
}

/// The pack and separate flags bytes produced by one bake.
pub struct BakedNav {
    pub pack: Vec<u8>,
    pub flags: Vec<u8>,
    pub summary: BakeSummary,
    /// Non-fatal notes the caller reports (skipped door configs).
    pub notes: Vec<String>,
    /// Optional JSON report from the non-mutating interpreter shadow.
    pub nav_shadow: Option<String>,
}

/// The openable door ids and parsed config paths a bake derives from the door
/// and gate configs. `opened_door_ids` are the open states of doors that also
/// appear closed, so their current walls are not permanent collision.
pub(super) struct DoorConfigs {
    pub door_ids: HashSet<i32>,
    pub opened_door_ids: HashSet<i32>,
    pub parsed_door_configs: Vec<PathBuf>,
}

/// The door name table and door-config parser a bake selects by revision.
struct DoorParser {
    names: HashMap<String, i32>,
    parse: fn(&str, &HashMap<String, i32>) -> HashSet<i32>,
}

/// One door or gate config file a bake reads, with the error context and the
/// skip-note prefix used when it is unreadable and skipping is allowed.
struct DoorConfigSource<'a> {
    path: &'a Path,
    recorded_path: PathBuf,
    context: crate::SourceInputContext,
    skip_prefix: &'a str,
}

/// The mutable state a bake accumulates while reading the door and gate configs.
struct DoorConfigLoad {
    door_ids: HashSet<i32>,
    door_open_ids: HashMap<i32, i32>,
    parsed_door_configs: Vec<PathBuf>,
    config_failed: usize,
}

/// Read the Server door configs and the fence-gate config into the openable
/// door id sets. A config that cannot be read is a hard error when every
/// config is required, otherwise a skipped note and the bake continues.
pub(super) fn load_door_configs(
    request: &BakeRequest<'_>,
    content_root: &Path,
    notes: &mut Vec<String>,
) -> Result<DoorConfigs, crate::GenerationError> {
    // The 289 parser admits numeric door declarations and the closed categories
    // (pack/config_parse.rs). Resolving 377 names must not promote a named
    // op1=Open refusal into a door. Other named doors use handler proofs.
    let parser = DoorParser {
        names: if request.revision == Some(377) {
            crate::transport::loc_ids_by_name(content_root)
        } else {
            HashMap::new()
        },
        parse: if request.revision == Some(377) {
            crate::pack::parse_door_config_377
        } else {
            crate::pack::parse_door_config_ids
        },
    };
    let mut load = DoorConfigLoad {
        door_ids: HashSet::new(),
        door_open_ids: HashMap::new(),
        parsed_door_configs: Vec::with_capacity(DOOR_CONFIGS.len() + 1),
        config_failed: 0,
    };
    for name in DOOR_CONFIGS {
        let path = request.doors_dir.join(name);
        let skip_prefix = format!("skipping {name}");
        let source = DoorConfigSource {
            path: &path,
            recorded_path: path.clone(),
            context: crate::SourceInputContext::DoorConfig,
            skip_prefix: &skip_prefix,
        };
        read_door_config(
            &source,
            &parser,
            request.require_all_door_configs,
            notes,
            &mut load,
        )?;
    }
    // Fence gates (`scripts/general_use/configs/gates.loc`) join the door
    // set so their tiles do not stamp blocked in the bake. The configured ids
    // and source paths are passed to `door_edges` to avoid deriving them twice.
    let gates_source = DoorConfigSource {
        path: request.gates,
        recorded_path: request.gates.to_path_buf(),
        context: crate::SourceInputContext::GatesConfig,
        skip_prefix: "skipping gates.loc",
    };
    read_door_config(
        &gates_source,
        &parser,
        request.require_all_door_configs,
        notes,
        &mut load,
    )?;
    if load.config_failed == DOOR_CONFIGS.len() + 1 {
        return Err(crate::GenerationError::NoDoorConfigs {
            needed: DOOR_CONFIGS.join(", "),
            doors_dir: request.doors_dir.to_path_buf(),
            gates: request.gates.to_path_buf(),
        });
    }
    // Open states of those doors: a player can close one placed open.
    let opened_door_ids: HashSet<i32> = load
        .door_open_ids
        .iter()
        .filter(|(closed, _)| load.door_ids.contains(*closed))
        .map(|(_, open)| *open)
        .collect();
    Ok(DoorConfigs {
        door_ids: load.door_ids,
        opened_door_ids,
        parsed_door_configs: load.parsed_door_configs,
    })
}

/// Read one door or gate config, extending the openable door id sets and
/// recording the parsed path. An unreadable config is a hard error when every
/// config is required; otherwise it is a skipped note and the bake continues.
fn read_door_config(
    source: &DoorConfigSource<'_>,
    parser: &DoorParser,
    require_all: bool,
    notes: &mut Vec<String>,
    load: &mut DoorConfigLoad,
) -> Result<(), crate::GenerationError> {
    match std::fs::read_to_string(source.path) {
        Ok(text) => {
            load.door_ids.extend((parser.parse)(&text, &parser.names));
            load.door_open_ids
                .extend(crate::pack::parse_door_open_ids(&text, &parser.names));
            load.parsed_door_configs.push(source.recorded_path.clone());
        }
        Err(e) => {
            if require_all {
                return Err(crate::GenerationError::SourceInput(
                    crate::SourceInputError::Io {
                        context: source.context,
                        path: source.path.to_path_buf(),
                        source: e,
                    },
                ));
            }
            notes.push(format!("{}: {e}", source.skip_prefix));
            load.config_failed += 1;
        }
    }
    Ok(())
}

/// Read game and quest facts from local generator inputs.
pub(super) fn selected_game_data(
    revision: Option<u16>,
    game_data_dir: &Path,
) -> Result<
    (
        std::sync::Arc<api::game_data::SelectedGameData>,
        api::game_data::QuestIdentityFacts,
    ),
    crate::GenerationError,
> {
    let selected_revision = revision.unwrap_or(274);
    let game_revision = match selected_revision {
        274 => api::selected::ClientRevision::R274,
        289 => api::selected::ClientRevision::R289,
        377 => api::selected::ClientRevision::R377,
        revision => return Err(crate::GenerationError::UnsupportedRevision { revision }),
    };

    let core_path = game_data_dir.join(format!("{selected_revision}.json"));
    let core_bytes = std::fs::read(&core_path).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::Io {
            context: crate::SourceInputContext::GameData,
            path: core_path.clone(),
            source,
        })
    })?;
    let game_data = api::game_data::decode_game_data(&core_bytes, game_revision, &core_path)
        .map_err(
            |error| crate::GenerationError::SelectedGameDataUnavailable {
                revision: selected_revision,
                detail: error.to_string(),
            },
        )?;

    let quests_path = game_data_dir
        .join(selected_revision.to_string())
        .join("quests.json");
    let quests_bytes = std::fs::read(&quests_path).map_err(|source| {
        crate::GenerationError::SourceInput(crate::SourceInputError::Io {
            context: crate::SourceInputContext::QuestFacts,
            path: quests_path,
            source,
        })
    })?;
    let (quest_facts, _schema) =
        api::game_data::decode_quest_identity(&quests_bytes).map_err(|error| {
            crate::GenerationError::QuestFactsUnavailable {
                revision: selected_revision,
                detail: format!("{error:?}"),
            }
        })?;
    Ok((game_data, quest_facts))
}
