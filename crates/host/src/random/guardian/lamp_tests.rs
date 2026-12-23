use super::*;

#[test]
fn missed_rub_rerubs_while_holding_before_stalling() {
    let mut g = Guardian::new();
    let settings = ProfileSettings {
        lamp_auto: true,
        lamp_skill: "Strength".to_owned(),
        ..ProfileSettings::default()
    };
    let flow = g.lamp_flow_mut();
    flow.rubbed = true;
    flow.wait = MAX_LAMP_WAIT;
    g.lamp.rubs = 1;

    g.wait_for_skill_if(&settings);

    assert!(!g.lamp_inert(), "must keep holding script between rubs");
    assert!(!g.lamp_flow().rubbed, "must arm immediate re-rub");
    assert_eq!(g.lamp_flow().wait, 0);

    g.lamp.rubs = MAX_LAMP_RUBS;
    g.lamp_flow_mut().rubbed = true;
    g.lamp_flow_mut().wait = MAX_LAMP_WAIT;
    g.wait_for_skill_if(&settings);

    assert!(g.lamp_inert(), "must pause after MAX_LAMP_RUBS misses");
    assert_eq!(g.lamp.park, LAMP_STALL_COOLDOWN);
}
