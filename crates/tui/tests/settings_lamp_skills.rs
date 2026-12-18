//! The settings popup's lamp-skill row cycles exactly the skills the
//! panel's lamp combo lists: the client skill table without unused slots.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use frontend_core::{MapBakeChoice, SettingsDraft, WalkGlobals};
use tui::settings::{SettingsEdit, SettingsKey, SettingsPane, SettingsRow, SettingsState};

fn press_enter_on_lamp_skill(settings: &SettingsDraft) -> &'static str {
    let mut nav = WalkGlobals::default();
    let mut bake = MapBakeChoice::Ask;
    let mut state = SettingsState {
        open: true,
        row: SettingsRow::LampSkill,
        ..Default::default()
    };
    let mut pane = SettingsPane::new(settings, &mut nav, &mut bake, &mut state);
    match pane.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)) {
        SettingsKey::Changed(SettingsEdit::LampSkill(skill)) => skill,
        other => panic!("the lamp row answered {other:?}"),
    }
}

#[test]
fn lamp_row_cycles_every_panel_skill_and_wraps() {
    let skills = frontend_core::lamp_skill_names();
    let mut settings = SettingsDraft::default();
    *settings.lamp_skill_mut() = skills[0].to_owned();
    let mut seen = vec![skills[0]];
    loop {
        let next = press_enter_on_lamp_skill(&settings);
        if next == skills[0] {
            break;
        }
        assert!(seen.len() <= skills.len(), "the cycle never wrapped");
        seen.push(next);
        *settings.lamp_skill_mut() = next.to_owned();
    }
    assert_eq!(seen, skills);
}

#[test]
fn lamp_row_moves_past_the_combat_skills() {
    let mut settings = SettingsDraft::default();
    *settings.lamp_skill_mut() = "magic".to_owned();
    assert_eq!(press_enter_on_lamp_skill(&settings), "cooking");
    *settings.lamp_skill_mut() = "slayer".to_owned();
    assert_eq!(press_enter_on_lamp_skill(&settings), "runecraft");
}
