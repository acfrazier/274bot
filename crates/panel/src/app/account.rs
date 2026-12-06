//! Vault unlock, profile selection and the login/logout/walk-to rows.

use super::*;

/// Unlock / create / reset the default vault. Shared by the profile
/// heading and the Profiles window so a locked vault is not shown as empty.
pub(super) fn vault_unlock_prompt(ui: &Ui, session: &mut Session) {
    let exists = match session.default_vault_exists() {
        Ok(exists) => exists,
        Err(error) => {
            session.error = Some(format!("server profile: {error}"));
            false
        }
    };
    // A new vault needs a non-empty passphrase; existing vaults open with
    // whatever passphrase decrypts them.
    let hint = if exists {
        "vault passphrase".to_string()
    } else {
        "new vault passphrase".to_string()
    };
    ui.input_text("##vault-pass", &mut session.pass_scratch)
        .password(true)
        .hint(hint)
        .build();
    let w = ui.content_region_avail()[0];
    vault_pass_button(ui, session, exists);
    if exists {
        if ui.button_with_size("Reset vault", [w, 0.0]) {
            session.vault_reset_understood = false;
            ui.open_popup(VAULT_RESET_POPUP);
        }
        ui.set_item_tooltip("delete the vault file — forgotten passphrase");
    }
    if scary_confirm_popup(
        ui,
        VAULT_RESET_POPUP,
        "This deletes the vault file on disk. Every saved profile is gone. \
         You will Create vault with a new passphrase. Wrong-passphrase unlock \
         never does this on its own.",
        "Reset",
        &mut session.vault_reset_understood,
    ) {
        session.reset_vault();
    }
}

/// The prompt's **Unlock vault** or **Create vault** button. A passphrase the command would refuse
/// greys it out with a tooltip saying what to type, so no click is dropped without a refusal.
fn vault_pass_button(ui: &Ui, session: &mut Session, exists: bool) {
    let w = ui.content_region_avail()[0];
    let label = if exists {
        "Unlock vault"
    } else {
        "Create vault"
    };
    let usable = vault_pass_usable(&session.pass_scratch, exists);
    {
        let _off = (!usable).then(|| ui.begin_disabled());
        if ui.button_with_size(label, [w, 0.0]) {
            submit_vault_pass(session);
        }
    }
    if !usable {
        ui.set_item_tooltip(if exists {
            "type the vault passphrase"
        } else {
            "type a passphrase that is not only spaces"
        });
    }
}

/// Whether the vault prompt's button can send `typed`: Unlock takes the
/// passphrase exactly as typed (a vault made in the terminal may begin or
/// end with spaces) and needs some text; Create keeps the vault rule
/// (non-empty once trimmed). The prompt greys its button out otherwise.
fn vault_pass_usable(typed: &str, exists: bool) -> bool {
    if exists {
        !typed.is_empty()
    } else {
        !typed.trim().is_empty()
    }
}

/// Send the typed passphrase as is, for Unlock or Create; both front ends
/// store the typed text. Only an enabled button calls this
/// ([`vault_pass_usable`]).
fn submit_vault_pass(session: &mut Session) {
    let pass = Passphrase::from(session.pass_scratch.as_str());
    session.request_unlock(pass);
    session.pass_scratch.clear();
}

/// profile: orange current name (like script) plus Profiles (opens the
/// picker). Unlock prompt until the vault is open. Sits under WalkTo /
/// config, above debug.
pub(super) fn profile_section(ui: &Ui, session: &mut Session) {
    if !section_open(ui, session, "profile") {
        return;
    }
    if !session.core.vault_open() {
        vault_unlock_prompt(ui, session);
        return;
    }
    profile_combo(ui, session);
    let w = ui.content_region_avail()[0];
    if ui.button_with_size("Profiles", [w, 0.0]) {
        session.open_window(PanelWindow::Profiles);
    }
    ui.set_item_tooltip("pick or edit a vault profile");
}

/// Profile switcher: black field, orange current name, inverse arrow
/// (orange square, black chevron). **Profiles** still opens the picker.
fn profile_combo(ui: &Ui, session: &mut Session) {
    let names = session.profile_names();
    let preview = session
        .focused_name()
        .unwrap_or_else(|| "(none)".to_string());
    ui.set_next_item_width(-1.0);
    let black = [0.0, 0.0, 0.0, 1.0];
    let _frame = ui.push_style_color(StyleColor::FrameBg, black);
    let _frame_h = ui.push_style_color(StyleColor::FrameBgHovered, black);
    let _frame_a = ui.push_style_color(StyleColor::FrameBgActive, black);
    let _popup = ui.push_style_color(StyleColor::PopupBg, black);
    let _text = ui.push_style_color(StyleColor::Text, ACCENT);
    let opts = ComboBoxOptions::new().preview_mode(ComboBoxPreviewMode::Preview);
    if let Some(_open) = ui.begin_combo_with_flags("##profile", &preview, opts) {
        for name in &names {
            let selected = preview.as_str() == name;
            let _row = ui.push_style_color(StyleColor::Text, if selected { ACCENT } else { TEXT });
            if ui.selectable_config(name).selected(selected).build() {
                session.select(name);
            }
            if selected {
                ui.set_item_default_focus();
            }
        }
    }
    paint_inverse_combo_arrow(ui);
}

/// Cover the default combo chevron with an orange chip and a black arrow.
fn paint_inverse_combo_arrow(ui: &Ui) {
    let min = ui.item_rect_min();
    let max = ui.item_rect_max();
    let h = max[1] - min[1];
    if h <= scale_px(ui, 2.0) {
        return;
    }
    let x0 = max[0] - h;
    let dl = ui.get_window_draw_list();
    dl.add_rect([x0, min[1]], max, ACCENT).filled(true).build();
    let cx = x0 + h * 0.5;
    let cy = (min[1] + max[1]) * 0.5;
    let s = h * 0.22;
    dl.add_triangle(
        [cx - s, cy - s * 0.45],
        [cx + s, cy - s * 0.45],
        [cx, cy + s],
        [0.0, 0.0, 0.0, 1.0],
    )
    .filled(true)
    .build();
}

fn logout_enabled(vault_open: bool, eligibility: Option<LogoutEligibility>) -> bool {
    vault_open && eligibility.is_some_and(LogoutEligibility::eligible)
}

/// The Log in button's tooltip: why the click cannot fire yet, or what it
/// will do once it can.
fn login_tooltip(vault_open: bool, focused: &Option<String>) -> &'static str {
    if !vault_open {
        "unlock the vault first"
    } else if focused.is_none() {
        "pick a profile"
    } else {
        "handshake the focused profile"
    }
}

/// The Log out button's tooltip: the shared refusal while the vault is shut
/// or no profile is picked, then the eligibility's own outcome line.
fn logout_tooltip(
    vault_open: bool,
    focused: &Option<String>,
    eligibility: Option<LogoutEligibility>,
) -> &'static str {
    if !vault_open {
        "unlock the vault first"
    } else if focused.is_none() {
        "pick a profile"
    } else {
        match eligibility {
            Some(LogoutEligibility::RetryingLogin) => {
                "stop the focused slot's login retries — it stays in the picker"
            }
            Some(LogoutEligibility::Queued) => "cancel the focused slot's queued login",
            Some(LogoutEligibility::LoggingIn) => "cancel the focused slot's login",
            Some(LogoutEligibility::GuardParked) => {
                "end the parked session — its held script work is discarded"
            }
            Some(LogoutEligibility::LoggedIn) => {
                "log out the focused slot — it stays in the picker"
            }
            Some(LogoutEligibility::NotLoggedIn) | None => "the focused slot is not logged in",
        }
    }
}

/// Log in / Log out above WalkTo, always drawn. Log out follows the shared
/// [`LogoutEligibility`] projection (also Fleet's and the TUI's), so an unloaded or logged-out
/// profile cannot be latched accidentally.
pub(super) fn login_logout_row(ui: &Ui, session: &mut Session) {
    let avail = ui.content_region_avail()[0];
    let cells = scaled_button_cells(ui, avail, 2);
    let vault_open = session.core.vault_open();
    let focused = session.focused_name();
    let can_login = vault_open && focused.is_some();
    let eligibility = session.focused_logout_eligibility();
    let can_logout = logout_enabled(vault_open, eligibility);
    {
        let _off = (!can_login).then(|| ui.begin_disabled());
        if ui.button_with_size("Log in", [cells[0].0, 0.0]) {
            if let Some(name) = focused.as_deref() {
                session.login(name);
            }
        }
        ui.set_item_tooltip(login_tooltip(vault_open, &focused));
    }
    if cells[1].1 {
        gap_line(ui);
    }
    {
        let _off = (!can_logout).then(|| ui.begin_disabled());
        if ui.button_with_size("Log out", [cells[1].0, 0.0]) {
            if let Some(name) = focused.as_deref() {
                session.logout(name);
            }
        }
        ui.set_item_tooltip(logout_tooltip(vault_open, &focused, eligibility));
    }
}

/// WalkTo and Fleet share the action row. Fleet opens independently of the
/// Game/Grid wall, so the wall's rendering controls remain unchanged.
pub(super) fn walkto_button(ui: &Ui, session: &mut Session) {
    let avail = ui.content_region_avail()[0];
    let cells = scaled_button_cells(ui, avail, 2);
    if ui.button_with_size("WalkTo", [cells[0].0, 0.0]) {
        session.walkto_open = !session.walkto_open;
    }
    ui.set_item_tooltip("open the tile picker — close with the window ✕");
    if cells[1].1 {
        gap_line(ui);
    }
    if ui.button_with_size("Fleet", [cells[1].0, 0.0]) {
        session.open_window(PanelWindow::Fleet);
    }
    ui.set_item_tooltip("open the marked-bot Fleet window");
}
