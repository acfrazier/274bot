//! Rejected predicate names: these have a signature in the file-check table but
//! are explicitly unavailable in a File run, so parsing fails with a targeted
//! message instead of the generic "unavailable or forbidden" one.

use serde_json::{Map, Value};

use super::check::FileCheck;

pub(super) fn parse_rejected(
    name: &str,
    _args: &mut Map<String, Value>,
) -> Result<Option<FileCheck>, String> {
    match name {
        "login_packets" => {
            Err("login_packets: packet family/form history is unavailable in a File check".into())
        }
        "varp" | "varp_exact" => Err(format!(
            "{name}: no per-id receive witness in a File snapshot"
        )),
        "logged_out" => Err("logged_out is runner-owned, not a File snapshot check".into()),
        "script_receipt"
        | "script_running"
        | "script_idle"
        | "clue_protect_window"
        | "world_speed_changed" => Err(format!(
            "{name}: table-only state is unavailable in a File check"
        )),
        _ => Ok(None),
    }
}
