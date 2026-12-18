//! Bank object, NPC and destination access arguments.

use script::bank::request::{BankSeatArgs as Args, BankSeatOperation as Op};
use serde_json::Value;

use super::bank_values::bank_tile;
use crate::bank::compat::{bank_field, bank_npc_access, bank_object, bank_string, object_access};
use api::domain::{BANK_BOOTH_NAME, BANK_QUICK_ACTION};

fn bank_access(
    value: &Value,
    description: &str,
) -> Result<script::bank::request::BankSeatObjectAccess, String> {
    let object = bank_object(value, description)?;
    object_access(object, bank_field(object, "open_first", Some("openFirst")))
}

pub(super) fn bank_optional_access(
    value: Option<&Value>,
    description: &str,
) -> Result<Option<script::bank::request::BankSeatObjectAccess>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => bank_access(value, description).map(Some),
    }
}

pub(super) fn bank_optional_npc_access(
    value: Option<&Value>,
    description: &str,
) -> Result<Option<script::bank::request::BankSeatNpcAccess>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => bank_npc_access(value, description).map(Some),
    }
}

pub(super) fn bank_destination(
    value: Option<&Value>,
) -> Result<Option<script::bank::request::BankSeatDestination>, String> {
    use script::bank::request::BankSeatDestination;
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let object = bank_object(value, "destination")?;
    let tile_value = object.get("tile").unwrap_or(value);
    Ok(Some(BankSeatDestination::new(
        bank_tile(tile_value, "destination.tile")?,
        bank_optional_access(
            bank_field(object, "object_access", Some("access")),
            "destination.access",
        )?,
        bank_optional_npc_access(
            bank_field(object, "npc_access", Some("npcAccess")),
            "destination.npcAccess",
        )?,
    )))
}

/// The booth object access a `name`/`op` key pair names, or none when both keys are absent.
pub(super) fn booth_access(
    object: &serde_json::Map<String, Value>,
    name_key: &str,
    op_key: &str,
) -> Result<Option<script::bank::request::BankSeatObjectAccess>, String> {
    use script::bank::request::BankSeatObjectAccess;
    let name = bank_string(object, name_key, None)?;
    let op = bank_string(object, op_key, None)?;
    Ok(match (name, op) {
        (None, None) => None,
        (name, op) => Some(BankSeatObjectAccess::new(
            name.unwrap_or_else(|| BANK_BOOTH_NAME.into()),
            op.unwrap_or_else(|| BANK_QUICK_ACTION.into()),
            None,
            None,
        )),
    })
}

/// `bank_access`: the object access the seat opens.
pub(super) fn parse_object_access(family: &str, value: &Value) -> Result<Args, String> {
    let mut args = Args::new(Op::OpenObject);
    args.set_object_access(Some(bank_access(value, family)?));
    Ok(args)
}

/// `bank_npc_access`: the NPC access the seat opens.
pub(super) fn parse_npc_access(family: &str, value: &Value) -> Result<Args, String> {
    let mut args = Args::new(Op::OpenNpc);
    args.set_npc_access(Some(bank_npc_access(value, family)?));
    Ok(args)
}

/// `bank_open_access`: whichever of the object, NPC and fallback accesses the start names.
pub(super) fn parse_open_access(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::OpenAccess);
    args.set_object_access(bank_optional_access(
        bank_field(object, "access", None),
        "access",
    )?);
    args.set_npc_access(bank_optional_npc_access(
        bank_field(object, "npc_access", Some("npcAccess")),
        "npc_access",
    )?);
    args.set_fallback_access(bank_optional_access(
        bank_field(object, "fallback", None),
        "fallback",
    )?);
    Ok(args)
}
