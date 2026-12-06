//! Owned-copy and hash handling for the frozen external TypeScript source.
//! The fixture bytes are verified against [`super::FROZEN_SHA256`] and copied
//! into a process-owned temp directory so a live run never writes the tracked
//! fixture or binds a caller-supplied cwd.

use super::{FROZEN_SHA256, SCRIPT_NAME};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Tracked exact raw fixture. Not the gitignored campaign copy.
pub fn default_frozen_source() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/ExampleBot.ts")
}

/// `--external-ts` must be an absolute existing file. Relative paths are refused
/// so a later suite child cannot bind a different cwd expansion.
pub fn resolve_source(explicit: Option<&Path>) -> Result<PathBuf, String> {
    let path = match explicit {
        Some(path) => {
            if !path.is_absolute() {
                return Err(format!(
                    "--external-ts {} is relative; pass an absolute path",
                    path.display()
                ));
            }
            path.to_path_buf()
        }
        None => default_frozen_source(),
    };
    if !path.is_file() {
        return Err(format!(
            "external loader source {} is not a file",
            path.display()
        ));
    }
    Ok(path)
}

pub fn source_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Copy frozen bytes to an owned temp path. Never writes the frozen file.
pub fn materialize_owned_source(frozen: &Path) -> Result<PathBuf, String> {
    let bytes = std::fs::read(frozen)
        .map_err(|e| format!("external loader source {}: {e}", frozen.display()))?;
    let sha = source_sha256(&bytes);
    if sha != FROZEN_SHA256 {
        return Err(format!(
            "external loader source sha {sha} does not match frozen {FROZEN_SHA256}"
        ));
    }
    // Native File cards take their display name from the file stem; defineBot metadata is
    // not evaluated at Load. Keep the fixture name stable inside the process-owned directory.
    let dir = std::env::temp_dir().join(format!("274bot-external-{}", std::process::id()));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("external loader owned directory {}: {e}", dir.display()))?;
    let dest = dir.join(format!("{SCRIPT_NAME}.ts"));
    std::fs::write(&dest, &bytes)
        .map_err(|e| format!("external loader owned copy {}: {e}", dest.display()))?;
    Ok(dest)
}

/// Harmless trailing newline on the owned copy only.
pub fn apply_harmless_whitespace(path: &Path) -> Result<(), String> {
    let mut text = std::fs::read_to_string(path)
        .map_err(|e| format!("external loader read {}: {e}", path.display()))?;
    text.push('\n');
    std::fs::write(path, text)
        .map_err(|e| format!("external loader write {}: {e}", path.display()))?;
    Ok(())
}
