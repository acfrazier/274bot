mod errors;
mod exports;
mod literal;
pub use errors::{
    CapabilityReason, DeclarationReason, ExportReason, ExpressionKind, ExtractionError, KeyKind,
    LiteralReason, ManifestReason, ScriptDeclarationError, UnresolvedModuleError,
    UnsupportedWrapper,
};

use crate::library::ast::strip_bom;
use crate::library::shape::LoadShape;
use deno_ast::swc::common::Span;
use deno_ast::{MediaType, ParseParams, ParsedSource, StartSourcePos};
pub(crate) use exports::ModuleSources;
use exports::{DirectConst, ExportSupplier, ModuleGraph, ModuleNode};
use literal::parse_literal;
use script::manifest::literal::SpannedLiteral as SpannedValue;
use script::manifest::{validate_capabilities, DeclaredHostCapabilities, ManifestValidationReason};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// A syntax-recognized legacy compatibility shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompatShape {
    /// A `defineBot` call or `__rs2b0tManifest` object property.
    DefineBot,
    /// A default-exported class that extends a supported compat base.
    Class,
}

/// Result of static source classification and declaration extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptAnalysis {
    /// The module has no recognized native or compat shape.
    NotBotShape,
    /// A recognized default-export compat module.
    Compat {
        shape: CompatShape,
        capabilities: DeclaredHostCapabilities,
        erased_spans: Vec<Range<usize>>,
    },
}

/// Analyze a JavaScript or TypeScript entry without creating or entering a V8 isolate.
///
/// The parser uses JavaScript media for `.js`, `.mjs`, and `.cjs` files. It uses
/// TypeScript media for `.ts` files. One leading BOM is removed from each parser
/// view, while every returned span addresses the original BOM-preserving bytes.
pub fn analyze(path: &Path, source: &str) -> Result<ScriptAnalysis, ExtractionError> {
    analyze_with_sources(path, source, ModuleSources::Disk)
}

/// [`analyze`] with an explicit sibling source set.
pub(crate) fn analyze_with_sources(
    path: &Path,
    source: &str,
    sources: ModuleSources,
) -> Result<ScriptAnalysis, ExtractionError> {
    let graph = ModuleGraph::with_sources(path, source, sources)?;
    if graph.has_runtime_default() {
        let Some(shape) = graph.compat_shape() else {
            reject_non_compat_host_capabilities(&graph)?;
            return Ok(ScriptAnalysis::NotBotShape);
        };
        let capabilities = extract_host_capabilities(&graph)?;
        let erased_spans = host_capability_erased_spans(&graph);
        return Ok(ScriptAnalysis::Compat {
            shape: match shape {
                LoadShape::CompatDefineBot => CompatShape::DefineBot,
                LoadShape::CompatClass => CompatShape::Class,
                LoadShape::Reject => {
                    unreachable!("compat_shape only returns compat classifications")
                }
            },
            capabilities,
            erased_spans,
        });
    }
    if let Some((field, span)) = native_js_v2_marker(&graph) {
        return Err(declaration_error(
            graph.entry(),
            span,
            field,
            DeclarationReason::Manifest(ManifestReason::UnsupportedNativeJs),
        )
        .into());
    }
    // A compat card with an unresolved import keeps its classification above
    // (its card is listed as unloadable).
    if let Some(error) = graph.unresolved() {
        return Err(error.clone().into());
    }
    reject_non_compat_host_capabilities(&graph)?;
    Ok(ScriptAnalysis::NotBotShape)
}

/// Spans of the `hostCapabilities` declarations, erased from the transpiled source.
fn host_capability_erased_spans(graph: &ModuleGraph) -> Vec<Range<usize>> {
    graph
        .suppliers("hostCapabilities")
        .into_iter()
        .filter_map(direct_const_statement_span)
        .collect()
}

fn direct_const_statement_span(supplier: ExportSupplier) -> Option<Range<usize>> {
    supplier
        .direct_const
        .map(|declaration| declaration.statement_span)
}

fn native_js_v2_marker(graph: &ModuleGraph) -> Option<(&'static str, Range<usize>)> {
    let mut best: Option<(&'static str, Range<usize>)> = None;
    for name in ["manifest", "tick", "apiVersion"] {
        let suppliers = graph.suppliers(name);
        if !suppliers.is_empty() || (name != "manifest" && graph.has_runtime_export(name)) {
            let span = suppliers
                .into_iter()
                .filter(|supplier| name == "manifest" || supplier.runtime)
                .min_by_key(|supplier| supplier.span.start)
                .map_or(0..0, |supplier| supplier.span);
            if best
                .as_ref()
                .is_none_or(|(_, existing)| span.start < existing.start)
            {
                best = Some((name, span));
            }
        }
    }
    best
}

impl ModuleNode {
    pub fn source_offset(&self) -> usize {
        self.source.len().saturating_sub(self.parsed.text().len())
    }
}

fn extract_host_capabilities(
    graph: &ModuleGraph,
) -> Result<DeclaredHostCapabilities, ExtractionError> {
    let suppliers = graph.suppliers("hostCapabilities");
    if suppliers.is_empty() {
        return Ok(DeclaredHostCapabilities::EMPTY);
    }
    let direct = one_direct_const(suppliers, "hostCapabilities", graph.entry())?;
    let initializer = direct.initializer.ok_or_else(|| {
        declaration_error(
            graph.entry(),
            direct.statement_span.clone(),
            "hostCapabilities",
            DeclarationReason::Export(ExportReason::MissingInitializer),
        )
    })?;
    let node = graph.entry();
    let value = parse_literal(
        &initializer,
        node.parsed.text(),
        node.source_offset(),
        &node.path,
        &node.source,
        "hostCapabilities",
    )?;
    let capabilities = parse_capabilities(&value, &node.path, &node.source, "hostCapabilities")?;
    graph.check_erased_references(&HashMap::from([(
        "hostCapabilities".to_owned(),
        direct
            .binding
            .expect("direct hostCapabilities has a simple binding"),
    )]))?;
    Ok(capabilities)
}

fn reject_non_compat_host_capabilities(graph: &ModuleGraph) -> Result<(), ExtractionError> {
    let suppliers = graph.suppliers("hostCapabilities");
    if suppliers.is_empty() {
        return Ok(());
    }
    let direct = one_direct_const(suppliers, "hostCapabilities", graph.entry())?;
    Err(declaration_error(
        graph.entry(),
        direct.statement_span,
        "hostCapabilities",
        DeclarationReason::Capability(CapabilityReason::WrongFamily),
    )
    .into())
}

fn parse_capabilities(
    value: &SpannedValue,
    path: &Path,
    source: &str,
    field_path: &str,
) -> Result<DeclaredHostCapabilities, ScriptDeclarationError> {
    validate_capabilities(value, field_path, true).map_err(|error| {
        let reason = match error.reason {
            ManifestValidationReason::WrongType(expected) => {
                DeclarationReason::Manifest(ManifestReason::WrongType(expected))
            }
            ManifestValidationReason::UnknownCapability(name) => {
                DeclarationReason::Capability(CapabilityReason::Unknown(name))
            }
            ManifestValidationReason::DuplicateCapability(name) => {
                DeclarationReason::Capability(CapabilityReason::Duplicate(name))
            }
            _ => unreachable!("capability validation returns only capability-list errors"),
        };
        ScriptDeclarationError::new(path, source, error.span, error.field_path, reason)
    })
}

fn one_direct_const(
    mut suppliers: Vec<ExportSupplier>,
    name: &str,
    node: &ModuleNode,
) -> Result<DirectConst, ExtractionError> {
    suppliers.sort_by_key(|supplier| supplier.span.start);
    let mut direct_count = 0;
    for supplier in &suppliers {
        if let Some(reason) = supplier.reason.clone() {
            return Err(declaration_error(
                node,
                supplier.span.clone(),
                name,
                DeclarationReason::Export(reason),
            )
            .into());
        }
        if supplier.direct_const.is_none() {
            return Err(declaration_error(
                node,
                supplier.span.clone(),
                name,
                DeclarationReason::Export(ExportReason::NotDirectConst),
            )
            .into());
        }
        direct_count += 1;
        if direct_count > 1 {
            return Err(declaration_error(
                node,
                supplier.span.clone(),
                name,
                DeclarationReason::Export(ExportReason::Duplicate),
            )
            .into());
        }
    }
    Ok(suppliers
        .remove(0)
        .direct_const
        .expect("a validated export supplier has a direct const"))
}

fn declaration_error(
    node: &ModuleNode,
    span: Range<usize>,
    field_path: &str,
    reason: DeclarationReason,
) -> ScriptDeclarationError {
    ScriptDeclarationError::new(&node.path, &node.source, span, field_path, reason)
}

fn parse_source(path: &Path, source: &str) -> Result<(ParsedSource, usize), ExtractionError> {
    let (parser_text, source_offset) = strip_bom(source);
    let Some(media_type) = manifest_media_type(path) else {
        return Err(ScriptDeclarationError::new(
            path,
            source,
            0..0,
            "source",
            DeclarationReason::Syntax,
        )
        .into());
    };
    let specifier = module_specifier(&absolute_manifest_path(path));
    let parsed = deno_ast::parse_module(ParseParams {
        specifier,
        text: parser_text.to_owned().into(),
        media_type,
        capture_tokens: true,
        scope_analysis: true,
        maybe_syntax: None,
    })
    .map_err(|error| {
        let parser_start = error
            .range()
            .start
            .as_byte_index(StartSourcePos::START_SOURCE_POS);
        let parser_end = error
            .range()
            .end
            .as_byte_index(StartSourcePos::START_SOURCE_POS);
        ScriptDeclarationError::new(
            path,
            source,
            parser_start.saturating_add(source_offset)..parser_end.saturating_add(source_offset),
            "source",
            DeclarationReason::Syntax,
        )
    })?;
    if let Some(diagnostic) = parsed.diagnostics().first() {
        let start = diagnostic
            .range()
            .start
            .as_byte_index(StartSourcePos::START_SOURCE_POS);
        let end = diagnostic
            .range()
            .end
            .as_byte_index(StartSourcePos::START_SOURCE_POS);
        return Err(ScriptDeclarationError::new(
            path,
            source,
            start.saturating_add(source_offset)..end.saturating_add(source_offset),
            "source",
            DeclarationReason::Syntax,
        )
        .into());
    }
    Ok((parsed, source_offset))
}

fn manifest_media_type(path: &Path) -> Option<MediaType> {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("js" | "mjs" | "cjs") => Some(MediaType::JavaScript),
        Some("ts") => Some(MediaType::TypeScript),
        _ => None,
    }
}

/// The path the parser sees: the canonical file when it exists, otherwise
/// anchored at the working directory.
fn absolute_manifest_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    if path.is_absolute() {
        return path.to_path_buf();
    }
    match std::env::current_dir() {
        Ok(cwd) => cwd.join(path),
        Err(_) => path.to_path_buf(),
    }
}

fn module_specifier(absolute: &Path) -> deno_ast::ModuleSpecifier {
    deno_ast::ModuleSpecifier::from_file_path(absolute).unwrap_or_else(|_| {
        deno_ast::ModuleSpecifier::parse("file:///manifest.js")
            .expect("fixed manifest URL is valid")
    })
}

fn source_range(span: Span, parsed_text: &str, source_offset: usize) -> Range<usize> {
    let parser_start = StartSourcePos::START_SOURCE_POS.as_byte_pos().0 as usize;
    let limit = parsed_text.len().saturating_add(source_offset);
    let start = (span.lo.0 as usize)
        .saturating_sub(parser_start)
        .saturating_add(source_offset)
        .min(limit);
    let end = (span.hi.0 as usize)
        .saturating_sub(parser_start)
        .saturating_add(source_offset)
        .min(limit);
    start..end.max(start)
}

/// Replace each compile-time declaration statement with `;` and spaces.
/// Line terminators (CR, LF, U+2028, U+2029) and the byte length survive, so
/// the statement boundary and every other byte of the origin stay the same.
pub(crate) fn erase_declarations(source: &str, spans: &[Range<usize>]) -> String {
    let mut bytes = source.as_bytes().to_vec();
    for span in spans {
        let start = span.start.min(bytes.len());
        let end = span.end.min(bytes.len()).max(start);
        if start == end {
            continue;
        }
        bytes[start] = b';';
        let mut cursor = start + 1;
        while cursor < end {
            match bytes[cursor] {
                b'\r' | b'\n' => cursor += 1,
                0xe2 if cursor + 2 < end
                    && bytes[cursor + 1] == 0x80
                    && matches!(bytes[cursor + 2], 0xa8 | 0xa9) =>
                {
                    cursor += 3;
                }
                _ => {
                    bytes[cursor] = b' ';
                    cursor += 1;
                }
            }
        }
    }
    String::from_utf8(bytes).expect("replacing source bytes preserves UTF-8")
}
