//! Fallback precedence and defaults for [`LiveEnv`].
use super::*;
use std::collections::HashMap;

fn env(values: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = values
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    move |name| map.get(name).cloned()
}

#[test]
fn defaults_match_engine_a() {
    let env = LiveEnv::resolve(env(&[]));
    assert_eq!(env.game_port, 44_594);
    assert_eq!(env.http_port, 1_080);
    assert_eq!(env.name_prefix, "lv");
    assert_eq!(env.partner_name_prefix, "lp");
    assert_eq!(env.server_profile, "local-289");
    assert_eq!(
        env.evidence_dir,
        std::env::temp_dir().join("274bot-live-evidence")
    );
    assert!(env.engine_dir.is_none());
    assert!(env.cache_dir.is_none());
    assert!(env.catalog_root.is_none());
}

#[test]
fn game_port_precedence_falls_through_aliases() {
    let cases = [
        (
            env(&[
                ("BOT_GAME_PORT", "1111"),
                ("WORLD_GAME_PORT", "2222"),
                ("GATHERER_GAME_PORT", "3333"),
            ]),
            1111,
        ),
        (
            env(&[("WORLD_GAME_PORT", "2222"), ("GATHERER_GAME_PORT", "3333")]),
            2222,
        ),
        (env(&[("GATHERER_GAME_PORT", "3333")]), 3333),
        (
            env(&[("GATHERER_GAME_PORT", "3333"), ("WORLD_GAME_PORT", "")]),
            3333,
        ),
        (
            env(&[("BOT_GAME_PORT", "not-a-port"), ("WORLD_GAME_PORT", "2222")]),
            2222,
        ),
    ];
    for (values, expected) in cases {
        let env = LiveEnv::resolve(values);
        assert_eq!(env.game_port, expected);
    }
}

#[test]
fn http_port_precedence_falls_through_aliases() {
    assert_eq!(
        LiveEnv::resolve(env(&[
            ("BOT_HTTP_PORT", "7070"),
            ("WORLD_HTTP_PORT", "8080")
        ]))
        .http_port,
        7070
    );
    assert_eq!(
        LiveEnv::resolve(env(&[
            ("WORLD_HTTP_PORT", "8080"),
            ("GATHERER_HTTP_PORT", "9090")
        ]))
        .http_port,
        8080
    );
    assert_eq!(
        LiveEnv::resolve(env(&[("GATHERER_HTTP_PORT", "9090")])).http_port,
        9090
    );
    assert_eq!(LiveEnv::resolve(env(&[])).http_port, 1_080);
}

#[test]
fn paths_and_prefixes_resolve_from_aliases() {
    let env = LiveEnv::resolve(env(&[
        ("BOT_NAV_PACK", "/bot/pack"),
        ("BOT_ENGINE_DIR", "/bot/engine"),
        ("BOT_CACHE_DIR", "/bot/cache"),
        ("BOT_EVIDENCE_DIR", "/bot/evidence"),
        ("CATALOG_ROOT", "/bot/catalog"),
        ("BOT_LIVE_NAME_PREFIX", "zz"),
        ("BOT_LIVE_PARTNER_NAME_PREFIX", "yy"),
        ("BOT_SERVER_PROFILE", "custom-289"),
    ]));
    assert_eq!(env.nav_pack, PathBuf::from("/bot/pack"));
    assert_eq!(env.engine_dir, Some(PathBuf::from("/bot/engine")));
    assert_eq!(env.cache_dir, Some(PathBuf::from("/bot/cache")));
    assert_eq!(env.evidence_dir, PathBuf::from("/bot/evidence"));
    assert_eq!(env.catalog_root, Some(PathBuf::from("/bot/catalog")));
    assert_eq!(env.name_prefix, "zz");
    assert_eq!(env.partner_name_prefix, "yy");
    assert_eq!(env.server_profile, "custom-289");
}

#[test]
fn legacy_aliases_are_accepted_when_canonical_names_absent() {
    let env = LiveEnv::resolve(env(&[
        ("WORLD_GAME_PORT", "5000"),
        ("WORLD_HTTP_PORT", "6000"),
        ("WORLD_NAV_PACK", "/legacy/pack"),
        ("WORLD_ENGINE_DIR", "/legacy/engine"),
        ("LIVE_EVIDENCE_DIR", "/legacy/evidence"),
        ("RS2B0T", "/legacy/catalog"),
    ]));
    assert_eq!(env.game_port, 5000);
    assert_eq!(env.http_port, 6000);
    assert_eq!(env.nav_pack, PathBuf::from("/legacy/pack"));
    assert_eq!(env.engine_dir, Some(PathBuf::from("/legacy/engine")));
    assert_eq!(env.evidence_dir, PathBuf::from("/legacy/evidence"));
    assert_eq!(env.catalog_root, Some(PathBuf::from("/legacy/catalog")));
    assert!(env.cache_dir.is_none());
}

#[test]
fn optional_paths_stay_none_when_unset() {
    let env = LiveEnv::resolve(env(&[("HOME", "/no-such-home")]));
    assert!(env.engine_dir.is_none());
    assert!(env.cache_dir.is_none());
    assert!(env.catalog_root.is_none());
}

#[test]
fn catalog_root_accepts_rs2b0t_alias() {
    let env = LiveEnv::resolve(env(&[("RS2B0T", "/rs2b0t")]));
    assert_eq!(env.catalog_root, Some(PathBuf::from("/rs2b0t")));
}
