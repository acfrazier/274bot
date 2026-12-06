//! The Gatherer setting schema the frontend renders.

use crate::SettingDef;
use std::sync::LazyLock;

pub fn schema() -> &'static [SettingDef] {
    SCHEMA.as_slice()
}

static SCHEMA: LazyLock<Vec<SettingDef>> = LazyLock::new(|| {
    vec![
        setting(
            "skill",
            "string",
            Some("Woodcutting"),
            &["Woodcutting", "Mining", "Fishing"],
            None,
            None,
        ),
        setting_with(
            "woodcuttingResources",
            "string[]",
            Some("[\"normal\"]"),
            &[],
            Some("{ key: 'skill', anyOf: ['Woodcutting'] }"),
            Some("gather:woodcutting"),
        ),
        setting_with(
            "miningResources",
            "string[]",
            Some("[\"copper\",\"tin\"]"),
            &[],
            Some("{ key: 'skill', anyOf: ['Mining'] }"),
            Some("gather:mining"),
        ),
        setting_with(
            "fishingMethod",
            "string",
            Some("fishing.saltfish.op1"),
            &[],
            Some("{ key: 'skill', anyOf: ['Fishing'] }"),
            Some("gather:fishing"),
        ),
        setting(
            "targetPreference",
            "string",
            Some("Best tier"),
            &["Best tier", "Nearest"],
            Some("{ key: 'skill', anyOf: ['Woodcutting', 'Mining'] }"),
            None,
        ),
        setting(
            "tickMethod",
            "string",
            Some("Off"),
            &["Off", "Knife"],
            Some("{ key: 'skill', anyOf: ['Woodcutting', 'Mining', 'Fishing'] }"),
            None,
        ),
        setting(
            "location",
            "string",
            Some("Start"),
            &["Start", "Site", "Auto", "Custom"],
            None,
            None,
        ),
        setting(
            "site",
            "string",
            Some(""),
            &[],
            Some("{ key: 'location', anyOf: ['Site'] }"),
            Some("gather:sites"),
        ),
        setting(
            "customTile",
            "tile",
            None,
            &[],
            Some("{ key: 'location', anyOf: ['Custom'] }"),
            None,
        ),
        number_setting("radius", "12", "2", "64"),
        setting_with(
            "disposition",
            "string",
            Some("Bank"),
            &["Power", "Bank"],
            None,
            None,
        ),
        {
            let mut bank = setting_with(
                "bank",
                "string",
                Some("Nearest"),
                &["Nearest"],
                Some("{ key: 'disposition', anyOf: ['Bank'] }"),
                Some("named-banks"),
            );
            bank.label = Some("Bank: Nearest (default), or always use the bank you pick".into());
            bank
        },
        number_setting_show_if(
            "baitTarget",
            "100",
            "1",
            "10000",
            "{ key: 'skill', anyOf: ['Fishing'] }",
        ),
        boolean_setting("buyTools", true),
        setting_group(
            setting_with("food", "string", Some(""), &[], None, Some("gatherer-food")),
            "Safety",
        ),
        setting_group(number_setting("foodTarget", "0", "0", "28"), "Safety"),
        setting_group(number_setting("eatBelow", "0", "0", "99"), "Safety"),
        number_setting("coinTarget", "0", "0", "2000000000"),
        setting(
            "reserveTeleport",
            "string",
            Some("Off"),
            &["Off"],
            None,
            Some("gatherer-teleports"),
        ),
        number_setting("reserveCasts", "0", "0", "1000"),
        setting(
            "deathPolicy",
            "string",
            Some("Recover"),
            &["Stop", "Recover"],
            None,
            None,
        ),
        number_setting("maxDeaths", "2", "0", "255"),
        setting_group(boolean_setting("allowTeleports", false), "Walk permissions"),
        setting_group(
            boolean_setting("allowWilderness", false),
            "Walk permissions",
        ),
        setting_group(
            boolean_setting("allowDangerZones", false),
            "Walk permissions",
        ),
    ]
});

fn setting(
    id: &str,
    ty: &str,
    default: Option<&str>,
    options: &[&str],
    show_if: Option<&str>,
    options_from: Option<&str>,
) -> SettingDef {
    SettingDef {
        id: id.into(),
        ty: ty.into(),
        default: default.map(str::to_string),
        label: None,
        min: None,
        max: None,
        step: None,
        options: options.iter().map(|value| (*value).into()).collect(),
        option_labels: Vec::new(),
        group: None,
        show_if: show_if.map(str::to_string),
        options_from: options_from.map(str::to_string),
        csv_toggle: None,
        help: None,
        item_option_spec: None,
    }
}

fn setting_with(
    id: &str,
    ty: &str,
    default: Option<&str>,
    options: &[&str],
    show_if: Option<&str>,
    options_from: Option<&str>,
) -> SettingDef {
    setting(id, ty, default, options, show_if, options_from)
}

fn number_setting(id: &str, default: &str, min: &str, max: &str) -> SettingDef {
    let mut def = setting(id, "number", Some(default), &[], None, None);
    def.min = Some(min.into());
    def.max = Some(max.into());
    def.step = Some("1".into());
    def
}

fn boolean_setting(id: &str, default: bool) -> SettingDef {
    setting(
        id,
        "boolean",
        Some(if default { "true" } else { "false" }),
        &[],
        None,
        None,
    )
}
fn setting_group(mut def: SettingDef, group: &str) -> SettingDef {
    def.group = Some(group.into());
    def
}

fn number_setting_show_if(
    id: &str,
    default: &str,
    min: &str,
    max: &str,
    show_if: &str,
) -> SettingDef {
    let mut def = number_setting(id, default, min, max);
    def.show_if = Some(show_if.into());
    def
}
