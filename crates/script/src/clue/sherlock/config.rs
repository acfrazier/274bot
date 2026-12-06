//! The Sherlock card's settings, prepared configuration and script creation.

use super::*;
use crate::card::SettingDef;
use crate::native::{PrepareContext, RetainedMemory, SettingsBag, StartError};
use std::sync::LazyLock;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SherlockSettings {
    // A profile-global value, not a card control. The existing clue adapter
    // does not implement the duel family; its action extraction owns that.
    #[serde(default, rename = "clueDuelPartner")]
    _clue_duel_partner: String,
    #[serde(default, rename = "allow_teleports")]
    _allow_teleports: bool,
    #[serde(default, rename = "allow_wilderness")]
    _allow_wilderness: bool,
    #[serde(default, rename = "allow_danger_zones")]
    _allow_danger_zones: bool,
}

pub(super) fn settings_schema() -> &'static [SettingDef] {
    static SETTINGS: LazyLock<Vec<SettingDef>> = LazyLock::new(setting_defs);
    &SETTINGS
}

/// The boolean walk-permission settings the card exposes, in display order.
fn setting_defs() -> Vec<SettingDef> {
    [
        ("allow_teleports", "Allow teleports"),
        ("allow_wilderness", "Allow wilderness"),
        ("allow_danger_zones", "Allow danger zones"),
    ]
    .into_iter()
    .map(|(id, label)| boolean_setting(id, label))
    .collect()
}

fn boolean_setting(id: &str, label: &str) -> SettingDef {
    SettingDef {
        id: id.into(),
        ty: "boolean".into(),
        default: Some("false".into()),
        label: Some(label.into()),
        min: None,
        max: None,
        step: None,
        options: Vec::new(),
        option_labels: Vec::new(),
        group: Some("Walk permissions".into()),
        show_if: None,
        options_from: None,
        csv_toggle: None,
        help: Some("Allow this script when the global setting is off.".into()),
        item_option_spec: None,
    }
}

pub(super) fn prepare(
    cx: &mut PrepareContext<'_>,
    revision: u64,
    bag: Arc<SettingsBag>,
) -> Result<Arc<PreparedConfig>, StartError> {
    if cx.selected.trails().is_none()
        || cx.selected.talk_key().is_none()
        || cx.selected.trio_givers().is_none()
    {
        return Err(StartError::Unavailable(
            "Sherlock clue facts unavailable".into(),
        ));
    }
    let _settings = <SherlockSettings as serde::Deserialize>::deserialize(
        serde::de::value::MapDeserializer::new(
            bag.iter().map(|(key, value)| (key.as_str(), value)),
        ),
    )
    .map_err(|e| StartError::Config(ConfigError::new("", "invalid-settings", e.to_string())))?;
    let tables = CombatTables::build(Arc::clone(&cx.selected))
        .map_err(|_| StartError::Unavailable("Sherlock combat tables unavailable".into()))?;
    Ok(PreparedConfig::new(
        CARD.id,
        CARD.schema_version,
        revision,
        bag,
        Prepared { tables },
    ))
}

pub(super) struct Prepared {
    pub(super) tables: Arc<CombatTables>,
}

pub(super) fn validate_config(config: &PreparedConfig) -> Result<(), ConfigError> {
    if config.card() != CARD.id
        || config.schema_version() != CARD.schema_version
        || config.get::<Prepared>().is_none()
    {
        return Err(ConfigError::new(
            "",
            "config-identity",
            "configuration does not belong to Sherlock",
        ));
    }
    Ok(())
}

pub(super) fn create(
    run: RunKey,
    config: Arc<PreparedConfig>,
    retained: &mut RetainedMemory,
) -> Result<Box<dyn Script>, StartError> {
    validate_config(&config).map_err(StartError::Config)?;
    let tables = config
        .get::<Prepared>()
        .map(|prepared| Arc::clone(&prepared.tables));
    let retained = retained.sherlock();
    Ok(Box::new(Sherlock {
        run: Some(run),
        revision: config.revision(),
        dirty: true,
        hygiene_pending: false,
        death: crate::native::death::DeathLatch::from_watermark(retained.death_seq()),
        death_pending: retained.death_pending(),
        tables,
        ..Default::default()
    }))
}
