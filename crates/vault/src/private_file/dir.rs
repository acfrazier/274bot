//! Owner-only directory creation and the verdicts that keep private state
//! out of directories other users can write.

use std::fs;
use std::io;
use std::path::Path;

#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

#[cfg(unix)]
use super::current_euid;

/// Creates `dir` (and any missing parents) owner-only where the platform has
/// modes, without judging an existing directory. For the application's own
/// root, so a first creation by the host is never wider than the vault's.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
    }
}

/// Creates `dir` `0o700` when missing and makes it fit for staging: on Unix a
/// directory this user owns that group or others can write to (not sticky) is
/// tightened once to `mode & !0o022`, on the opened directory itself, then
/// re-checked; anything still unfit is refused.
#[cfg(unix)]
pub(super) fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let euid = current_euid();
    let handle = File::open(dir).ok();
    let mut meta = match &handle {
        Some(handle) => handle.metadata()?,
        None => fs::metadata(dir)?,
    };
    if let Some(handle) = &handle {
        if let Some(mode) = tightened_dir_mode(&facts_of(&meta), euid) {
            if handle
                .set_permissions(fs::Permissions::from_mode(mode))
                .is_ok()
            {
                meta = handle.metadata()?;
            }
        }
    }
    match dir_verdict(dir, &facts_of(&meta), euid) {
        Ok(()) => Ok(()),
        Err(reason) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: {reason}", dir.display()),
        )),
    }
}

#[cfg(not(unix))]
pub(super) fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
pub(super) struct DirFacts {
    is_dir: bool,
    mode: u32,
    owner: u32,
}

#[cfg(unix)]
pub(super) fn facts_of(meta: &fs::Metadata) -> DirFacts {
    DirFacts {
        is_dir: meta.is_dir(),
        mode: meta.mode(),
        owner: meta.uid(),
    }
}

/// The mode to tighten a directory to before staging in it, if it needs it:
/// this user owns it, group or others can write it and it is not sticky.
/// Foreign-owned directories and root-owned ones (when this user is not root)
/// are never touched; the verdict refuses them.
#[cfg(unix)]
fn tightened_dir_mode(facts: &DirFacts, euid: u32) -> Option<u32> {
    let sticky = facts.mode & 0o1000 != 0;
    (facts.is_dir && facts.owner == euid && facts.mode & 0o022 != 0 && !sticky)
        .then_some(facts.mode & 0o7777 & !0o022)
}

/// Whether private state may be staged and published in a directory: owned by
/// this user or root, and not one others can add, remove or rename entries in
/// (group/other write), unless it is sticky, where they can only touch their
/// own entries.
#[cfg(unix)]
pub(super) fn dir_verdict(path: &Path, facts: &DirFacts, euid: u32) -> Result<(), String> {
    if !facts.is_dir {
        return Err("is not a directory".into());
    }
    if facts.owner != euid && facts.owner != 0 {
        return Err(format!(
            "is owned by another user (uid {}, this process runs as uid {euid}); refusing to \
             keep private state in it. chmod does not change ownership: restore ownership of \
             the directory to the intended user, or use a correctly owned copy",
            facts.owner
        ));
    }
    let sticky = facts.mode & 0o1000 != 0;
    if facts.mode & 0o022 != 0 && !sticky {
        return Err(format!(
            "is writable by other users (mode {:04o}); they could replace the file \
             while it is being written. If you own the directory, run `chmod go-w {}`",
            facts.mode & 0o7777,
            path.display()
        ));
    }
    Ok(())
}
