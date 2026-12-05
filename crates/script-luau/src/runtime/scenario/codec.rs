use mlua::{MultiValue, Table, Value};
use script::surface::extension::{
    ExtensionValue, EXTENSION_MAX_BYTES, EXTENSION_MAX_DEPTH, EXTENSION_MAX_LEAVES,
    EXTENSION_MAX_TEXT_BYTES,
};

#[cfg(feature = "scenario-luau")]
struct ScenarioValueBudget {
    bytes: usize,
    leaves: usize,
}

#[cfg(feature = "scenario-luau")]
impl ScenarioValueBudget {
    fn new() -> Self {
        Self {
            bytes: 2,
            leaves: 0,
        }
    }

    fn add_bytes(&mut self, bytes: usize) -> Result<(), &'static str> {
        self.bytes = self
            .bytes
            .checked_add(bytes)
            .filter(|bytes| *bytes <= EXTENSION_MAX_BYTES)
            .ok_or("scenario arguments exceed the encoded byte bound")?;
        Ok(())
    }

    fn add_leaf(&mut self, encoded_bytes: usize) -> Result<(), &'static str> {
        self.leaves = self
            .leaves
            .checked_add(1)
            .filter(|leaves| *leaves <= EXTENSION_MAX_LEAVES)
            .ok_or("scenario arguments exceed the scalar leaf bound")?;
        self.add_bytes(encoded_bytes)
    }
}

#[cfg(feature = "scenario-luau")]
pub(super) fn scenario_arguments(values: MultiValue) -> Result<ExtensionValue, &'static str> {
    let mut budget = ScenarioValueBudget::new();
    let mut arguments = Vec::new();
    for value in values {
        if !arguments.is_empty() {
            budget.add_bytes(1)?;
        }
        arguments.push(scenario_argument(value, 1, &mut budget)?);
    }
    let arguments = ExtensionValue::List(arguments);
    arguments
        .validate_bounded()
        .map_err(|_| "scenario arguments exceed plain-value bounds")?;
    Ok(arguments)
}

#[cfg(feature = "scenario-luau")]
fn scenario_argument(
    value: Value,
    depth: usize,
    budget: &mut ScenarioValueBudget,
) -> Result<ExtensionValue, &'static str> {
    if depth > EXTENSION_MAX_DEPTH {
        return Err("scenario arguments exceed the nesting depth bound");
    }
    match value {
        Value::String(value) => scenario_text(value, budget),
        Value::Boolean(value) => {
            budget.add_leaf(scenario_boolean_len(value))?;
            Ok(ExtensionValue::Boolean(value))
        }
        Value::Integer(value) => {
            budget.add_leaf(scenario_integer_len(value))?;
            Ok(ExtensionValue::Integer(value))
        }
        Value::Number(value) => scenario_number(value, budget),
        Value::Table(table) => scenario_table(table, depth, budget),
        _ => Err("scenario arguments must be bounded plain values"),
    }
}

#[cfg(feature = "scenario-luau")]
fn scenario_number(
    value: f64,
    budget: &mut ScenarioValueBudget,
) -> Result<ExtensionValue, &'static str> {
    if !value.is_finite() {
        return Err("scenario number arguments must be finite");
    }
    budget.add_leaf(24)?;
    Ok(ExtensionValue::Number(value))
}

#[cfg(feature = "scenario-luau")]
fn scenario_boolean_len(value: bool) -> usize {
    if value {
        4
    } else {
        5
    }
}

#[cfg(feature = "scenario-luau")]
fn scenario_text(
    value: mlua::LuaString,
    budget: &mut ScenarioValueBudget,
) -> Result<ExtensionValue, &'static str> {
    let bytes = value.as_bytes();
    let text = std::str::from_utf8(bytes.as_ref())
        .map_err(|_| "scenario string arguments must be valid UTF-8")?;
    budget.add_leaf(scenario_json_string_len(text))?;
    Ok(ExtensionValue::String(text.to_owned()))
}

#[cfg(feature = "scenario-luau")]
fn scenario_table(
    table: Table,
    depth: usize,
    budget: &mut ScenarioValueBudget,
) -> Result<ExtensionValue, &'static str> {
    budget.add_bytes(2)?;
    let mut entries = TableEntries::default();
    for (count, pair) in table.pairs::<Value, Value>().enumerate() {
        if count >= EXTENSION_MAX_LEAVES {
            return Err("scenario arguments exceed the scalar leaf bound");
        }
        let (key, value) = pair.map_err(|_| "scenario argument table could not be read")?;
        if count > 0 {
            budget.add_bytes(1)?;
        }
        entries.add(key, value, depth, budget)?;
    }
    entries.finish()
}

#[cfg(feature = "scenario-luau")]
#[derive(Default)]
struct TableEntries {
    kind: Option<bool>,
    named: Vec<(String, ExtensionValue)>,
    indexed: Vec<(usize, ExtensionValue)>,
}

#[cfg(feature = "scenario-luau")]
impl TableEntries {
    fn add(
        &mut self,
        key: Value,
        value: Value,
        depth: usize,
        budget: &mut ScenarioValueBudget,
    ) -> Result<(), &'static str> {
        match key {
            Value::String(key) => {
                if self.kind == Some(false) {
                    return Err("scenario tables cannot mix named and positional keys");
                }
                self.kind = Some(true);
                self.named
                    .push(scenario_named_pair(key, value, depth, budget)?);
            }
            Value::Integer(index) if index > 0 => {
                if self.kind == Some(true) {
                    return Err("scenario tables cannot mix named and positional keys");
                }
                self.kind = Some(false);
                self.indexed
                    .push(scenario_indexed_pair(index, value, depth, budget)?);
            }
            _ => return Err("scenario tables need string or positive integer keys"),
        }
        Ok(())
    }

    fn finish(self) -> Result<ExtensionValue, &'static str> {
        if self.kind == Some(false) {
            scenario_list(self.indexed)
        } else {
            scenario_named(self.named)
        }
    }
}

#[cfg(feature = "scenario-luau")]
fn scenario_named_pair(
    key: mlua::LuaString,
    value: Value,
    depth: usize,
    budget: &mut ScenarioValueBudget,
) -> Result<(String, ExtensionValue), &'static str> {
    let bytes = key.as_bytes();
    let text = std::str::from_utf8(bytes.as_ref())
        .map_err(|_| "scenario table keys must be valid UTF-8")?;
    if text.len() > EXTENSION_MAX_TEXT_BYTES {
        return Err("scenario table key exceeds the text bound");
    }
    budget.add_bytes(scenario_json_string_len(text).saturating_add(1))?;
    let value = scenario_argument(value, depth + 1, budget)?;
    Ok((text.to_owned(), value))
}

#[cfg(feature = "scenario-luau")]
fn scenario_indexed_pair(
    index: i64,
    value: Value,
    depth: usize,
    budget: &mut ScenarioValueBudget,
) -> Result<(usize, ExtensionValue), &'static str> {
    let index = usize::try_from(index)
        .ok()
        .filter(|index| *index <= EXTENSION_MAX_BYTES)
        .ok_or("scenario positional table index exceeds the bound")?;
    Ok((index, scenario_argument(value, depth + 1, budget)?))
}

#[cfg(feature = "scenario-luau")]
fn scenario_list(
    mut indexed: Vec<(usize, ExtensionValue)>,
) -> Result<ExtensionValue, &'static str> {
    indexed.sort_unstable_by_key(|(index, _)| *index);
    let values = indexed
        .into_iter()
        .enumerate()
        .map(|(offset, (index, value))| {
            (index == offset + 1)
                .then_some(value)
                .ok_or("scenario positional tables must be dense")
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ExtensionValue::List(values))
}

#[cfg(feature = "scenario-luau")]
fn scenario_named(
    mut named: Vec<(String, ExtensionValue)>,
) -> Result<ExtensionValue, &'static str> {
    named.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    Ok(ExtensionValue::Named(named))
}

#[cfg(feature = "scenario-luau")]
fn scenario_integer_len(value: i64) -> usize {
    let mut magnitude = i128::from(value).abs();
    let mut digits = 1;
    while magnitude >= 10 {
        magnitude /= 10;
        digits += 1;
    }
    digits + usize::from(value < 0)
}

#[cfg(feature = "scenario-luau")]
fn scenario_json_string_len(value: &str) -> usize {
    let mut bytes = 2usize;
    for character in value.chars() {
        bytes = bytes.saturating_add(match character {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{08}' | '\u{0c}' => 2,
            character if character <= '\u{1f}' => 6,
            character => character.len_utf8(),
        });
    }
    bytes
}
