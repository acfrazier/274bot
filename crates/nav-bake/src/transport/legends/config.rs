//! Pack and script lookups for the legends producers: unique pack ids,
//! unique script constants and the one `[config]` block of a loc.
use super::*;

pub(super) fn unique_pack_id(content_root: &Path, table: &str, name: &str) -> Option<i32> {
    let text = fs::read_to_string(content_root.join("pack").join(table)).ok()?;
    let mut ids = Vec::new();
    let mut counts = HashMap::<i32, usize>::new();
    for raw in text.lines() {
        let line = raw.split("//").next()?.trim();
        let Some((id, value)) = line.split_once('=') else {
            continue;
        };
        let Ok(id) = id.trim().parse::<i32>() else {
            continue;
        };
        *counts.entry(id).or_default() += 1;
        if value.trim() == name {
            ids.push(id);
        }
    }
    let [id] = ids.as_slice() else {
        return None;
    };
    (counts.get(id) == Some(&1)).then_some(*id)
}

pub(super) fn unique_constant(content_root: &Path, relative: &str, name: &str) -> Option<i32> {
    let text = fs::read_to_string(content_root.join("scripts").join(relative)).ok()?;
    let mut values = Vec::new();
    for raw in text.lines() {
        let line = raw.split("//").next()?.trim();
        let Some(constant) = line.strip_prefix('^') else {
            continue;
        };
        let Some((key, value)) = constant.split_once('=') else {
            continue;
        };
        if key.trim() == name {
            values.push(value.trim().parse::<i32>().ok()?);
        }
    }
    let [value] = values.as_slice() else {
        return None;
    };
    Some(*value)
}

pub(super) fn unique_loc_config(
    content_root: &Path,
    relative: &str,
    name: &str,
) -> Option<LocConfig> {
    let text = fs::read_to_string(content_root.join("scripts").join(relative)).ok()?;
    let builder = single_loc_block(&text, name)?;
    Some(LocConfig {
        op1: one_config_value(builder.op1)?,
        active: optional_config_value(builder.active)?,
        blockwalk: optional_config_value(builder.blockwalk)?,
        next_stage: one_config_value(builder.next_stage)?,
    })
}

/// The fields of the only `[name]` block in `text`; `None` when the name has
/// no block or more than one.
fn single_loc_block(text: &str, name: &str) -> Option<LocConfigBuilder> {
    let mut count = 0;
    let mut current = false;
    let mut builder = LocConfigBuilder::default();
    for raw in text.lines() {
        let line = raw.split("//").next()?.trim();
        if let Some(config_name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if current {
                count += 1;
            }
            current = config_name == name;
            if current {
                builder = LocConfigBuilder::default();
            }
            continue;
        }
        if !current {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            record_config_field(&mut builder, key.trim(), value.trim());
        }
    }
    if current {
        count += 1;
    }
    (count == 1).then_some(builder)
}

/// Store one `key=value` line of a loc config block.
fn record_config_field(builder: &mut LocConfigBuilder, key: &str, value: &str) {
    match key {
        "op1" => builder.op1.push(value.to_string()),
        "active" => builder.active.push(value.to_string()),
        "blockwalk" => builder.blockwalk.push(value.to_string()),
        "param" => record_param(builder, value),
        _ => {}
    }
}

/// A `param=` value: `next_loc_stage,<value>` records the stage loc.
fn record_param(builder: &mut LocConfigBuilder, value: &str) {
    if let Some((param, value)) = value.split_once(',') {
        if param.trim() == "next_loc_stage" {
            builder.next_stage.push(value.trim().to_string());
        }
    } else if value.starts_with("next_loc_stage") {
        builder.next_stage.push(String::new());
    }
}

fn one_config_value(values: Vec<String>) -> Option<String> {
    let [value] = values.as_slice() else {
        return None;
    };
    Some(value.clone())
}

fn optional_config_value(values: Vec<String>) -> Option<Option<String>> {
    match values.as_slice() {
        [] => Some(None),
        [value] => Some(Some(value.clone())),
        _ => None,
    }
}
