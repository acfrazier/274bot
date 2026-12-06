//! Cache-slot index of a bank result's schema: which optional fields exist.
use super::shapes::{BANK_ACCESS_SHAPES, BANK_REQUIREMENT_SHAPES};

/// Return the index of a schema shape. The product of two approach forms,
/// five access forms, and eight requirement forms bounds this cache at 80.
pub(super) fn bank_result_shape_index(value: &serde_json::Value) -> Result<usize, String> {
    let fields = value
        .as_object()
        .ok_or_else(|| "bank result is not an object".to_string())?;
    let approach = usize::from(fields.contains_key("approach"));
    let access_shape = access_shape_index(fields)?;
    let requirement_shape = requirement_shape_index(fields)?;
    Ok(
        (approach * BANK_ACCESS_SHAPES + access_shape) * BANK_REQUIREMENT_SHAPES
            + requirement_shape,
    )
}

fn access_shape_index(
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<usize, String> {
    match (fields.get("npcAccess"), fields.get("access")) {
        (None, None) => Ok(0),
        (Some(access), None) => {
            let access = access
                .as_object()
                .ok_or_else(|| "bank result npcAccess is not an object".to_string())?;
            Ok(if access.contains_key("choose") { 2 } else { 1 })
        }
        (None, Some(access)) => {
            let access = access
                .as_object()
                .ok_or_else(|| "bank result access is not an object".to_string())?;
            Ok(if access.contains_key("openFirst") {
                4
            } else {
                3
            })
        }
        (Some(_), Some(_)) => Err("bank result has both npcAccess and access".into()),
    }
}

fn requirement_shape_index(
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<usize, String> {
    let Some(value) = fields.get("requires") else {
        return Ok(0);
    };
    let requirements = value
        .as_object()
        .ok_or_else(|| "bank result requires is not an object".to_string())?;
    let skill = usize::from(requirements.contains_key("skill"));
    let quest = usize::from(requirements.contains_key("quest")) << 1;
    let setting = usize::from(requirements.contains_key("setting")) << 2;
    let shape = skill | quest | setting;
    if shape == 0 {
        return Err("bank result requires has no schema fields".into());
    }
    Ok(shape)
}
