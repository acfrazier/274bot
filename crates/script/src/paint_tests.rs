use super::*;

#[test]
fn host_control_buttons_emit_typed_controls_without_compat_literals() {
    let buttons = host_control_buttons();
    assert_eq!(buttons.len(), 2);
    assert_eq!(buttons[0].host_control, Some(HostControl::PauseResume));
    assert_eq!(buttons[1].host_control, Some(HostControl::Stop));
    for button in &buttons {
        assert!(!button.id.contains("rs2b0t"));
        assert!(is_reserved_host_control_id(&button.id));
    }
}

#[test]
fn script_button_has_no_host_control() {
    let button = ScriptPaintButton::script("reset", "Reset");
    assert_eq!(button.host_control, None);
    assert!(!is_reserved_host_control_id(&button.id));
}
