//! CompiledCard registration, settings schema, and off-pump preparation for Quester.

use super::registry::{bundled_quest_list, load_quest};
use super::runner::Quester;
use super::schema::QuestDoc;
use crate::native::{
    CompiledCard, ConfigError, PrepareContext, PreparedConfig, RetainedMemory, Script, SettingsBag,
    StartError, WalkBit, WalkOptions,
};
use crate::{CompiledId, SettingDef};
use api::game_data::SelectedGameData;
use api::named_banks::NamedBankFacts;
use api::selected::RunKey;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

pub const CARD: CompiledCard = CompiledCard {
    id: CompiledId("Quester"),
    native_kind: crate::native::request::NativeKind::Quester,
    name: "Quester",
    description: "Thin Questionable-style quest runner with upfront preflight and Neural PvE.",
    category: "Quests",
    schema_version: 4,
    reads_schema_versions: &[3],
    schema,
    per_account_settings: &[],
    prepare,
    create,
    lifecycle: None,
};

pub(super) struct PreparedQuester {
    pub docs: Vec<Arc<QuestDoc>>,
    pub walk_opts: WalkOptions,
    pub selected: Arc<SelectedGameData>,
    pub banks: Arc<NamedBankFacts>,
    pub quest_catalog: Arc<api::quest_facts::QuestCatalog>,
    pub settings_revision: u64,
}

static SCHEMA: LazyLock<Vec<SettingDef>> = LazyLock::new(|| {
    let list = bundled_quest_list();
    let options: Vec<String> = list.iter().map(|(id, _)| id.clone()).collect();
    let labels: Vec<String> = list.iter().map(|(_, d)| d.clone()).collect();
    vec![
        SettingDef {
            id: "quests".to_owned(),
            ty: "string[]".to_owned(),
            default: Some("[]".to_owned()),
            label: Some("Quest Queue".to_owned()),
            min: None,
            max: None,
            step: None,
            options,
            option_labels: labels,
            group: Some("Queue".to_owned()),
            show_if: None,
            options_from: Some("released-paths".to_owned()),
            csv_toggle: None,
            help: Some("Quests to run in order (preflight checked before starting).".to_owned()),
            item_option_spec: None,
        },
        bool_setting("allow_wilderness", "Allow Wilderness", false),
        bool_setting("allow_teleports", "Allow Teleports", true),
        bool_setting("allow_bank_fetch", "Allow Bank Fetch", true),
    ]
});

fn schema() -> &'static [SettingDef] {
    SCHEMA.as_slice()
}

fn bool_setting(id: &str, label: &str, default: bool) -> SettingDef {
    SettingDef {
        id: id.to_owned(),
        ty: "boolean".to_owned(),
        default: Some(default.to_string()),
        label: Some(label.to_owned()),
        min: None,
        max: None,
        step: None,
        options: Vec::new(),
        option_labels: Vec::new(),
        group: Some("Travel".to_owned()),
        show_if: None,
        options_from: None,
        csv_toggle: None,
        help: None,
        item_option_spec: None,
    }
}

fn prepare(
    cx: &mut PrepareContext<'_>,
    revision: u64,
    bag: Arc<SettingsBag>,
) -> Result<Arc<PreparedConfig>, StartError> {
    cx.selected
        .prepare_recipes(cx.families)
        .map_err(StartError::Facts)?;
    cx.selected
        .prepare_gathering(cx.families)
        .map_err(StartError::Facts)?;
    let quest_ids = parse_quest_list(&bag)?;
    let docs = load_and_validate_docs(&quest_ids, &bag, &cx.selected)?;
    let quest_catalog = Arc::new(
        api::quest_facts::QuestCatalog::from_identity(cx.selected.quest_identity())
            .map_err(StartError::Facts)?,
    );
    let walk_opts = parse_walk_opts(&bag);
    Ok(PreparedConfig::new(
        CARD.id,
        CARD.schema_version,
        revision,
        bag,
        PreparedQuester {
            docs,
            walk_opts,
            selected: Arc::clone(&cx.selected),
            banks: Arc::clone(&cx.banks),
            quest_catalog,
            settings_revision: revision,
        },
    ))
}

fn load_and_validate_docs(
    quest_ids: &[String],
    bag: &SettingsBag,
    selected: &SelectedGameData,
) -> Result<Vec<Arc<QuestDoc>>, StartError> {
    let folder = bag
        .get("folder")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let mut docs = Vec::with_capacity(quest_ids.len());
    for id in quest_ids {
        let doc = load_quest(id, folder.as_deref())
            .map_err(|msg| StartError::Config(ConfigError::new("quests", "unknown-quest", msg)))?;
        if let Err(errs) = doc.validate(selected) {
            return Err(StartError::Config(ConfigError::new(
                "quests",
                "invalid-quest-doc",
                errs.join("; "),
            )));
        }
        docs.push(doc);
    }
    Ok(docs)
}

pub(super) fn parse_quest_list(bag: &SettingsBag) -> Result<Vec<String>, StartError> {
    match bag.get("quests") {
        None => Ok(Vec::new()),
        Some(serde_json::Value::Array(items)) => parse_quest_array(items),
        Some(serde_json::Value::String(csv)) => Ok(csv
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect()),
        Some(_) => Err(StartError::Config(ConfigError::new(
            "quests",
            "invalid-quests",
            "quests must be a string array",
        ))),
    }
}

fn parse_quest_array(items: &[serde_json::Value]) -> Result<Vec<String>, StartError> {
    let mut out = Vec::with_capacity(items.len());
    for v in items {
        let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(StartError::Config(ConfigError::new(
                "quests",
                "invalid-quest",
                "each quest entry must be a non-empty string",
            )));
        };
        out.push(s.to_owned());
    }
    Ok(out)
}

pub(super) fn parse_walk_opts(bag: &SettingsBag) -> WalkOptions {
    let allow_wildy = bag_bool(bag, "allow_wilderness", false);
    let allow_tp = bag_bool(bag, "allow_teleports", true);
    let allow_bf = bag_bool(bag, "allow_bank_fetch", true);
    WalkOptions {
        allow_wilderness: if allow_wildy {
            WalkBit::Allow
        } else {
            WalkBit::Forbid
        },
        allow_teleports: if allow_tp {
            WalkBit::Allow
        } else {
            WalkBit::Forbid
        },
        allow_bank_fetch: if allow_bf {
            WalkBit::Allow
        } else {
            WalkBit::Forbid
        },
        ..WalkOptions::default()
    }
}

fn bag_bool(bag: &SettingsBag, key: &str, default: bool) -> bool {
    bag.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn create(
    run: RunKey,
    config: Arc<PreparedConfig>,
    _retained: &mut RetainedMemory,
) -> Result<Box<dyn Script>, StartError> {
    let prepared = config
        .get::<PreparedQuester>()
        .ok_or_else(|| StartError::Unavailable("missing PreparedQuester payload".into()))?;
    Ok(Box::new(Quester::from_prepared(run, prepared)))
}
