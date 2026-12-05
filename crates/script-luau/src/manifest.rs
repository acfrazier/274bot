//! The static manifest reader of a Luau script (ADR 0023 item 18).
//!
//! Luau syntax and source erasure stay in this frontend. Parsed literals are
//! projected by `script::manifest`, which owns the shared schema validation
//! and `SettingDef` construction. This reader starts no VM and runs no script
//! code: every refusal is typed and retains a source position.

mod parser;
mod reason;
mod reason_map;
#[cfg(feature = "scenario-luau")]
mod scenario;

use std::ops::Range;

pub use reason::{ExpressionKind, KeyKind, ManifestError, ManifestReason};
#[cfg(feature = "scenario-luau")]
pub use scenario::{
    read_scenario_header, scenario_source, ScenarioBody, ScenarioHeaderError,
    ScenarioHeaderErrorKind, ScenarioSource, SCENARIO_SOURCE_LIMIT_BYTES,
};

use parser::Parser;

use script::manifest::{project_manifest, ManifestValidationOptions, ScriptManifest};

/// The largest `.luau` file of the product, in bytes (ADR 0023 item 18).
pub const SOURCE_LIMIT_BYTES: usize = 256 * 1024;

/// The deepest table nesting that the reader accepts. A valid manifest nests
/// five levels (`settings`, one setting, `showIf`, `anyOf`); the cap keeps the
/// recursion of the reader bounded on hostile input.
const MAX_DEPTH: usize = 16;

const BOM: &str = "\u{feff}";

/// The neutral manifest of a Luau file and the place of its statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LuauManifest {
    manifest: ScriptManifest,
    statement: Range<usize>,
}

impl LuauManifest {
    /// The validated, language-neutral manifest.
    pub fn manifest(&self) -> &ScriptManifest {
        &self.manifest
    }

    /// Takes the neutral manifest.
    pub fn into_manifest(self) -> ScriptManifest {
        self.manifest
    }

    /// The byte range of the `manifest { ... }` statement in the source,
    /// with its optional closing `;`.
    pub fn statement(&self) -> Range<usize> {
        self.statement.clone()
    }

    /// The body that the run compiles: `source` with the statement and a
    /// leading byte-order mark replaced by spaces. Every line break stays, so
    /// a line number of the VM is a line number of the file. `source` must be
    /// the text that this manifest was read from.
    pub fn erased_source(&self, source: &str) -> String {
        erase(source, &self.statement)
    }
}

/// Reads the manifest of one `.luau` file without a VM.
pub fn read_manifest(source: &str) -> Result<LuauManifest, ManifestError> {
    match read_leading(source)? {
        Some(read) => Ok(read),
        None => Err(ManifestError::new(
            source,
            leading_trivia_end(source),
            "manifest",
            ManifestReason::MissingManifest,
        )),
    }
}

/// The body that the run compiles. `Ok(None)` when the first statement is not
/// `manifest`: the run then compiles the file as it is. A leading `manifest`
/// that the reader refuses is an error, so a broken manifest never reaches the
/// compiler.
pub(crate) fn erase_manifest(source: &str) -> Result<Option<String>, ManifestError> {
    Ok(read_leading(source)?.map(|read| read.erased_source(source)))
}

/// Identifies a header at the first non-comment token, including a malformed one.
pub(crate) fn begins_scenario_header(source: &str) -> bool {
    let mut parser = Parser::new(source);
    parser.trivia().is_ok() && parser.identifier() == Some("scenario_header")
}

fn read_leading(source: &str) -> Result<Option<LuauManifest>, ManifestError> {
    if source.len() > SOURCE_LIMIT_BYTES {
        return Err(ManifestError::new(
            source,
            0..0,
            "manifest",
            ManifestReason::FileTooLarge {
                bytes: source.len(),
            },
        ));
    }
    let mut parser = Parser::new(source);
    parser.trivia()?;
    let start = parser.pos;
    if parser.identifier() != Some("manifest") {
        return Ok(None);
    }
    parser.trivia()?;
    if parser.peek() != Some(b'{') {
        return Err(parser.error(
            parser.pos..parser.pos,
            "manifest",
            ManifestReason::ExpectedTable,
        ));
    }
    let table = parser.table(1)?;
    let end = parser.statement_end()?;
    let manifest = project_manifest(&table, ManifestValidationOptions::LUAU).map_err(|error| {
        ManifestError::new(source, error.span, error.field_path, error.reason.into())
    })?;
    Ok(Some(LuauManifest {
        manifest,
        statement: start..end,
    }))
}

fn leading_trivia_end(source: &str) -> Range<usize> {
    let mut parser = Parser::new(source);
    let _ = parser.trivia();
    let at = parser.pos.min(source.len());
    at..at
}

fn erase(source: &str, statement: &Range<usize>) -> String {
    let mut out = String::with_capacity(source.len());
    let (bom, rest) = match source.strip_prefix(BOM) {
        Some(rest) => {
            out.push_str(&" ".repeat(BOM.len()));
            (BOM.len(), rest)
        }
        None => (0, source),
    };
    let before = statement.start - bom;
    let inside = statement.end - bom;
    out.push_str(&rest[..before]);
    for ch in rest[before..inside].chars() {
        if matches!(ch, '\n' | '\r') {
            out.push(ch);
        } else {
            for _ in 0..ch.len_utf8() {
                out.push(' ');
            }
        }
    }
    out.push_str(&rest[inside..]);
    out
}

/// Counts a line at each `\n`, as the Luau lexer does: `\r\n` is one break and
/// a lone `\r` is none.
fn line_column(source: &str, byte: usize) -> (usize, usize) {
    let mut line = 1;
    let mut column = 1;
    for (index, ch) in source.char_indices() {
        if index >= byte {
            break;
        }
        if ch == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    (line, column)
}
