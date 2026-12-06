//! Parsers for the record matchers, message filter and count end.

use serde_json::{Map, Value};

use super::args::constraint;
use super::args::empty;
use super::args::object;
use super::args::optional_int;
use super::args::skill;
use super::args::take_int;
use super::args::take_string;
use super::container::Container;
use super::container::CountEnd;
use super::container::InventoryMatcher;
use super::container::MessageMatcher;
use super::container::RecordMatcher;
use super::container::SilentMessageFilter;
use super::container::StatMatcher;
use super::container::TextMatcher;
use super::container::VarMatcher;

fn take_text_matcher_list(
    args: &mut Map<String, Value>,
    field: &str,
) -> Result<Vec<TextMatcher>, String> {
    let Some(value) = args.remove(field) else {
        return Ok(Vec::new());
    };
    let Value::Array(values) = value else {
        return Err(format!("{field}: expected text matcher list"));
    };
    values.into_iter().map(parse_text_matcher).collect()
}

fn parse_text_matcher(value: Value) -> Result<TextMatcher, String> {
    if let Value::String(text) = value {
        if (1..=160).contains(&text.len()) {
            return Ok(TextMatcher::Exact(text));
        }
        return Err("text matcher: expected 1–160 bytes of text".into());
    }
    let mut args = object(value, "text")?;
    let (key, matcher) = take_first_mode(&mut args)?;
    if args
        .keys()
        .any(|key| matches!(key.as_str(), "exact" | "contains" | "prefix"))
    {
        return Err("text matcher: use one matching mode".into());
    }
    let text = match matcher {
        Value::String(text) if (1..=160).contains(&text.len()) => text,
        _ => return Err("text matcher: expected 1–160 bytes of text".into()),
    };
    empty(&args)?;
    match key {
        "exact" => Ok(TextMatcher::Exact(text)),
        "contains" => Ok(TextMatcher::Contains(text)),
        _ => Ok(TextMatcher::Prefix(text)),
    }
}

/// The first declared matching mode, removed from `args` in declaration
/// order; the caller rejects a second mode left behind.
fn take_first_mode(args: &mut Map<String, Value>) -> Result<(&'static str, Value), String> {
    for key in ["exact", "contains", "prefix"] {
        if let Some(value) = args.remove(key) {
            return Ok((key, value));
        }
    }
    Err("text matcher: expected exact, contains, or prefix".into())
}

pub(super) fn parse_stat_matcher(value: Value) -> Result<StatMatcher, String> {
    // Shorthand: a bare skill name selects every field of that skill.
    let value = match value {
        Value::String(skill) => {
            Value::Object(Map::from_iter([("skill".into(), Value::String(skill))]))
        }
        value => value,
    };
    let mut args = object(value, "stat matcher")?;
    let matcher = StatMatcher {
        skill: skill(&mut args)?,
        base: args.remove("base").map(constraint).transpose()?,
        effective: args.remove("effective").map(constraint).transpose()?,
        xp: args.remove("xp").map(constraint).transpose()?,
    };
    empty(&args)?;
    Ok(matcher)
}

pub(super) fn parse_inventory_matcher(value: Value) -> Result<InventoryMatcher, String> {
    // Shorthand: a bare container name selects that whole container.
    let value = match value {
        Value::String(container) => Value::Object(Map::from_iter([(
            "container".into(),
            Value::String(container),
        )])),
        value => value,
    };
    let mut args = object(value, "inventory matcher")?;
    let matcher = InventoryMatcher {
        container: args.remove("container").map(Container::parse).transpose()?,
        slot: optional_int(&mut args, "slot", 0, i32::MAX)?,
        item: optional_int(&mut args, "item", 0, i32::MAX)?,
        delta: args.remove("delta").map(constraint).transpose()?,
    };
    // The value journal and the packet provider observe only the carried
    // and worn inventories; any other domain would read as empty history.
    if matches!(
        matcher.container,
        Some(Container::Bank | Container::Component(_))
    ) {
        return Err(
            "inventory matcher: container must be inventory or worn; no provider observes another domain"
                .into(),
        );
    }
    if matcher.container.is_none()
        && matcher.slot.is_none()
        && matcher.item.is_none()
        && matcher.delta.is_none()
    {
        return Err("inventory matcher: expected a selector".into());
    }
    empty(&args)?;
    Ok(matcher)
}

pub(super) fn parse_message_matcher(value: Value) -> Result<MessageMatcher, String> {
    let mut args = object(value, "message matcher")?;
    let matcher = MessageMatcher {
        type_: optional_int(&mut args, "type", 0, i32::MAX)?,
        text: args.remove("text").map(parse_text_matcher).transpose()?,
    };
    if matcher.type_.is_none() && matcher.text.is_none() {
        return Err("message matcher: expected type or text".into());
    }
    empty(&args)?;
    Ok(matcher)
}

pub(super) fn parse_var_matcher(value: Value) -> Result<VarMatcher, String> {
    let mut args = object(value, "var matcher")?;
    let matcher = VarMatcher {
        id: take_int(&mut args, "id", 0, i32::MAX)?,
        value: args.remove("value").map(constraint).transpose()?,
    };
    empty(&args)?;
    Ok(matcher)
}

pub(super) fn parse_record_matcher(value: Value) -> Result<RecordMatcher, String> {
    let mut args = object(value, "record")?;
    let kind = take_string(&mut args, "kind")?;
    let matcher = match kind.as_str() {
        "stat" => RecordMatcher::Stat(parse_stat_matcher(Value::Object(args))?),
        "inventory" => RecordMatcher::Inventory(parse_inventory_matcher(Value::Object(args))?),
        "message" => RecordMatcher::Message(parse_message_matcher(Value::Object(args))?),
        "var" => RecordMatcher::Var(parse_var_matcher(Value::Object(args))?),
        _ => return Err("record.kind: expected stat, inventory, message, or var".into()),
    };
    Ok(matcher)
}

pub(super) fn parse_silent_message_filter(value: Value) -> Result<SilentMessageFilter, String> {
    match value {
        Value::Bool(true) => Ok(SilentMessageFilter {
            type_: None,
            allow: Vec::new(),
        }),
        Value::Bool(false) => Err("messages: false is not an observation selector".into()),
        value => {
            let mut args = object(value, "messages")?;
            let filter = SilentMessageFilter {
                type_: optional_int(&mut args, "type", 0, i32::MAX)?,
                allow: take_text_matcher_list(&mut args, "allow")?,
            };
            if filter.type_.is_none() && filter.allow.is_empty() {
                return Err("messages: expected type or allow list".into());
            }
            empty(&args)?;
            Ok(filter)
        }
    }
}

pub(super) fn parse_count_end(value: Value) -> Result<CountEnd, String> {
    if let Some(mark) = value.as_u64().filter(|mark| *mark > 0) {
        return Ok(CountEnd::Mark(mark));
    }
    if let Value::String(label) = value {
        if (1..=160).contains(&label.len()) {
            return Ok(CountEnd::Label(label));
        }
    }
    Err("to: expected positive mark handle or label".into())
}
