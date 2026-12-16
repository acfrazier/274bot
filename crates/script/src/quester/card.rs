use super::queue::{
    Queue, QueueConfigError, QueueConfigErrorKind, QueueSettings, ReleasePath, ReleasePathStatus,
};
use super::registry::{self, BUNDLED_INDEX};
use super::runner::QueuedQuester;
use crate::native::{
    CompiledCard, ConfigError, PrepareContext, PreparedConfig, RetainedMemory, SettingsBag,
    StartError,
};
use crate::{CompiledId, SettingDef};
use api::quest_facts::QuestCatalog;
use api::selected::RunKey;
use serde::Deserialize;
use std::sync::{Arc, LazyLock};

pub const CARD: CompiledCard = CompiledCard {
    id: CompiledId("QuesterLegacyV1"),
    native_kind: crate::native::request::NativeKind::Quester,
    name: "Quester (Legacy v1)",
    description: "Runs authored quest Paths from live observation.",
    category: "Quests",
    schema_version: 3,
    reads_schema_versions: &[],
    schema: settings_schema,
    per_account_settings: &["partner_account", "gang", "crest_gauntlets"],
    prepare,
    create,
    lifecycle: None,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QuesterSettings {
    #[serde(default)]
    quests: Vec<String>,
    #[serde(default)]
    order_override: Vec<String>,
    #[serde(default)]
    skip: Vec<String>,
    #[serde(default)]
    include_draft_guides: bool,
    #[serde(default)]
    partner_account: Option<String>,
    #[serde(default)]
    gang: Option<String>,
    #[serde(default)]
    crest_gauntlets: super::choices::CrestGauntlets,
    #[serde(default = "crate::native::death::default_max_deaths")]
    max_deaths: u8,
    #[serde(default, rename = "allow_teleports")]
    _allow_teleports: bool,
    #[serde(default, rename = "allow_wilderness")]
    _allow_wilderness: bool,
    #[serde(default, rename = "allow_danger_zones")]
    _allow_danger_zones: bool,
}

fn decode_settings(bag: &SettingsBag) -> Result<QuesterSettings, ConfigError> {
    QuesterSettings::deserialize(serde::de::value::MapDeserializer::new(
        bag.iter().map(|(key, value)| (key.as_str(), value)),
    ))
    .map_err(|error| ConfigError::new("", "invalid-settings", error.to_string()))
}

pub(crate) fn requires_pairs(
    bag: &SettingsBag,
    selected: &api::game_data::SelectedGameData,
) -> Result<bool, ConfigError> {
    let settings = decode_settings(bag)?;
    let revision = if selected.revision() == 377 {
        api::selected::ClientRevision::R377
    } else {
        api::selected::ClientRevision::R289
    };
    let allow_unqualified = super::queue::policy_admits_unqualified(settings.include_draft_guides);
    Ok(registry::bundled_index_for(revision)
        .paths
        .iter()
        .any(|entry| {
            let qualified = entry.status == Some(ReleasePathStatus::Qualified);
            let default_selected = settings.quests.is_empty()
                && (qualified
                    || (allow_unqualified
                        && (settings.include_draft_guides
                            || settings.order_override.contains(&entry.id))));
            super::pair::PairQuest::from_path(&entry.id).is_some()
                && entry.unavailable.is_none()
                && (qualified || allow_unqualified)
                && !settings.skip.contains(&entry.id)
                && (settings.quests.contains(&entry.id) || default_selected)
        }))
}

fn settings_schema() -> &'static [SettingDef] {
    static SETTINGS: LazyLock<Vec<SettingDef>> = LazyLock::new(|| {
        let mut max_deaths = setting(
            "max_deaths",
            "number",
            "2",
            "Maximum deaths",
            "Block on a death after this many deaths across the queue.",
            &[],
        );
        max_deaths.min = Some("0".into());
        max_deaths.max = Some("255".into());
        max_deaths.step = Some("1".into());

        vec![
            path_setting(
                "quests",
                "[]",
                "Quests",
                "Empty selects all live-qualified quests. With Allow unqualified guides on, it also selects every draft guide.",
            ),
            setting(
                "include_draft_guides",
                "boolean",
                "false",
                super::queue::ALLOW_UNQUALIFIED_LABEL,
                "Run guides that live testing has not qualified: the quests you pick, the Order override, and every draft guide when no quest is picked. Off by default. Start shows one warning that names them.",
                &[],
            ),
            path_setting(
                "order_override",
                "[]",
                "Order override",
                "Prioritize selected quest ids. A guide that live testing has not qualified runs only with Allow unqualified guides on.",
            ),
            path_setting("skip", "[]", "Skip", "Do not run these released quest ids."),
            setting(
                "partner_account",
                "string",
                "",
                "Partner account",
                "Configured account profile used by partner quests.",
                &[],
            ),
            setting(
                "gang",
                "string",
                "",
                "Gang",
                "Irreversible gang choice for an account not yet joined; must match its owned journal.",
                &["phoenix", "blackarm"],
            ),
            setting(
                "crest_gauntlets",
                "string",
                "chaos",
                "Family Crest gauntlets",
                "Gauntlet enchantment for this account. Defaults to chaos.",
                &["chaos", "cooking", "goldsmith"],
            ),
            max_deaths,
            walk_permission_setting(
                "allow_teleports",
                "Allow teleports",
                "Allow this script to use teleports when the global setting is off.",
            ),
            walk_permission_setting(
                "allow_wilderness",
                "Allow wilderness",
                "Allow this script to route through wilderness when the global setting is off.",
            ),
        ]
    });
    &SETTINGS
}

/// Quest picker rows in release order: released Paths with their display
/// names, plus unavailable rows labelled once with their reason, which the
/// picker shows as non-selectable.
fn released_setting_paths() -> &'static [(String, String)] {
    static PATHS: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
        registry::PathRegistry::Bundled
            .rows()
            .iter()
            .map(setting_path_pair)
            .collect()
    });
    PATHS.as_slice()
}

fn setting_path_pair(row: &registry::PathRow) -> (String, String) {
    (row.id.clone(), row.label.clone())
}

/// End-user reason a release-roster quest can't run on this server, if any.
/// Pickers show such quests as non-selectable; the queue keeps them blocked.
pub fn unavailable_quest(id: &str) -> Option<&'static str> {
    BUNDLED_INDEX
        .paths
        .iter()
        .find(|entry| entry.id == id)?
        .unavailable
        .as_deref()
}

fn path_setting(id: &str, default: &str, label: &str, help: &str) -> SettingDef {
    let mut def = setting(id, "string[]", default, label, help, &[]);
    let paths = released_setting_paths();
    def.options = paths.iter().map(|(id, _)| id.clone()).collect();
    def.option_labels = paths.iter().map(|(_, display)| display.clone()).collect();
    def.options_from = Some(
        if id == "order_override" {
            "released-path-order"
        } else {
            "released-paths"
        }
        .into(),
    );
    def
}
fn setting(
    id: &str,
    ty: &str,
    default: &str,
    label: &str,
    help: &str,
    options: &[&str],
) -> SettingDef {
    SettingDef {
        id: id.into(),
        ty: ty.into(),
        default: Some(default.into()),
        label: Some(label.into()),
        min: None,
        max: None,
        step: None,
        options: options.iter().map(|option| (*option).into()).collect(),
        option_labels: options.iter().map(|option| (*option).into()).collect(),
        group: Some("Quester".into()),
        show_if: None,
        options_from: None,
        csv_toggle: None,
        help: Some(help.into()),
        item_option_spec: None,
    }
}

fn walk_permission_setting(id: &str, label: &str, help: &str) -> SettingDef {
    let mut definition = setting(id, "boolean", "false", label, help, &[]);
    definition.group = Some("Walk permissions".into());
    definition
}

/// Plays a stage's `id:N` suffix back as an ordering ordinal; named stages
/// (no numeric suffix) order after every numeric stage.
fn stage_ordinal(stage: &str) -> u32 {
    stage
        .rsplit_once(':')
        .and_then(|(_, ordinal)| ordinal.parse::<u32>().ok())
        .unwrap_or(u32::MAX)
}

/// Stage identities in play order: role by role in the guide's role order,
/// and within a role its numeric `id:N` stages in ascending N before its
/// named stages in authored sequence order.
fn ordered_stages(roles: &[super::path::PathRoleDocument]) -> Vec<Arc<str>> {
    roles.iter().flat_map(role_stage_ids).collect()
}

fn role_stage_ids(role: &super::path::PathRoleDocument) -> Vec<Arc<str>> {
    let mut stages = role
        .sequences
        .iter()
        .map(|sequence| Arc::clone(&sequence.stage.0))
        .collect::<Vec<_>>();
    stages.sort_by_key(|stage| stage_ordinal(stage));
    stages
}

/// One row per bundled released Path: display name, journal availability,
/// draft status, and its stages in play order.
pub fn released_paths() -> &'static [crate::api_progress::QuestPathRow] {
    static ROWS: LazyLock<Vec<crate::api_progress::QuestPathRow>> = LazyLock::new(|| {
        BUNDLED_INDEX
            .paths
            .iter()
            .filter_map(released_path_row)
            .collect()
    });
    &ROWS
}

fn released_path_row(entry: &ReleasePath) -> Option<crate::api_progress::QuestPathRow> {
    let bytes = registry::bundled_path(&entry.id)?;
    let document: super::path::PathDocument =
        serde_json::from_slice(bytes).expect("released Path document");
    Some(crate::api_progress::QuestPathRow {
        id: Arc::clone(&document.id.0),
        display: document.display_name.into(),
        journal: document.kind == super::path::PathKind::Quest
            && document.roles.iter().any(role_has_journal_rules),
        draft: entry.status == Some(ReleasePathStatus::Draft),
        stages: ordered_stages(&document.roles).into(),
    })
}

fn role_has_journal_rules(role: &super::path::PathRoleDocument) -> bool {
    role.progress
        .as_ref()
        .is_some_and(|progress| !progress.rules.is_empty())
}

struct Prepared {
    selected: Arc<api::game_data::SelectedGameData>,
    quests: Arc<QuestCatalog>,
    banks: Arc<api::named_banks::NamedBankFacts>,
    queue: Queue,
    max_deaths: u8,
    choices: super::choices::QuestChoices,
}

/// A fully prepared Quester registry and its matching selected quest catalog.
/// The profile worker consumes both before creating a card-owned queue.
pub struct QuesterRegistryReady {
    registry: registry::PathRegistry,
    quests: Arc<QuestCatalog>,
}

impl QuesterRegistryReady {
    /// Pair a bounded registry snapshot with the facts used to compile it.
    pub fn new(registry: registry::PathRegistry, quests: Arc<QuestCatalog>) -> Self {
        Self { registry, quests }
    }
}

fn prepare(
    cx: &mut PrepareContext<'_>,
    revision: u64,
    bag: Arc<SettingsBag>,
) -> Result<Arc<PreparedConfig>, StartError> {
    prepare_from(cx, revision, bag, reload_registry)
}

fn reload_registry(cx: &mut PrepareContext<'_>) -> Result<QuesterRegistryReady, StartError> {
    let quests = Arc::new(
        QuestCatalog::from_identity(cx.selected.quest_identity()).map_err(StartError::Facts)?,
    );
    let registry =
        registry::reload_with_catalog(&cx.selected, Some(&quests), cx.zones, cx.families).map_err(
            |error| {
                StartError::Unavailable(
                    format!(
                        "{}: {}",
                        error.code,
                        error.detail.as_deref().unwrap_or("Path reload failed")
                    )
                    .into(),
                )
            },
        )?;
    Ok(QuesterRegistryReady { registry, quests })
}

pub(crate) fn prepare_with_registry(
    cx: &mut PrepareContext<'_>,
    revision: u64,
    bag: Arc<SettingsBag>,
    ready: QuesterRegistryReady,
) -> Result<Arc<PreparedConfig>, StartError> {
    prepare_from(cx, revision, bag, |_| Ok(ready))
}

/// Revision 377 uses its own selected identities, never the 289 name tables.
/// Optional step families still fail at Path compilation when their facts are absent.
fn admit_revision(selected: &api::game_data::SelectedGameData) -> Result<(), StartError> {
    match selected.revision() {
        289 => Ok(()),
        377 => {
            for (available, table) in [
                (!selected.items().is_empty(), "item"),
                (
                    selected
                        .quest_identity()
                        .is_some_and(|facts| !facts.rows.is_empty()),
                    "quest identity/progress",
                ),
                (
                    selected
                        .npc_names()
                        .is_some_and(|facts| !facts.rows.is_empty()),
                    "NPC identity",
                ),
                (
                    selected
                        .loc_names()
                        .is_some_and(|facts| !facts.rows.is_empty()),
                    "loc identity",
                ),
            ] {
                if !available {
                    return Err(StartError::Unavailable(
                        format!("Quester revision 377 requires selected {table} tables").into(),
                    ));
                }
            }
            Ok(())
        }
        _ => Err(StartError::Unavailable(
            "Quester S1 supports revision 289 only".into(),
        )),
    }
}

fn prepare_optional_family<T>(
    result: Result<T, api::selected::FactError>,
) -> Result<(), StartError> {
    match result {
        Ok(_) | Err(api::selected::FactError::FamilyUnavailable(_)) => Ok(()),
        Err(error) => Err(StartError::Facts(error)),
    }
}

fn prepare_from(
    cx: &mut PrepareContext<'_>,
    revision: u64,
    bag: Arc<SettingsBag>,
    source: impl FnOnce(&mut PrepareContext<'_>) -> Result<QuesterRegistryReady, StartError>,
) -> Result<Arc<PreparedConfig>, StartError> {
    admit_revision(&cx.selected)?;
    if cx.revision == api::selected::ClientRevision::R289 {
        prepare_optional_family(cx.selected.prepare_recipes(cx.families))?;
        prepare_optional_family(cx.selected.prepare_gathering(cx.families))?;
    }
    let settings = decode_settings(&bag).map_err(StartError::Config)?;
    let gang = gang_setting(settings.gang.as_deref())?;
    let allow_unqualified = settings.include_draft_guides;
    let queue_settings = QueueSettings {
        quests: settings.quests,
        include_draft_guides: settings.include_draft_guides,
        order_override: settings.order_override,
        skip: settings.skip,
        partner_account: settings.partner_account.and_then(partner_account_key),
        gang,
    };
    let QuesterRegistryReady { registry, quests } = source(cx)?;
    check_index_paths_available(&registry)?;
    let queue = Queue::from_registry(registry, queue_settings).map_err(queue_config_failure)?;
    if allow_unqualified {
        warn_unqualified_guides(&queue);
    }
    let prepared = Prepared {
        selected: Arc::clone(&cx.selected),
        quests,
        banks: Arc::clone(&cx.banks),
        queue,
        max_deaths: settings.max_deaths,
        choices: super::choices::QuestChoices {
            crest_gauntlets: settings.crest_gauntlets,
        },
    };
    Ok(PreparedConfig::new(
        CARD.id,
        CARD.schema_version,
        revision,
        bag,
        prepared,
    ))
}

fn gang_setting(gang: Option<&str>) -> Result<Option<super::pair::Gang>, StartError> {
    match gang.map(str::to_ascii_lowercase).as_deref() {
        None | Some("") => Ok(None),
        Some("phoenix") => Ok(Some(super::pair::Gang::Phoenix)),
        Some("blackarm") => Ok(Some(super::pair::Gang::BlackArm)),
        Some(_) => Err(StartError::Config(ConfigError::new(
            "gang",
            "invalid-value",
            "choose phoenix or blackarm",
        ))),
    }
}

fn partner_account_key(account: String) -> Option<super::pair::AccountKey> {
    let account = account.trim();
    (!account.is_empty()).then(|| super::pair::AccountKey(Arc::from(account)))
}

fn check_index_paths_available(registry: &registry::PathRegistry) -> Result<(), StartError> {
    for entry in &registry.index().paths {
        if entry.unavailable.is_none() && registry.bytes(&entry.id).is_none() {
            return Err(StartError::Unavailable(Arc::from(format!(
                "release index Path is unavailable: {} ({})",
                entry.id,
                entry.file.as_deref().unwrap_or_default()
            ))));
        }
    }
    Ok(())
}

fn queue_config_failure(error: QueueConfigError) -> StartError {
    let code = match error.kind {
        QueueConfigErrorKind::InvalidSetting => "invalid-queue",
        QueueConfigErrorKind::UnqualifiedPath => "unqualified-path",
    };
    StartError::Config(ConfigError::new(error.field, code, error.message))
}

fn warn_unqualified_guides(queue: &Queue) {
    if let Some(warning) = super::queue::unqualified_warning(&queue.unqualified_guides()) {
        api::host_log!(
            api::hostlog::Category::ScriptLifecycle,
            api::hostlog::Level::Warn,
            "{warning}"
        );
    }
}

fn create(
    run: RunKey,
    config: Arc<PreparedConfig>,
    retained: &mut RetainedMemory,
) -> Result<Box<dyn crate::native::Script>, StartError> {
    let prepared = config.get::<Prepared>().ok_or_else(|| {
        StartError::Config(ConfigError::new("", "config-identity", "not Quester"))
    })?;
    let mut script = QueuedQuester::new_with_max_deaths(
        run,
        Arc::clone(&prepared.selected),
        Arc::clone(&prepared.quests),
        Arc::clone(&prepared.banks),
        prepared.queue.clone(),
        prepared.max_deaths,
    );
    script.set_choices(prepared.choices);
    script.restore(retained.quester());
    Ok(Box::new(script))
}
