use super::*;

pub(in crate::scenario_luau) struct SeedSources<'a> {
    pub(super) cheat_handler: &'a str,
    pub(super) stat_encoder: &'a str,
    pub(super) network_player: &'a str,
    pub(super) controls_varp: &'a str,
    pub(super) controls_interface: &'a str,
    pub(super) cheat_other: &'a str,
    pub(super) cheat_clear_inventory: &'a str,
    pub(super) cheat_bank: &'a str,
    pub(super) cheat_debug: &'a str,
}

pub(in crate::scenario_luau) fn verify_seed_sources(
    sources: SeedSources<'_>,
) -> Result<(), String> {
    let SeedSources {
        cheat_handler,
        stat_encoder,
        network_player,
        controls_varp,
        controls_interface,
        cheat_other,
        cheat_clear_inventory,
        cheat_bank,
        cheat_debug,
    } = sources;
    verify_cheat_handler(cheat_handler)?;
    verify_stat_receipts(stat_encoder, network_player)?;
    verify_run_controls(controls_varp, controls_interface, cheat_other)?;
    verify_clear_scripts(cheat_clear_inventory, cheat_bank, cheat_debug)
}

/// Every seed command the client cheat handler must dispatch, and its stat lookup.
fn verify_cheat_handler(cheat_handler: &str) -> Result<(), String> {
    let handler = cheat_handler.to_ascii_lowercase();
    for command in [
        "tele",
        "give",
        "givebank",
        "setstat",
        "advancestat",
        "getvar",
        "setvar",
    ] {
        if !handler.contains(&format!("cmd === '{command}'")) {
            return Err(format!(
                "selected engine cheat handler is missing {command}"
            ));
        }
    }
    if !cheat_handler.contains("PlayerStatMap.get(args[0].toUpperCase())") {
        return Err("selected engine has no uppercase stat command lookup".into());
    }
    Ok(())
}

fn verify_stat_receipts(stat_encoder: &str, network_player: &str) -> Result<(), String> {
    if !stat_encoder.contains("xp")
        || !stat_encoder.contains("10")
        || !network_player.contains("stat")
    {
        return Err("selected engine stat receipt sources are incomplete".into());
    }
    Ok(())
}

/// Both run controls must bind to `option_run`, and the energy cheat must enable run.
fn verify_run_controls(
    controls_varp: &str,
    controls_interface: &str,
    cheat_other: &str,
) -> Result<(), String> {
    if !controls_varp.contains("option_run") || controls_interface.matches("option_run").count() < 2
    {
        return Err("selected content does not bind both run controls to option_run".into());
    }
    let other = compact_source(cheat_other);
    if !other.contains("healenergy(10000)") || !other.contains("p_run(^player_run_on)") {
        return Err("selected energy cheat does not restore energy and enable run".into());
    }
    Ok(())
}

fn verify_clear_scripts(
    cheat_clear_inventory: &str,
    cheat_bank: &str,
    cheat_debug: &str,
) -> Result<(), String> {
    if !cheat_clear_inventory.contains(INVENTORY_WIPED) {
        return Err("selected clear-inventory script is missing its direct reply".into());
    }
    let bank = cheat_bank.to_ascii_lowercase();
    if !bank.contains("[debugproc,clearbank]") {
        return Err("selected bank script is missing its bank clear command".into());
    }
    if !cheat_debug.contains(ACCESS_REFUSAL) {
        return Err("selected engine does not expose the protected-action refusal".into());
    }
    Ok(())
}

pub(in crate::scenario_luau) fn compact_source(source: &str) -> String {
    source
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect()
}

pub(in crate::scenario_luau) fn parse_named_constant(
    source: &str,
    name: &str,
) -> Result<i32, String> {
    let mut found = None;
    for raw_line in source.lines() {
        let line = raw_line.split("//").next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != name {
            continue;
        }
        if found.is_some() {
            return Err("selected content constant is duplicated".into());
        }
        found = Some(
            value
                .trim()
                .parse::<i32>()
                .map_err(|_| "selected content constant is not an integer".to_string())?,
        );
    }
    found.ok_or_else(|| "selected content constant is missing".into())
}

/// Comment and string state of the engine-source scanner.
#[derive(Default)]
struct LexState {
    quote: u8,
    escaped: bool,
    line_comment: bool,
    block_comment: bool,
}

/// Skips one byte of comment or string text at `index`. Returns the next index,
/// or `None` when `index` starts code.
fn skip_non_code(bytes: &[u8], index: usize, state: &mut LexState) -> Option<usize> {
    let byte = bytes[index];
    if state.line_comment {
        if byte == b'\n' {
            state.line_comment = false;
        }
        return Some(index + 1);
    }
    if state.block_comment {
        return Some(if byte == b'*' && bytes.get(index + 1) == Some(&b'/') {
            state.block_comment = false;
            index + 2
        } else {
            index + 1
        });
    }
    if state.quote != 0 {
        if state.escaped {
            state.escaped = false;
        } else if byte == b'\\' {
            state.escaped = true;
        } else if byte == state.quote {
            state.quote = 0;
        }
        return Some(index + 1);
    }
    None
}

/// Advances past one comment opener or quoted string opener at `index`,
/// recording its state. Returns the next index, or `None` for plain code.
fn enter_comment_or_quote(bytes: &[u8], index: usize, state: &mut LexState) -> Option<usize> {
    let byte = bytes[index];
    if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
        state.line_comment = true;
        return Some(index + 2);
    }
    if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
        state.block_comment = true;
        return Some(index + 2);
    }
    if matches!(byte, b'\'' | b'"' | b'`') {
        state.quote = byte;
        return Some(index + 1);
    }
    None
}

/// Scans from `body_start` for the byte that closes the block opened before it.
fn block_close_index(
    bytes: &[u8],
    body_start: usize,
    open: u8,
    close: u8,
    marker: &str,
) -> Result<usize, String> {
    let mut depth = 1_usize;
    let mut index = body_start;
    let mut state = LexState::default();
    while index < bytes.len() {
        if let Some(next) = skip_non_code(bytes, index, &mut state) {
            index = next;
            continue;
        }
        if let Some(next) = enter_comment_or_quote(bytes, index, &mut state) {
            index = next;
            continue;
        }
        let byte = bytes[index];
        if byte == open {
            depth += 1;
        } else if byte == close {
            depth -= 1;
            if depth == 0 {
                return Ok(index);
            }
        }
        index += 1;
    }
    Err(format!(
        "selected engine source has an unterminated block for {marker}"
    ))
}

pub(in crate::scenario_luau) fn delimited_body<'a>(
    source: &'a str,
    marker: &str,
    open: u8,
    close: u8,
) -> Result<&'a str, String> {
    let marker_start = source
        .find(marker)
        .ok_or_else(|| format!("selected engine source is missing {marker}"))?;
    let bytes = source.as_bytes();
    let mut open_at = marker_start;
    while open_at < bytes.len() && bytes[open_at] != open {
        open_at += 1;
    }
    if open_at == bytes.len() {
        return Err(format!("selected engine source has no block for {marker}"));
    }
    let body_start = open_at + 1;
    let close_at = block_close_index(bytes, body_start, open, close, marker)?;
    std::str::from_utf8(&bytes[body_start..close_at])
        .map_err(|_| "selected engine source is not valid UTF-8".into())
}

/// Pushes `byte` when it is a newline, so stripped comments keep their line count.
fn keep_newline(result: &mut String, byte: u8) {
    if byte == b'\n' {
        result.push('\n');
    }
}

pub(in crate::scenario_luau) fn strip_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut result = String::with_capacity(source.len());
    let mut index = 0;
    let mut line_comment = false;
    let mut block_comment = false;
    while index < bytes.len() {
        if line_comment {
            let byte = bytes[index];
            line_comment = byte != b'\n';
            keep_newline(&mut result, byte);
            index += 1;
            continue;
        }
        if block_comment {
            (index, block_comment) = block_comment_step(&mut result, bytes, index);
            continue;
        }
        let byte = bytes[index];
        let next = bytes.get(index + 1).copied();
        if byte == b'/' && next == Some(b'/') {
            line_comment = true;
            index += 2;
        } else if byte == b'/' && next == Some(b'*') {
            block_comment = true;
            index += 2;
        } else {
            result.push(byte as char);
            index += 1;
        }
    }
    result
}

/// Consumes one byte of a block comment, keeping newlines. Returns the next
/// index and whether the comment is still open.
fn block_comment_step(result: &mut String, bytes: &[u8], index: usize) -> (usize, bool) {
    let byte = bytes[index];
    if byte == b'*' && bytes.get(index + 1) == Some(&b'/') {
        return (index + 2, false);
    }
    keep_newline(result, byte);
    (index + 1, true)
}

pub(in crate::scenario_luau) fn parse_quoted(source: &str) -> Result<&str, String> {
    let bytes = source.as_bytes();
    if bytes.len() < 2 || !matches!(bytes[0], b'\'' | b'"') || bytes[bytes.len() - 1] != bytes[0] {
        return Err("PlayerStatMap contains an invalid string alias".into());
    }
    if bytes[1..bytes.len() - 1].contains(&b'\\') {
        return Err("PlayerStatMap aliases cannot contain escapes".into());
    }
    std::str::from_utf8(&bytes[1..bytes.len() - 1])
        .map_err(|_| "PlayerStatMap alias is not valid UTF-8".into())
}
