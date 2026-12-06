//! Script-body scanning primitives: quoted-string skipping, `@label` and
//! `~proc` call extraction, and argument-list parsing shared by the rs2 block
//! parser and the hunter reachability walk.

pub(crate) fn skip_quoted_string(bytes: &[u8], mut index: usize) -> usize {
    index += 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = (index + 2).min(bytes.len()),
            b'"' => {
                index += 1;
                break;
            }
            _ => index += 1,
        }
    }
    index
}

pub(crate) fn parse_args(after_open: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut in_str = false;
    for ch in after_open.chars() {
        match ch {
            '"' if !in_str => in_str = true,
            '"' if in_str => in_str = false,
            '(' if !in_str => {
                depth += 1;
                cur.push(ch);
            }
            ')' if !in_str && depth == 0 => {
                let arg = cur.trim();
                if !arg.is_empty() || !args.is_empty() {
                    args.push(arg.to_string());
                }
                return Some(args);
            }
            ')' if !in_str => {
                depth -= 1;
                cur.push(ch);
            }
            ',' if !in_str && depth == 0 => {
                args.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    None
}

pub(crate) fn at_names(body: &str) -> Vec<(String, Vec<String>)> {
    let mut names = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i = skip_quoted_string(bytes, i);
            continue;
        }
        if bytes[i] == b'@' {
            let end = identifier_end(bytes, i + 1);
            if end > i + 1 {
                let args = bytes
                    .get(end)
                    .filter(|byte| **byte == b'(')
                    .and_then(|_| parse_args(&body[end + 1..]))
                    .unwrap_or_default();
                names.push((body[i + 1..end].to_string(), args));
            }
            i = end;
        } else {
            i += 1;
        }
    }
    names
}

/// End of the identifier token starting at `start` (exclusive of the token's
/// first character, which the caller has already seen).
fn identifier_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    end
}

pub(crate) fn extract_proc_calls(body: &str) -> Vec<(String, Vec<String>)> {
    let mut calls = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i = skip_quoted_string(bytes, i);
            continue;
        }
        if bytes[i] == b'~' {
            let end = identifier_end(bytes, i + 1);
            if end > i + 1 {
                let args = call_args_at(body, bytes, end).unwrap_or_default();
                calls.push((body[i + 1..end].to_string(), args));
                i = end;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    calls
}

pub(crate) fn parsed_call_args(body: &str, call_name: &str) -> Vec<Vec<String>> {
    let bytes = body.as_bytes();
    let mut calls = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            index = skip_quoted_string(bytes, index);
            continue;
        }
        if bytes[index].is_ascii_alphabetic() || bytes[index] == b'_' {
            let start = index;
            index = identifier_end(bytes, index);
            if &body[start..index] == call_name {
                if let Some(args) = call_args_at(body, bytes, index) {
                    calls.push(args);
                }
            }
            continue;
        }
        index += 1;
    }
    calls
}
/// Argument list of a call whose identifier ended at `end`: whitespace, then
/// a parenthesised list when present.
fn call_args_at(body: &str, bytes: &[u8], end: usize) -> Option<Vec<String>> {
    let mut open = end;
    while bytes
        .get(open)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        open += 1;
    }
    if bytes.get(open) == Some(&b'(') {
        return parse_args(&body[open + 1..]);
    }
    None
}

pub(crate) fn multi_labels(body: &str) -> Vec<(String, Vec<String>)> {
    let mut labels = Vec::new();
    for n in 2..=5 {
        let name = format!("@multi{n}");
        if let Some(args) = first_call_args(body, &name) {
            labels.extend(multi_label_names(&args));
        }
    }
    labels
}

/// Keeps the odd positional arguments of an `@multiN` call that are valid
/// script identifiers.
fn multi_label_names(args: &[String]) -> Vec<(String, Vec<String>)> {
    args.iter()
        .enumerate()
        .filter(|(index, _)| index % 2 == 1)
        .map(|(_, arg)| arg.trim())
        .filter(|ident| is_script_token(ident))
        .map(|ident| (ident.to_string(), Vec::new()))
        .collect()
}

fn is_script_token(value: &str) -> bool {
    value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && value.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
}

pub(crate) fn first_call_args(body: &str, func: &str) -> Option<Vec<String>> {
    let needle = format!("{func}(");
    let pos = body.find(&needle)?;
    parse_args(&body[pos + needle.len()..])
}
