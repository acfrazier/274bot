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
use literal::{parse_literal, LiteralValue, SpannedValue};
use script::manifest::{DeclaredHostCapabilities, HostCapability};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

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
        let erased_spans = graph
            .suppliers("hostCapabilities")
            .into_iter()
            .filter_map(|supplier| {
                supplier
                    .direct_const
                    .map(|declaration| declaration.statement_span)
            })
            .collect();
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
    let LiteralValue::Array(values) = &value.value else {
        return Err(manifest_error(
            path,
            source,
            value.span.clone(),
            field_path,
            ManifestReason::WrongType("array of strings"),
        ));
    };
    let mut seen = HashSet::with_capacity(values.len());
    let mut capabilities = DeclaredHostCapabilities::EMPTY;
    for item in values {
        let LiteralValue::String(name) = &item.value else {
            return Err(manifest_error(
                path,
                source,
                item.span.clone(),
                field_path,
                ManifestReason::WrongType("string"),
            ));
        };
        if !seen.insert(name.as_str()) {
            return Err(ScriptDeclarationError::new(
                path,
                source,
                item.span.clone(),
                field_path,
                DeclarationReason::Capability(CapabilityReason::Duplicate(name.clone())),
            ));
        }
        match name.as_str() {
            "host-packet-protocol" => {
                capabilities = [HostCapability::HostPacketProtocol].into_iter().collect()
            }
            _ => {
                return Err(ScriptDeclarationError::new(
                    path,
                    source,
                    item.span.clone(),
                    field_path,
                    DeclarationReason::Capability(CapabilityReason::Unknown(name.clone())),
                ));
            }
        }
    }
    Ok(capabilities)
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

fn manifest_error(
    path: &Path,
    source: &str,
    span: Range<usize>,
    field_path: &str,
    reason: ManifestReason,
) -> ScriptDeclarationError {
    ScriptDeclarationError::new(
        path,
        source,
        span,
        field_path,
        DeclarationReason::Manifest(reason),
    )
}

fn parse_source(path: &Path, source: &str) -> Result<(ParsedSource, usize), ExtractionError> {
    let (parser_text, source_offset) = strip_bom(source);
    let media_type = match path.extension().and_then(|extension| extension.to_str()) {
        Some("js" | "mjs" | "cjs") => MediaType::JavaScript,
        Some("ts") => MediaType::TypeScript,
        _ => {
            return Err(ScriptDeclarationError::new(
                path,
                source,
                0..0,
                "source",
                DeclarationReason::Syntax,
            )
            .into());
        }
    };
    let absolute = path.canonicalize().unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });
    let specifier = deno_ast::ModuleSpecifier::from_file_path(&absolute).unwrap_or_else(|_| {
        deno_ast::ModuleSpecifier::parse("file:///manifest.js")
            .expect("fixed manifest URL is valid")
    });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn good_manifest() -> &'static str {
        "{ apiVersion: 2, name: 'Miner', version: '1', author: 'Alice', description: 'Mine ore', category: 'Mining', tags: [], settings: {}, capabilities: [] }"
    }

    fn source(manifest: &str) -> String {
        format!("export const manifest = {manifest};\nexport function tick() {{}}\n")
    }

    static NEXT_TEMP_TREE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    struct TempTree(std::path::PathBuf);

    impl TempTree {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "script-js-manifest-{}-{}",
                std::process::id(),
                NEXT_TEMP_TREE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn declaration_error(input: &str) -> ScriptDeclarationError {
        match analyze(Path::new("manifest.ts"), input).unwrap_err() {
            ExtractionError::Declaration(error) => error,
            ExtractionError::UnresolvedModule(error) => panic!("unexpected graph error: {error}"),
        }
    }

    fn assert_error_code(input: &str, code: &str) -> ScriptDeclarationError {
        let error = declaration_error(input);
        assert_eq!(error.code(), code, "{error}");
        error
    }

    #[test]
    fn saved_js_v2_scripts_are_refused_statically_directing_to_luau() {
        for (path, input) in [
            ("manifest.ts", source(good_manifest())),
            ("manifest.js", source(good_manifest())),
            ("tick.ts", "export function tick() {}".to_owned()),
            ("tick.js", "export async function tick() {}".to_owned()),
            (
                "v2.ts",
                "export const apiVersion = 2; export function tick() {}".to_owned(),
            ),
            (
                "type_default.ts",
                format!(
                    "export default interface Shape {{}}\n{}",
                    source(good_manifest())
                ),
            ),
            (
                "reexport_type_default.ts",
                format!(
                    "export type {{ TypeOnly as default }} from './missing.ts';\n{}",
                    source(good_manifest())
                ),
            ),
        ] {
            let error = match analyze(Path::new(path), &input).unwrap_err() {
                ExtractionError::Declaration(error) => error,
                other => panic!("expected static refusal for {path}, got {other:?}"),
            };
            assert_eq!(error.code(), "js-v2-unsupported", "{error}");
            assert!(
                error.reason_text().contains("Luau"),
                "expected Luau migration guidance in `{}`",
                error.reason_text()
            );
        }
    }

    #[test]
    fn javascript_media_accepts_javascript_and_rejects_typescript_syntax() {
        let path = Path::new("manifest.js");
        let typescript_in_javascript = analyze(path, "const value: number = 1;");
        assert!(
            matches!(
                &typescript_in_javascript,
                Err(ExtractionError::Declaration(error))
                    if error.code() == "script-source-syntax"
            ),
            "JavaScript media must reject TypeScript syntax: {typescript_in_javascript:?}"
        );

        let compat = "\u{feff}export default class Miner extends TaskBot {};\n";
        assert!(matches!(
            analyze(Path::new("compat.js"), compat),
            Ok(ScriptAnalysis::Compat {
                shape: CompatShape::Class,
                erased_spans,
                ..
            }) if erased_spans.is_empty()
        ));
        assert_eq!(erase_declarations(compat, &[]), compat);
    }

    #[test]
    fn defaults_gate_compat_markers_and_keep_named_manifest_code() {
        let input =
            "export const manifest = defineBot({ name: 'compat' }); export default manifest;";
        let ScriptAnalysis::Compat {
            shape,
            erased_spans,
            ..
        } = analyze(Path::new("compat.ts"), input).unwrap()
        else {
            panic!("default compat export should keep legacy classification");
        };
        assert_eq!(shape, CompatShape::DefineBot);
        assert!(erased_spans.is_empty());
        assert_eq!(erase_declarations(input, &erased_spans), input);

        let unrecognized_default = "export default 1; export const manifest = 2;";
        assert!(matches!(
            analyze(Path::new("plain.ts"), unrecognized_default),
            Ok(ScriptAnalysis::NotBotShape)
        ));
        let no_default_marker = "const legacy = defineBot({});";
        assert!(matches!(
            analyze(Path::new("plain.ts"), no_default_marker),
            Ok(ScriptAnalysis::NotBotShape)
        ));
        for marker_source in [
            "export default 1; // defineBot({})",
            "export default 1; const marker = 'defineBot(';",
            "export default 1; const marker = '__rs2b0tManifest';",
            "const note = 'export function tick()';",
        ] {
            assert!(matches!(
                analyze(Path::new("plain.ts"), marker_source),
                Ok(ScriptAnalysis::NotBotShape)
            ));
        }
        for marker_source in [
            "const __rs2b0tManifest = {}; export default 1;",
            "export default { '__rs2b0tManifest': true };",
        ] {
            assert!(matches!(
                analyze(Path::new("compat.ts"), marker_source),
                Ok(ScriptAnalysis::Compat {
                    shape: CompatShape::DefineBot,
                    ..
                })
            ));
        }
        assert!(matches!(
            analyze(
                Path::new("compat.ts"),
                "export default class Miner extends TaskBot {}"
            ),
            Ok(ScriptAnalysis::Compat {
                shape: CompatShape::Class,
                ..
            })
        ));
    }

    #[test]
    fn compat_capabilities_have_exact_typed_errors() {
        let valid = "export const hostCapabilities = ['host-packet-protocol']; export default class Miner extends TaskBot {}";
        let ScriptAnalysis::Compat {
            capabilities,
            erased_spans,
            ..
        } = analyze(Path::new("compat.ts"), valid).unwrap()
        else {
            panic!("expected compat result");
        };
        assert!(capabilities.contains(HostCapability::HostPacketProtocol));
        let erased = erase_declarations(valid, &erased_spans);
        assert!(!erased.contains("hostCapabilities"));
        assert!(erased.starts_with(';'));

        let legacy_settings =
            "export const SETTINGS = { mode: 'legacy' }; export default class Miner extends TaskBot {}";
        let ScriptAnalysis::Compat { erased_spans, .. } =
            analyze(Path::new("compat.ts"), legacy_settings).unwrap()
        else {
            panic!("legacy SETTINGS must remain an ordinary compat export");
        };
        assert!(erased_spans.is_empty());
        assert_eq!(
            erase_declarations(legacy_settings, &erased_spans),
            legacy_settings
        );
        for reference in [
            "const compat = defineBot({}); export default hostCapabilities;",
            "const compat = defineBot({}); const alias = hostCapabilities; export default class Miner extends TaskBot {}",
        ] {
            let erased_reference =
                format!("export const hostCapabilities = []; {reference}");
            assert_error_code(&erased_reference, "script-declaration-runtime-reference");
        }
        assert_error_code(
            "export default 1; export const hostCapabilities = [];",
            "host-capabilities-api-conflict",
        );
        for (list, code, reason) in [
            (
                "['unknown']",
                "host-capability-unknown",
                CapabilityReason::Unknown("unknown".to_owned()),
            ),
            (
                "['host-packet-protocol', 'host-packet-protocol']",
                "host-capability-duplicate",
                CapabilityReason::Duplicate("host-packet-protocol".to_owned()),
            ),
        ] {
            let input = format!(
                "export const hostCapabilities = {list}; export default class Miner extends TaskBot {{}}"
            );
            let error = analyze(Path::new("compat.ts"), &input).unwrap_err();
            let ExtractionError::Declaration(error) = error else {
                panic!("unexpected unresolved module");
            };
            assert_eq!(error.code(), code);
            assert!(matches!(
                error.reason(),
                DeclarationReason::Capability(actual) if actual == &reason
            ));
        }
    }

    #[test]
    fn default_entry_star_supplying_host_capabilities_and_cross_module_refs_are_refused() {
        let tree = TempTree::new();
        let entry = tree.path().join("entry.ts");
        let input = "export * from './caps.ts'; export default class Miner extends TaskBot {}";
        std::fs::write(&entry, input).unwrap();
        std::fs::write(
            tree.path().join("caps.ts"),
            "export const hostCapabilities = [];",
        )
        .unwrap();
        let error = analyze(&entry, input).unwrap_err();
        assert!(matches!(
            error,
            ExtractionError::Declaration(error)
                if error.code() == "script-declaration-form"
                    && matches!(error.reason(), DeclarationReason::Export(ExportReason::NotDirectConst))
        ));

        let reader_tree = TempTree::new();
        let entry = reader_tree.path().join("entry.ts");
        let input = "import './reader.ts'; export const hostCapabilities = []; const __rs2b0tManifest = {}; export default 1;";
        std::fs::write(&entry, input).unwrap();
        std::fs::write(
            reader_tree.path().join("reader.ts"),
            "import { hostCapabilities } from './entry.ts'; export const alias = hostCapabilities;",
        )
        .unwrap();
        let error = analyze(&entry, input).unwrap_err();
        assert!(matches!(
            error,
            ExtractionError::Declaration(error)
                if error.code() == "script-declaration-runtime-reference"
                    && error.path.file_name().and_then(|name| name.to_str()) == Some("reader.ts")
        ));
    }
}
