use toml_edit::{Item, TableLike};

pub(super) fn required_item<'a>(
    table: &'a dyn TableLike,
    key: &str,
    context: &str,
) -> Result<&'a Item, String> {
    table
        .get(key)
        .ok_or_else(|| format!("{context} is missing required field {key:?}"))
}

pub(super) fn string_field<'a>(
    table: &'a dyn TableLike,
    key: &str,
    context: &str,
) -> Result<&'a str, String> {
    required_item(table, key, context)?
        .as_str()
        .ok_or_else(|| format!("{context} field {key:?} must be text"))
}

pub(super) fn integer_field(
    table: &dyn TableLike,
    key: &str,
    context: &str,
) -> Result<i32, String> {
    let value = required_item(table, key, context)?
        .as_integer()
        .ok_or_else(|| format!("{context} field {key:?} must be an integer"))?;
    i32::try_from(value)
        .map_err(|_| format!("{context} field {key:?} is outside signed 32-bit range"))
}

pub(super) fn ensure_fields(
    table: &dyn TableLike,
    allowed: &[&str],
    required: &[&str],
    context: &str,
) -> Result<(), String> {
    for (key, _) in table.iter() {
        let name = key;
        if !allowed.contains(&name) {
            return Err(format!("{context} has unknown field {name:?}"));
        }
    }
    for field in required {
        if !table.contains_key(field) {
            return Err(format!("{context} is missing required field {field:?}"));
        }
    }
    Ok(())
}
