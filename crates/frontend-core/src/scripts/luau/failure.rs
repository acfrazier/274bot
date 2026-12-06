//! A retained Luau load failure: what the loader could not read, parse or
//! run, and the text the front ends show for it.

use std::path::{Path, PathBuf};

use super::super::LoadStage;

#[derive(Debug, Clone)]
pub(in crate::scripts) struct LuauLoadFailure {
    identity_key: String,
    name: String,
    path: PathBuf,
    stage: LoadStage,
    diagnostic: String,
    line: Option<u32>,
    column: Option<u32>,
}

impl LuauLoadFailure {
    pub(super) fn read(path: &Path, error: impl std::fmt::Display) -> Self {
        Self::new(
            path,
            LoadStage::Read,
            format!("luau-load: {error}"),
            None,
            None,
        )
    }

    pub(super) fn manifest(path: &Path, error: script_luau::ManifestError) -> Self {
        Self::new(
            path,
            LoadStage::ParseTranspile,
            format!("luau-manifest: {error}"),
            u32::try_from(error.line()).ok(),
            u32::try_from(error.column()).ok(),
        )
    }

    pub(super) fn too_large(path: &Path, bytes: u64) -> Self {
        Self::new(
            path,
            LoadStage::ParseTranspile,
            format!(
                "luau-manifest-file-too-large: file is {bytes} bytes, limit is {} bytes",
                script_luau::manifest::SOURCE_LIMIT_BYTES
            ),
            None,
            None,
        )
    }

    pub(super) fn new(
        path: &Path,
        stage: LoadStage,
        diagnostic: String,
        line: Option<u32>,
        column: Option<u32>,
    ) -> Self {
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| !stem.is_empty())
            .unwrap_or("Luau script")
            .to_owned();
        Self {
            identity_key: script::card_identity_key(script::ScriptSource::File, path, &name),
            name,
            path: path.to_path_buf(),
            stage,
            diagnostic,
            line,
            column,
        }
    }

    pub(in crate::scripts) fn identity_key(&self) -> &str {
        &self.identity_key
    }

    pub(in crate::scripts) fn name(&self) -> &str {
        &self.name
    }

    pub(in crate::scripts) fn path(&self) -> &Path {
        &self.path
    }

    pub(in crate::scripts) fn stage(&self) -> LoadStage {
        self.stage
    }

    pub(in crate::scripts) fn diagnostic(&self) -> &str {
        &self.diagnostic
    }

    pub(in crate::scripts) fn position(&self) -> (Option<u32>, Option<u32>) {
        (self.line, self.column)
    }

    pub(in crate::scripts) fn named_line(&self) -> String {
        format!("{}: {}", self.name, self.diagnostic)
    }

    pub(in crate::scripts) fn copyable_text(&self) -> String {
        let location = match (self.line, self.column) {
            (Some(line), Some(column)) => {
                format!("{}:{line}:{column}", self.path.display())
            }
            _ => self.path.display().to_string(),
        };
        format!("{}\n{}\n{}", self.name, location, self.diagnostic)
    }
}
