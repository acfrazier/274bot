use super::*;

#[test]
fn each_setting_round_trips_alone_through_the_pending_map() {
    for setting in Setting::ALL {
        let mut pending = PendingSettingMap::default();
        pending.insert(setting);
        for other in Setting::ALL {
            assert_eq!(pending.contains(other), other == setting, "{other:?}");
        }
        assert!(PendingSettingMap::all().contains(setting), "{setting:?}");
    }
    assert!(PendingSettingMap::default().is_empty());
}

#[test]
fn every_setting_has_one_distinct_identity() {
    for (index, spec) in SETTING_SPECS.iter().enumerate() {
        assert!(!spec.identity.is_empty());
        assert_eq!(spec.setting.spec(), spec);
        let clash = SETTING_SPECS[index + 1..]
            .iter()
            .find(|other| other.identity == spec.identity);
        assert_eq!(clash, None, "{:?} shares its identity", spec.setting);
    }
}

#[test]
fn settling_keeps_only_drafts_whose_write_is_pending() {
    let mut pending = PendingSettingMap::default();
    pending.insert(Setting::MapBake);
    let mut held = Some(true);
    let mut released = Some(true);
    pending.settle_draft(Setting::MapBake, &mut held);
    pending.settle_draft(Setting::CombatEngine, &mut released);
    assert_eq!((held, released), (Some(true), None));
}

#[test]
fn lamp_skills_are_every_named_client_skill_in_table_order() {
    let named: Vec<&str> = api::Skill::names
        .iter()
        .copied()
        .filter(|name| !name.starts_with('-'))
        .collect();
    assert_eq!(lamp_skill_names(), named.as_slice());
    assert_eq!(lamp_skill_names().len(), 20);
    assert_eq!(lamp_skill_names().last(), Some(&"runecraft"));
    assert!(lamp_skill_names().contains(&"cooking"));
}
