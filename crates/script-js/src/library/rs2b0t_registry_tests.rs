use super::*;

#[test]
fn builtins_push_factory_and_member_spread_settings_parse() {
    let builtins_ts = r#"
        import { createDragons, SETTINGS as DRAGONS_SETTINGS } from './JiveDragons/JiveDragons.js';
        import Caged, { SETTINGS as CAGED_SETTINGS } from './JiveDemons/CagedGreaterDemons.js';
        const builtins = [];
        builtins.push({
            name: 'JiveDragons',
            description: 'Dragons',
            category: 'Combat',
            tags: ['dragons'],
            settingsSchema: DRAGONS_SETTINGS,
            create: createDragons
        });
        builtins.push({
            name: 'CagedGreaterDemons',
            description: 'Caged',
            category: 'Combat',
            tags: ['demons'],
            settingsSchema: CAGED_SETTINGS,
            create: () => new Caged()
        });
    "#;
    let mut sources = HashMap::new();
    sources.insert(
        "./JiveDragons/JiveDragons.js".to_string(),
        r#"
            const DUNGEON_SETTINGS = {
                site: { type: 'string', default: 'taverley-blue', options: ['taverley-blue', 'kbd-lair'] },
                foodWithdraw: { type: 'number', default: 20, min: 1, max: 27 }
            };
            export const SETTINGS: SettingsSchema = Object.fromEntries(
                Object.entries(DUNGEON_SETTINGS).map(([k, v]) => [k, v])
            );
        "#
        .to_string(),
    );
    sources.insert(
        "./JiveDemons/JiveDemons.js".to_string(),
        r#"
            export const SETTINGS: SettingsSchema = {
                combatStyle: { type: 'string', default: 'range', options: ['range', 'mage'], help: 'base' },
                bow: { type: 'string', default: 'Maple shortbow' },
                ammo: { type: 'string', default: 'Iron arrow' }
            };
        "#
        .to_string(),
    );
    sources.insert(
        "./JiveDemons/CagedGreaterDemons.js".to_string(),
        r#"
            import JiveDemons, { SETTINGS as demons } from './JiveDemons.js';
            const shared = ['bow', 'ammo'];
            export const SETTINGS: SettingsSchema = {
                combatStyle: { ...demons.combatStyle!, help: 'caged override' },
                ...Object.fromEntries(shared.map(key => [key, demons[key]!]))
            };
        "#
        .to_string(),
    );

    let cards = parse_registry_with_sources(builtins_ts, &sources).expect("parse registry");
    assert_eq!(cards.len(), 2);
    let dragons = cards.iter().find(|c| c.name == "JiveDragons").unwrap();
    assert_eq!(dragons.rel_path, "./JiveDragons/JiveDragons.js");
    assert_eq!(dragons.settings_schema.len(), 2);

    let caged = cards
        .iter()
        .find(|c| c.name == "CagedGreaterDemons")
        .unwrap();
    let ids: Vec<&str> = caged
        .settings_schema
        .iter()
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(ids, vec!["combatStyle", "bow", "ammo"]);
    assert_eq!(
        caged.settings_schema[0].help.as_deref(),
        Some("caged override")
    );
    assert_eq!(caged.settings_schema[0].options, vec!["range", "mage"]);
}
