//! Parse typed bank seat arguments from a JS start value.

use script::bank::request::{BankSeatArgs as Args, BankSeatOperation as Op, WithdrawLoadSelector};
use serde_json::Value;

use super::bank_access::{
    bank_destination, booth_access, optional_bool, parse_npc_access, parse_object_access,
    parse_open_access,
};
use super::bank_fields::{
    bank_boolean, bank_number, bank_object, bank_required_string, bank_string, bank_string_list,
};
use super::bank_immediate::{bank_category_overrides, bank_expected_pack};
use super::bank_location::parse_location_family;
use super::bank_values::{
    bank_i32, bank_js_number, bank_optional_tile, bank_positive_withdraw_count, bank_required_id,
    bank_required_lands_as, bank_safe_integer, bank_withdraw_threshold,
};

pub(super) fn parse_bank_start(family: &str, value: Value) -> Result<Args, String> {
    let object = bank_object(&value, "bank arguments")?;
    match family {
        "bank_op" => parse_bank_op(object),
        "bank_wait" => parse_bank_wait(object),
        "bank_task" => parse_bank_task(object),
        _ => parse_bank_family(family, object, &value),
    }
}

fn parse_bank_family(
    family: &str,
    object: &serde_json::Map<String, Value>,
    value: &Value,
) -> Result<Args, String> {
    match family {
        "bank_withdraw_load" => parse_withdraw_load(object),
        "bank_note_mode" => parse_note_mode(object),
        "bank_close" => parse_close(object),
        "bank_deposit" => parse_deposit(object),
        "bank_access" => parse_object_access(family, value),
        "bank_npc_access" => parse_npc_access(family, value),
        "bank_open_access" => parse_open_access(object),
        "bank_open" | "banking_open" | "bank_select" | "bank_nearest" => {
            parse_location_family(family, object)
        }
        _ => Err(format!("unknown bank family {family:?}")),
    }
}

fn parse_bank_op(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let kind = bank_required_string(object, "kind", None)?;
    match kind.as_str() {
        "deposit" => parse_deposit_label(object),
        "withdraw" => parse_withdraw_label(object),
        "withdraw-id" => parse_withdraw_id(object),
        "withdraw-x" => parse_withdraw_delta(object),
        "withdraw-x-id" => parse_withdraw_delta_id(object),
        _ => Err(format!("unknown bank operation {kind:?}")),
    }
}

fn parse_deposit_label(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::DepositLabel);
    args.set_item_name(Some(bank_required_string(object, "name", None)?));
    args.set_menu_op(Some(bank_required_string(object, "op", None)?));
    Ok(args)
}

fn parse_withdraw_label(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let amount = object.get("amount").unwrap_or(&Value::Null);
    let mut args = Args::new(Op::WithdrawLabel);
    args.set_item_name(Some(bank_required_string(object, "name", None)?));
    if let Some(label) = amount.as_str() {
        args.set_menu_op(Some(if label.eq_ignore_ascii_case("all") {
            "Withdraw All".into()
        } else {
            label.to_owned()
        }));
    } else {
        args.set_quantity(Some(bank_withdraw_threshold(amount)));
    }
    Ok(args)
}

fn parse_withdraw_id(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::WithdrawLabel);
    args.set_item_id(Some(bank_i32(
        object.get("id").ok_or("id is required")?,
        "id",
    )?));
    let op = bank_required_string(object, "op", None)?;
    args.set_menu_op(Some(
        if matches!(op.to_lowercase().as_str(), "withdraw-all" | "all") {
            "Withdraw All".into()
        } else {
            op.replace('-', " ")
        },
    ));
    Ok(args)
}

fn parse_withdraw_delta(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::WithdrawDelta);
    args.set_item_name(Some(bank_required_string(object, "name", None)?));
    args.set_quantity(Some(bank_positive_withdraw_count(
        object.get("count").unwrap_or(&Value::Null),
        "count",
    )?));
    Ok(args)
}

fn parse_withdraw_delta_id(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let id = bank_required_id(object.get("id").ok_or("id is required")?, "id")?;
    let mut args = Args::new(Op::WithdrawDelta);
    args.set_item_id(Some(id));
    args.set_quantity(Some(bank_positive_withdraw_count(
        object.get("count").unwrap_or(&Value::Null),
        "count",
    )?));
    args.set_lands_as_id(Some(bank_required_lands_as(
        object.get("lands_as").unwrap_or(&Value::Null),
    )?));
    Ok(args)
}

fn parse_withdraw_load(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::WithdrawLoad);
    args.set_withdraw_load_selector(Some(if let Some(id) = object.get("id") {
        WithdrawLoadSelector::Id(bank_required_id(id, "id")?)
    } else {
        WithdrawLoadSelector::Name(bank_required_string(object, "name", None)?)
    }));
    Ok(args)
}

fn parse_note_mode(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::SetNoteMode);
    args.set_note_mode(bank_boolean(object, "on", false)?);
    Ok(args)
}

fn parse_close(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::Close);
    args.set_timeout_ms(bank_number(object, "timeout_ms")?);
    Ok(args)
}

fn parse_deposit(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    if bank_boolean(object, "all", false)? {
        Ok(Args::new(Op::DepositAll))
    } else if object.get("keep").is_some_and(|keep| !keep.is_null()) {
        let mut args = Args::new(Op::DepositKeep);
        args.set_keep_names(bank_string_list(object.get("keep"), "keep")?);
        Ok(args)
    } else {
        check_deposit_batch(object.get("batch"))?;
        Ok(Args::new(Op::DepositMatch))
    }
}

/// Upstream `depositAllMatching(match, log, batchSize: 1 | 5 = 1)` (`Bank.ts:352-377`). The seat's
/// deposit loop clicks one row per pass, which is the default batch; a 5-row batch is not a seat
/// operation, so it is refused rather than run as 1.
fn check_deposit_batch(batch: Option<&Value>) -> Result<(), String> {
    match batch {
        None | Some(Value::Null) => Ok(()),
        Some(batch) if batch.as_f64() == Some(1.0) => Ok(()),
        Some(batch) => Err(format!(
            "batchSize {batch}: the native deposit loop clicks one row per pass"
        )),
    }
}

fn parse_bank_wait(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    match bank_required_string(object, "kind", None)?.as_str() {
        "ready" => {
            let mut args = Args::new(Op::WaitReady);
            args.set_timeout_ms(bank_number(object, "timeout_ms")?);
            Ok(args)
        }
        "snapshot-after" => {
            let mut args = Args::new(Op::WaitSnapshotAfter);
            args.set_timeout_ms(bank_number(object, "timeout_ms")?);
            args.set_baseline_generation(bank_number(object, "baseline_generation")?);
            Ok(args)
        }
        other => Err(format!("unknown bank wait kind {other:?}")),
    }
}

fn parse_bank_task(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    match bank_required_string(object, "kind", None)?.as_str() {
        "purge" => parse_purge(object),
        "coins" => parse_coins(object),
        "pace" => Ok(Args::new(Op::Pace)),
        "backpack" => {
            let mut args = Args::new(Op::BackpackReady);
            args.set_expected_pack(bank_expected_pack(object.get("expected"))?);
            Ok(args)
        }
        "sort" => {
            let mut args = Args::new(Op::Sort);
            args.set_category_overrides(bank_category_overrides(object.get("overrides"))?);
            Ok(args)
        }
        other => Err(format!("unknown bank task kind {other:?}")),
    }
}

fn parse_purge(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let mut args = Args::new(Op::PurgePack);
    args.set_keep_names(bank_string_list(object.get("keep"), "keep")?);
    args.set_stand(bank_optional_tile(object, "stand", None)?);
    args.set_destination(bank_destination(object.get("destination"))?);
    args.set_object_access(booth_access(object, "boothName", "boothOp")?);
    args.set_prefer_nearby(optional_bool(object, "preferNearby")?);
    args.set_obstacles(bank_string_list(object.get("obstacles"), "obstacles")?);
    Ok(args)
}

fn parse_coins(object: &serde_json::Map<String, Value>) -> Result<Args, String> {
    let need = bank_js_number(object.get("need").unwrap_or(&Value::Null));
    if !bank_safe_integer(need) {
        return Err("need must be a safe integer".into());
    }
    let mut args = Args::new(Op::WithdrawCoins);
    args.set_quantity(Some(need as i64));
    args.set_item_name(Some(
        bank_string(object, "coin_name", None)?.unwrap_or_else(|| "Coins".into()),
    ));
    Ok(args)
}
