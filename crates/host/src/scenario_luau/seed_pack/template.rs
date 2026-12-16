use std::collections::{BTreeMap, BTreeSet};

use super::model::{ParamKind, Template, TemplatePart};
use super::validate::{validate_command_name, validate_parameter_name};

pub(super) fn parse_template(
    source: &str,
    params: &BTreeMap<String, ParamKind>,
) -> Result<Template, String> {
    check_template_text(source)?;
    check_parameter_names(params)?;

    let (parts, used) = split_template(source, params)?;
    if used.len() != params.len() {
        return Err("seed pack template must use every declared parameter".into());
    }
    let Some(TemplatePart::Literal(first)) = parts.first() else {
        return Err("seed pack template must start with one command name".into());
    };
    let command_end = first
        .bytes()
        .position(|byte| byte == b' ')
        .unwrap_or(first.len());
    validate_command_name(&first[..command_end])?;
    if used.is_empty() {
        if command_end != first.len() || parts.len() != 1 {
            return Err("a command without parameters cannot contain raw argument text".into());
        }
    } else {
        validate_parameter_layout(first, command_end, &parts)?;
    }
    Ok(Template { parts })
}

/// The template text must be non-empty ASCII without control characters.
fn check_template_text(source: &str) -> Result<(), String> {
    if source.is_empty() || !source.is_ascii() {
        return Err("seed pack command template must be non-empty ASCII".into());
    }
    if source.bytes().any(|byte| byte.is_ascii_control()) {
        return Err("seed pack command template cannot contain control characters".into());
    }
    Ok(())
}

fn check_parameter_names(params: &BTreeMap<String, ParamKind>) -> Result<(), String> {
    for name in params.keys() {
        validate_parameter_name(name)?;
    }
    Ok(())
}

/// Splits the template into literal and parameter parts, recording each
/// parameter name it uses. Names must be declared and well-formed.
fn split_template(
    source: &str,
    params: &BTreeMap<String, ParamKind>,
) -> Result<(Vec<TemplatePart>, BTreeSet<String>), String> {
    let bytes = source.as_bytes();
    let mut parts = Vec::new();
    let mut used = BTreeSet::new();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor] == b'}' {
            return Err("seed pack template has an unmatched closing brace".into());
        }
        if bytes[cursor] == b'{' {
            let start = cursor + 1;
            let end = bytes[start..]
                .iter()
                .position(|byte| *byte == b'}')
                .map(|offset| start + offset)
                .ok_or("seed pack template has an unmatched opening brace")?;
            let name = &source[start..end];
            validate_parameter_name(name)?;
            if !params.contains_key(name) {
                return Err(format!(
                    "seed pack template uses undeclared parameter {name:?}"
                ));
            }
            used.insert(name.to_owned());
            parts.push(TemplatePart::Parameter(name.to_owned()));
            cursor = end + 1;
        } else {
            let start = cursor;
            while cursor < bytes.len() && !matches!(bytes[cursor], b'{' | b'}') {
                cursor += 1;
            }
            parts.push(TemplatePart::Literal(source[start..cursor].to_owned()));
        }
    }
    Ok((parts, used))
}

/// With parameters present, the command name must be followed only by spaces,
/// and every later literal must be a separator between placeholders.
fn validate_parameter_layout(
    first: &str,
    command_end: usize,
    parts: &[TemplatePart],
) -> Result<(), String> {
    if command_end == first.len() || !first[command_end..].bytes().all(|byte| byte == b' ') {
        return Err("seed pack command name must be separated from its parameters".into());
    }
    for (index, part) in parts.iter().enumerate().skip(1) {
        match part {
            TemplatePart::Literal(text) => {
                if index + 1 == parts.len() || !separator_text(text) {
                    return Err(
                        "seed pack template permits only spaces or commas outside placeholders"
                            .into(),
                    );
                }
            }
            TemplatePart::Parameter(_) => {
                if matches!(parts.get(index - 1), Some(TemplatePart::Parameter(_))) {
                    return Err("seed pack placeholders need a separator".into());
                }
            }
        }
    }
    Ok(())
}

fn separator_text(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| matches!(byte, b' ' | b','))
}
