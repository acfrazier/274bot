//! Static preparation of one script origin.
//!
//! The origin is classified from its syntax, the API family and declared host
//! capabilities are fixed here, and compile-time declarations are erased from
//! the execution source. Start carries the result in [`CheckedLoad`]; no later
//! stage reads the API family from execution JavaScript again.

use std::fmt;
use std::path::Path;

use script::manifest::DeclaredHostCapabilities;

use crate::library::manifest::{self, CompatShape, ExtractionError, ModuleSources, ScriptAnalysis};
use crate::library::shape::LoadShape;

/// The checked load identity of a prepared compat script: its loader shape
/// and declared host capabilities. Only preparation creates one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckedLoad {
    shape: LoadShape,
    capabilities: DeclaredHostCapabilities,
}

impl CheckedLoad {
    /// The loader shape: native tick or one compat shape, never `Reject`.
    pub fn shape(self) -> LoadShape {
        self.shape
    }

    /// The host capabilities that the origin declares.
    pub fn capabilities(self) -> DeclaredHostCapabilities {
        self.capabilities
    }
}

/// Why an origin cannot register.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OriginRefusal {
    /// The origin is not a native manifest-form or recognized compat script.
    NotBotShape,
    /// A declaration, source syntax or module-graph error.
    Declaration(ExtractionError),
    /// A compat script names an explicit `apiVersion` other than 1.
    CompatVersion(String),
    /// The execution source does not compile.
    Compilation(String),
}
const _: () = assert!(std::mem::size_of::<OriginRefusal>() <= 112);

impl OriginRefusal {
    /// The typed declaration error, when the refusal has one.
    pub fn declaration(&self) -> Option<&ExtractionError> {
        match self {
            Self::Declaration(error) => Some(error),
            Self::NotBotShape | Self::CompatVersion(_) | Self::Compilation(_) => None,
        }
    }
}

impl fmt::Display for OriginRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotBotShape => f.write_str("not a bot shape"),
            Self::Declaration(error) => error.fmt(f),
            Self::CompatVersion(reason) | Self::Compilation(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for OriginRefusal {}

/// One checked origin: its load identity, and the execution source when
/// declarations were erased.
#[derive(Debug, Clone)]
pub struct CheckedOrigin {
    checked: CheckedLoad,
    erased: Option<String>,
}

impl CheckedOrigin {
    pub fn checked(&self) -> CheckedLoad {
        self.checked
    }

    /// The source that the host compiles: `origin` with each compile-time
    /// declaration erased, or `origin` itself when it has none.
    pub fn execution<'a>(&'a self, origin: &'a str) -> &'a str {
        self.erased.as_deref().unwrap_or(origin)
    }
}

/// Check an origin file and its sibling files on disk.
pub fn check_origin(path: &Path, origin: &str) -> Result<CheckedOrigin, OriginRefusal> {
    check_origin_with(path, origin, ModuleSources::Disk)
}

fn check_origin_with(
    path: &Path,
    origin: &str,
    sources: ModuleSources,
) -> Result<CheckedOrigin, OriginRefusal> {
    let analysis = manifest::analyze_with_sources(path, origin, sources)
        .map_err(OriginRefusal::Declaration)?;
    match analysis {
        ScriptAnalysis::NotBotShape => Err(OriginRefusal::NotBotShape),
        ScriptAnalysis::Compat {
            shape,
            capabilities,
            erased_spans,
        } => {
            check_compat_version(origin)?;
            Ok(CheckedOrigin {
                checked: CheckedLoad {
                    shape: match shape {
                        CompatShape::DefineBot => LoadShape::CompatDefineBot,
                        CompatShape::Class => LoadShape::CompatClass,
                    },
                    capabilities,
                },
                erased: (!erased_spans.is_empty())
                    .then(|| manifest::erase_declarations(origin, &erased_spans)),
            })
        }
    }
}
/// A compat script keeps its optional explicit `apiVersion = 1` export.
fn check_compat_version(origin: &str) -> Result<(), OriginRefusal> {
    match crate::library::shape::compat_declared_api_version(origin) {
        Ok(None | Some(1)) => Ok(()),
        Ok(Some(2)) => Err(OriginRefusal::CompatVersion(
            "api-version-conflict: JS v2 native scripts are no longer supported; use apiVersion = 1 for compat or write native scripts in Luau (.luau)".into(),
        )),
        Ok(Some(other)) => Err(OriginRefusal::CompatVersion(format!(
            "api-version-unsupported: {other}"
        ))),
        Err(diag) => Err(OriginRefusal::CompatVersion(diag.to_string())),
    }
}

/// Check one raw origin (siblings on disk) and compile its execution source
/// without the cache: the JavaScript to evaluate and its checked identity.
/// Direct raw-source Starts use this; library cards compile through the cache.
pub fn compile_origin(path: &Path, origin: &str) -> Result<(String, CheckedLoad), OriginRefusal> {
    let checked = check_origin(path, origin)?;
    let js = compile_execution(path, checked.execution(origin))?;
    Ok((js, checked.checked))
}

fn compile_execution(path: &Path, execution: &str) -> Result<String, OriginRefusal> {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("js" | "mjs" | "cjs") => Ok(execution.to_owned()),
        _ => crate::library::shape::transpile_ts(execution).map_err(OriginRefusal::Compilation),
    }
}

/// Test preparation result: execution JavaScript and its checked identity.
#[cfg(any(test, feature = "test-hooks"))]
#[derive(Debug, Clone)]
pub struct PreparedTestOrigin {
    pub js: String,
    pub checked: CheckedLoad,
}

/// Prepare raw test origin through the common origin check.
///
/// `file_name` selects the media (`.js`, `.mjs`, `.cjs` or `.ts`). The entry
/// lives at `/rs2b0t/bot/scripts/bot/<file_name>`, the URL space of
/// `siblings` (`(module URL, source)` pairs). A native source without a
/// manifest is refused with `manifest-required`; nothing fills a default.
#[cfg(any(test, feature = "test-hooks"))]
pub fn prepare_raw_origin_for_test(
    file_name: &str,
    origin: &str,
    siblings: &[(String, String)],
) -> Result<PreparedTestOrigin, OriginRefusal> {
    let path = std::path::PathBuf::from("/rs2b0t/bot/scripts/bot").join(file_name);
    let checked = check_origin_with(&path, origin, ModuleSources::Memory(siblings.to_vec()))?;
    let js = compile_execution(&path, checked.execution(origin))?;
    Ok(PreparedTestOrigin {
        js,
        checked: checked.checked,
    })
}
