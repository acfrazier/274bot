//! Parsed script blocks: proc definitions, `[kind,name]` headers and the
//! lookup states a handler resolution can end in.
use super::super::rs2_syntax::{lex, Stmt, Tok};

/// One proc definition: the procs its body calls, and its declared locals and
/// parsed body.
pub(in crate::transport) struct ProcDef {
    pub(in crate::transport) calls: Vec<String>,
    pub(in crate::transport) block: Option<Block>,
}

/// One `[kind,name]` block: its declared parameters (labels) and body.
#[derive(Debug, Clone)]
pub(in crate::transport) struct Block {
    pub(in crate::transport) params: Vec<String>,
    pub(in crate::transport) body: Vec<Stmt>,
    /// Conservative read marker used only to retain membership provenance.
    pub(in crate::transport) reads_members: bool,
}

pub(in crate::transport) enum Lookup<'s> {
    Missing,
    Found(&'s Block),
    Unusable,
}

/// The procs a proc body calls (`~name` tokens).
pub(in crate::transport) fn proc_calls(body: &str) -> Vec<String> {
    lex(body)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|t| match t {
            Tok::Word(w) => w.strip_prefix('~').map(str::to_string),
            _ => None,
        })
        .collect()
}

/// `[kind,name]` headers with their body text, including one-line bodies
/// (`[oploc1,herodoor_l] @open_heroes_guild(^left);`) and parameter lists
/// (`[label,open_legends_door](int $side)`), which `script_blocks` cannot
/// see. Returns `(kind, name, parameter names, body)`.
pub(in crate::transport) fn header_blocks(
    text: &str,
) -> Vec<(String, String, Vec<String>, String)> {
    super::script_text::collect_script_blocks(text, |line| {
        let Some(header) = super::script_text::parse_script_header(
            line,
            super::script_text::ScriptHeaderStyle::Secondary,
        ) else {
            return super::script_text::ScriptBlockLine::Body(line);
        };
        let (params, rest) = header_params(header.tail);
        super::script_text::ScriptBlockLine::Header {
            value: (header.kind.to_string(), header.name.to_string(), params),
            inline_body: Some(rest),
            inline_body_newline: true,
            keep: true,
        }
    })
    .into_iter()
    .map(|((kind, name, params), body)| (kind, name, params, body))
    .collect()
}

/// A header's `(type $a, type $b)` parameter list (and a proc's return
/// list) → the parameter names and the text after them.
fn header_params(after: &str) -> (Vec<String>, &str) {
    let mut rest = after.trim_start();
    let mut params = Vec::new();
    let mut first = true;
    while let Some(inner) = rest.strip_prefix('(') {
        let Some((list, tail)) = inner.split_once(')') else {
            break;
        };
        if first {
            params = list
                .split(',')
                .filter_map(|p| p.split_whitespace().nth(1))
                .map(str::to_string)
                .collect();
        }
        first = false;
        rest = tail.trim_start();
    }
    (params, rest)
}
