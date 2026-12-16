use super::*;

fn decide(globals: WalkGlobals, danger_zones: bool) -> (FindOptions, DangerDecision) {
    let zones = if danger_zones {
        ZoneExempt::all()
    } else {
        ZoneExempt::NONE
    };
    resolve_compiled_options(
        globals,
        None,
        FindOptions {
            zones,
            ..FindOptions::default()
        },
        ZoneExempt::NONE,
    )
}

/// The operator's safe setting: only a request can lift the zone gate.
fn never() -> WalkGlobals {
    let mut globals = WalkGlobals::default();
    globals.set_danger_level(DangerLevel::Never);
    globals
}

#[test]
fn a_luau_walk_crosses_danger_zones_only_when_it_asks_and_stays_bounded() {
    let globals = never().for_script_family(false);
    let (closed, refused) = decide(globals, false);
    assert!(!refused.permitted && closed.zones == ZoneExempt::NONE);
    let (opened, asked) = decide(globals, true);
    assert!(asked.permitted && opened.zones == ZoneExempt::all());
    assert_eq!((asked.policy, asked.enforce), (RiskPolicy::Avoid, true));
}

#[test]
fn a_compat_walk_keeps_its_global_override_whatever_the_flag_says() {
    let globals = never().for_script_family(true);
    for asked in [false, true] {
        let (options, decision) = decide(globals, asked);
        assert!(decision.permitted && options.zones == ZoneExempt::all());
        assert_eq!(
            (decision.policy, decision.enforce),
            (RiskPolicy::Proceed, false)
        );
    }
}
