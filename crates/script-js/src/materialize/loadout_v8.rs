//! Keeps the loadouts the host posted to this isolate, so the compat
//! `selectedLoadout` accessor reads them in Rust instead of JS echoing them
//! back.

use std::cell::RefCell;

use api::loadout::Loadout;

thread_local! {
    /// The loadouts the host posted to this thread's isolate
    /// (`IsolateCmd::Loadouts`).
    static POSTED: RefCell<Vec<Loadout>> = const { RefCell::new(Vec::new()) };
}

/// Replace this isolate's posted loadouts.
pub(crate) fn post(rows: Vec<Loadout>) {
    POSTED.with(|posted| *posted.borrow_mut() = rows);
}

/// `selectedLoadout(bag)`: the resolved saved script loadout, or `null` when
/// the compat JS setting is blank and the operator has no saved rows.
pub(crate) fn selected_compat(wanted: &str) -> Result<serde_json::Value, String> {
    POSTED.with(|posted| selected_compat_rows(posted.borrow().as_slice(), wanted))
}

fn selected_compat_rows(rows: &[Loadout], wanted: &str) -> Result<serde_json::Value, String> {
    let row = script::loadouts_store::resolve_compat_script_loadout_setting(rows, Some(wanted))
        .map_err(|error| error.to_string())?;
    serde_json::to_value(row).map_err(|error| format!("serialize selected loadout: {error}"))
}
