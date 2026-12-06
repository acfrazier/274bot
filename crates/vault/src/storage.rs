//! Reading, digesting and checked replacement of the vault file.

use std::path::Path;

use sha2::{Digest as _, Sha256};

use crate::format::{refuse_old_version, VaultError};
use crate::private_file::{create_private_file, write_private_file_checked};

/// Upper bound on the vault file read into memory. A real vault is tens of
/// KiB; this only stops a crafted or wrong file from being read whole.
pub const MAX_VAULT_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// The SHA-256 of a whole vault file image.
pub type FileDigest = [u8; 32];

/// The digest of `bytes`.
pub fn file_digest(bytes: &[u8]) -> FileDigest {
    Sha256::digest(bytes).into()
}

/// Read the whole vault file at `path` and its digest. A missing file is
/// [`VaultError::NotFound`]; a file above [`MAX_VAULT_FILE_BYTES`] is
/// corrupt.
pub fn read_file(path: &Path) -> Result<(Vec<u8>, FileDigest), VaultError> {
    let bytes = read_vault_file(path)?;
    let digest = file_digest(&bytes);
    Ok((bytes, digest))
}

/// The digest of the file at `path`, or `None` when nothing is there.
pub fn current_digest(path: &Path) -> Result<Option<FileDigest>, VaultError> {
    match read_vault_file(path) {
        Ok(bytes) => Ok(Some(file_digest(&bytes))),
        Err(VaultError::NotFound(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Fingerprint a vault for a confirmed reset, refusing a pre-0.3.0 format.
pub fn digest_for_reset(path: &Path) -> Result<Option<FileDigest>, VaultError> {
    match read_file(path) {
        Ok((bytes, digest)) => {
            refuse_old_version(&bytes)?;
            Ok(Some(digest))
        }
        Err(VaultError::NotFound(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Publish `blob` at `path` by private same-directory replacement, only
/// while the file there still has the digest `expected`, then sync the
/// file's directory. A different file is [`VaultError::Changed`] and is
/// left in place. Every other error before the rename published nothing;
/// a failed directory sync after it is [`VaultError::Unsynced`].
pub fn replace_checked(path: &Path, blob: &[u8], expected: &FileDigest) -> Result<(), VaultError> {
    let mut changed = false;
    let result = write_private_file_checked(path, blob, || {
        replace_precondition(path, expected, &mut changed)
    });
    match result {
        Ok(()) => sync_directory(path).map_err(|source| VaultError::Unsynced {
            path: path.to_path_buf(),
            source,
        }),
        Err(_) if changed => Err(VaultError::Changed(path.to_path_buf())),
        Err(error) => Err(VaultError::Io(error)),
    }
}

fn replace_precondition(
    path: &Path,
    expected: &FileDigest,
    changed: &mut bool,
) -> std::io::Result<()> {
    #[cfg(any(test, feature = "test-support"))]
    if test_hooks::FAIL_NEXT_BEFORE_RENAME.with(|fail| fail.replace(false)) {
        return Err(std::io::Error::other("injected pre-rename failure"));
    }
    match current_digest(path) {
        Ok(Some(found)) if found == *expected => Ok(()),
        Ok(_) => {
            *changed = true;
            Err(std::io::Error::other("the vault file changed"))
        }
        Err(VaultError::Io(error)) => Err(error),
        Err(error) => Err(std::io::Error::other(error.to_string())),
    }
}

/// Make a visible vault replacement or removal durable before settling its
/// recovery record. `path` is the vault path; it need not still exist.
pub fn sync_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(any(test, feature = "test-support"))]
    if test_hooks::FAIL_NEXT_SYNC.with(|fail| fail.replace(false)) {
        return Err(std::io::Error::other("injected directory sync failure"));
    }
    sync_parent(path)
}

/// Fault injection for the two-store recovery tests.
#[cfg(any(test, feature = "test-support"))]
pub mod test_hooks {
    use std::cell::Cell;

    thread_local! {
        pub(crate) static FAIL_NEXT_SYNC: Cell<bool> = const { Cell::new(false) };
        pub(crate) static FAIL_NEXT_BEFORE_RENAME: Cell<bool> = const { Cell::new(false) };
    }

    /// Fail this thread's next vault directory sync, including recovery.
    pub fn fail_next_replace_sync() {
        FAIL_NEXT_SYNC.with(|fail| fail.set(true));
    }

    /// Fail this thread's next checked replacement after staging, before rename.
    pub fn fail_next_replace_before_rename() {
        FAIL_NEXT_BEFORE_RENAME.with(|fail| fail.set(true));
    }
}

/// Create `path` with `blob` (refused when anything is there) and sync its
/// directory.
pub fn create_new(path: &Path, blob: &[u8]) -> Result<(), VaultError> {
    create_private_file(path, blob).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => VaultError::AlreadyExists(path.to_path_buf()),
        _ => VaultError::Io(e),
    })?;
    sync_parent(path).map_err(VaultError::Io)
}

/// Delete the vault file at `path` only while it has the digest `expected`
/// (forgotten-passphrase recovery confirmed that file), then sync its
/// directory. A different file is [`VaultError::Changed`] and is kept.
pub fn remove_checked(path: &Path, expected: &FileDigest) -> Result<(), VaultError> {
    match current_digest(path)? {
        Some(found) if found == *expected => {}
        Some(_) => return Err(VaultError::Changed(path.to_path_buf())),
        None => return Err(VaultError::NotFound(path.to_path_buf())),
    }
    std::fs::remove_file(path)?;
    sync_directory(path).map_err(VaultError::Io)
}

/// Make a rename or removal in `path`'s directory durable.
fn sync_parent(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn read_vault_file(path: &Path) -> Result<Vec<u8>, VaultError> {
    use std::io::Read;

    let file = std::fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => VaultError::NotFound(path.to_path_buf()),
        _ => VaultError::Io(e),
    })?;
    let mut blob = Vec::new();
    file.take(MAX_VAULT_FILE_BYTES + 1).read_to_end(&mut blob)?;
    if blob.len() as u64 > MAX_VAULT_FILE_BYTES {
        return Err(VaultError::Corrupt(format!(
            "file is larger than {MAX_VAULT_FILE_BYTES} bytes"
        )));
    }
    Ok(blob)
}
