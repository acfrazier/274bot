//! Bank open, select and nearest starts: the stand, booth and destination they walk to.

use script::bank::request::{BankSeatArgs as Args, BankSeatOperation as Op};
use serde_json::Value;

use super::bank_access::{bank_destination, booth_access};
use super::bank_fields::{bank_boolean, bank_number, bank_string_list, optional_bool};
use super::bank_values::bank_optional_tile;
use crate::bank::compat::bank_string;

pub(super) fn parse_location_family(
    family: &str,
    object: &serde_json::Map<String, Value>,
) -> Result<Args, String> {
    match family {
        "bank_open" => parse_open(object),
        "banking_open" => parse_banking_open(object, Op::Open),
        "bank_select" => parse_select(object),
        "bank_nearest" => parse_nearest(object),
        _ => Err(format!("unknown bank family {family:?}")),
    }
}

fn parse_open(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mode = bank_string(object, "mode", None)?.unwrap_or_default();
    let stand = bank_optional_tile(object, "stand", None)?;
    let object_access = booth_access(object, "booth_name", "booth_action")?;
    let operation = match mode.as_str() {
        "open-booth" => Op::OpenBooth,
        "open-nearest" => Op::OpenNearest,
        "open-nearest-world" => Op::OpenNearestWorld,
        _ => return Err(format!("unknown bank open mode {mode:?}")),
    };
    let mut args = Args::new(operation);
    args.set_stand(stand);
    args.set_object_access(object_access);
    Ok(args)
}

pub(super) fn parse_banking_open(
    object: &serde_json::Map<String, Value>,
    operation: Op,
) -> Result<Args, String> {
    let mut args = Args::new(operation);
    if operation == Op::PurgePack {
        args.set_keep_names(bank_string_list(object.get("keep"), "keep")?);
    }
    args.set_stand(bank_optional_tile(object, "stand", None)?);
    args.set_destination(bank_destination(object.get("destination"))?);
    args.set_object_access(booth_access(object, "boothName", "boothOp")?);
    args.set_prefer_nearby(optional_bool(object, "preferNearby")?);
    if operation == Op::Open {
        args.set_nearby_radius(bank_number(object, "nearbyRadius")?);
    }
    args.set_obstacles(bank_string_list(object.get("obstacles"), "obstacles")?);
    Ok(args)
}

fn parse_select(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::Select);
    args.set_stand(bank_optional_tile(object, "from", None)?);
    args.set_allow_wilderness(optional_bool(object, "allow_wilderness")?);
    args.set_use_mage_bank(optional_bool(object, "use_mage_bank")?);
    args.set_use_zanaris_bank(optional_bool(object, "use_zanaris_bank")?);
    Ok(args)
}

fn parse_nearest(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::BankNearest);
    args.set_destination(bank_destination(object.get("destination"))?);
    args.set_object_access(booth_access(object, "booth_name", "booth_op")?);
    args.set_return_to(bank_optional_tile(object, "return_to", None)?);
    args.set_deposit_all(bank_boolean(object, "deposit_all", false)?);
    args.set_common_junk(bank_boolean(object, "common_junk", true)?);
    Ok(args)
}
