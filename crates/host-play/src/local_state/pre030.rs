//! One private safety copy before the first 0.3.0 state write.
//!
//! The caller holds the exclusive root lease. We skip top-level links and
//! refuse links inside copied directories, where silently omitting a target
//! could leave a partial user store. We never open an existing backup.

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use super::StateRoot;

pub(super) fn backup_if_legacy(root: &StateRoot) -> io::Result<()> {
    let source = root.path();
    // Do not follow a link for either the database probe or the legacy scan.
    // The source directory need not be private; the copy and its parent do.
    let metadata = fs::symlink_metadata(source).map_err(|error| at(source, error))?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(at(source, io::Error::other("not a regular directory")));
    }
    match fs::symlink_metadata(root.database_file()) {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(at(&root.database_file(), error)),
    }

    // `servers.json` itself qualifies. Copying every user file below also
    // preserves its custom vault components without interpreting the JSON.
    let mut found = false;
    for entry in fs::read_dir(source).map_err(|error| at(source, error))? {
        let name = entry.map_err(|error| at(source, error))?.file_name();
        let name = name.as_encoded_bytes();
        if !name.ends_with(b".lock")
            && (matches!(
                name,
                b"servers.json"
                    | b"panel-ui.json"
                    | b"loadouts.json"
                    | b"script-settings.json"
                    | b"js-scripts.json"
                    | b"worlds.json"
                    | b"rs2b0t-path"
                    | b"rs2b0t-import"
                    | b"bank-hints"
                    | b"script-runtime-settings"
                    | b"vault"
            ) || name.starts_with(b"vault-"))
        {
            found = true;
            break;
        }
    }
    if !found {
        return Ok(());
    }

    let name = source.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "state root has no directory name",
        )
    })?;
    let parent = source
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    vault::check_private_path(parent, vault::PrivateKind::Dir)?;
    #[cfg(windows)]
    reject_reparse_directory(parent)?;
    // Win32 file APIs need verbatim absolute paths to support long names.
    #[cfg(windows)]
    let parent = &fs::canonicalize(parent).map_err(|error| at(parent, error))?;
    #[cfg(windows)]
    windows::require_persistent_acls(parent).map_err(|error| at(parent, error))?;
    let destination = available_name(parent, name)?;
    let staged = stage(parent)?;
    if let Err(error) = copy_directory(source, &staged, true).and_then(|()| {
        rename_exclusive(&staged, &destination).map_err(|error| at(&destination, error))
    }) {
        if let Err(cleanup) = fs::remove_dir_all(&staged) {
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "{error}; could not remove staging directory {}: {cleanup}",
                    staged.display()
                ),
            ));
        }
        return Err(error);
    }
    sync_directory(parent)?;
    api::host_log!(
        api::hostlog::Category::Lifecycle,
        api::hostlog::Level::Info,
        "local state: backed up pre-0.3.0 data to {}",
        destination.display()
    );
    Ok(())
}

fn available_name(parent: &Path, root_name: &OsStr) -> io::Result<PathBuf> {
    let mut base = root_name.to_os_string();
    base.push("-pre030");
    for suffix in 0..=99 {
        let mut name = base.clone();
        if suffix != 0 {
            name.push(format!("-{suffix}"));
        }
        let path = parent.join(name);
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(error) => return Err(at(&path, error)),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "{}: all backup names through -99 are in use",
            parent.join(base).display()
        ),
    ))
}

fn stage(parent: &Path) -> io::Result<PathBuf> {
    for counter in 0..100 {
        let path = parent.join(format!(".pre030.staging-{}-{counter}", std::process::id()));
        match create_staging_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(at(&path, error)),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{}: no free pre-0.3.0 staging name", parent.display()),
    ))
}

#[cfg(unix)]
fn create_staging_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    // Unlike create_private_dir, this must refuse any existing name.
    fs::DirBuilder::new().mode(0o700).create(path)
}

fn excluded_at_root(name: &[u8]) -> bool {
    const CACHE_PREFIXES: &[&[u8]] = &[b"cache-", b"unpack-", b"map-cache-", b"js-cache-", b"nav-"];

    matches!(
        name,
        b"cache" | b"unpack" | b"map-cache" | b"js-cache" | b"nav" | b"logs" | b"state"
    ) || name.ends_with(b".lock")
        || CACHE_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn is_nav_artifact(name: &[u8]) -> bool {
    // Older homes may have packs in the root or in a revision directory
    // (289/ or 377/). Preserve everything else in those directories.
    const SUFFIXES: &[&[u8]] = &[
        b".navpack",
        b".navflags",
        b".navdesc",
        b".navreach",
        b".navcanlight",
        b".navpois",
    ];
    SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

fn copy_directory(source: &Path, destination: &Path, top_level: bool) -> io::Result<()> {
    for entry in fs::read_dir(source).map_err(|error| at(source, error))? {
        let entry = entry.map_err(|error| at(source, error))?;
        let name = entry.file_name();
        if top_level && excluded_at_root(name.as_encoded_bytes()) {
            continue;
        }
        let from = entry.path();
        let metadata = fs::symlink_metadata(&from).map_err(|error| at(&from, error))?;
        if is_link(&metadata) {
            if top_level {
                continue;
            }
            return Err(at(
                &from,
                io::Error::other("link inside a saved-data directory"),
            ));
        }
        if metadata.is_file() && is_nav_artifact(name.as_encoded_bytes()) {
            continue;
        }
        let to = destination.join(name);
        if metadata.is_dir() {
            vault::check_private_path(&from, vault::PrivateKind::Dir)?;
            vault::create_private_dir(&to).map_err(|error| at(&to, error))?;
            copy_directory(&from, &to, false)?;
        } else if metadata.is_file() {
            copy_file(&from, &to)?;
        }
    }
    sync_directory(destination)
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    fs::File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(|error| at(path, error))
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    // On Windows the files are flushed before the journaled directory rename.
    Ok(())
}

#[cfg(windows)]
fn reject_reparse_directory(path: &Path) -> io::Result<()> {
    if is_link(&fs::symlink_metadata(path).map_err(|error| at(path, error))?) {
        return Err(at(path, io::Error::other("not a regular directory")));
    }
    Ok(())
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_symlink()
    }
}

fn copy_file(source: &Path, destination: &Path) -> io::Result<()> {
    let mut read = OpenOptions::new();
    let mut write = OpenOptions::new();
    read.read(true);
    write.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        read.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        write.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        read.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        // The file inherits the protected DACL of the staging tree.
    }
    let mut input = read.open(source).map_err(|error| at(source, error))?;
    let metadata = input.metadata().map_err(|error| at(source, error))?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(at(source, io::Error::other("not a regular file")));
    }
    let mut output = write
        .open(destination)
        .map_err(|error| at(destination, error))?;
    io::copy(&mut input, &mut output).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("{} to {}: {error}", source.display(), destination.display()),
        )
    })?;
    output.sync_all().map_err(|error| at(destination, error))
}

fn at(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

// A metadata check followed by fs::rename can replace a directory created
// by another process between those calls. Ask the filesystem not to replace.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_exclusive(source: &Path, destination: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let source = CString::new(source.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    // SAFETY: Both arguments are live, NUL-terminated path strings.
    let result = unsafe {
        #[cfg(target_os = "macos")]
        {
            libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL)
        }
        #[cfg(target_os = "linux")]
        {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                source.as_ptr(),
                libc::AT_FDCWD,
                destination.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_exclusive(_source: &Path, _destination: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic backup publication is not supported on this platform",
    ))
}

#[cfg(windows)]
use windows::{create_staging_dir, rename_exclusive};

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::ptr;

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        descriptor: *mut c_void,
        inherit_handle: i32,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl: *const u16,
            revision: u32,
            descriptor: *mut *mut c_void,
            length: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateDirectoryW(path: *const u16, attributes: *const SecurityAttributes) -> i32;
        fn MoveFileW(source: *const u16, destination: *const u16) -> i32;
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
        fn GetVolumeInformationByHandleW(
            file: *mut c_void,
            volume_name: *mut u16,
            volume_name_size: u32,
            serial: *mut u32,
            max_component: *mut u32,
            flags: *mut u32,
            filesystem_name: *mut u16,
            filesystem_name_size: u32,
        ) -> i32;
    }

    pub(super) fn require_persistent_acls(path: &Path) -> io::Result<()> {
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_PERSISTENT_ACLS: u32 = 0x8;
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let mut flags = 0;
        // SAFETY: The directory owns the live handle, flags is writable, and
        // Windows allows null for the optional outputs we do not request.
        if unsafe {
            GetVolumeInformationByHandleW(
                directory.as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut flags,
                ptr::null_mut(),
                0,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if flags & FILE_PERSISTENT_ACLS == 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the backup volume does not support private access control lists",
            ));
        }
        Ok(())
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    pub(super) fn create_staging_dir(path: &Path) -> io::Result<()> {
        // Protected DACL: do not inherit the parent ACL. Only Owner Rights
        // has full access, and both file and directory children inherit it.
        let sddl: Vec<u16> = "D:P(A;OICI;FA;;;OW)".encode_utf16().chain([0]).collect();
        let mut descriptor = ptr::null_mut();
        let path = wide(path);
        // SAFETY: Strings live through each call and are NUL-terminated.
        // On success Windows allocates one descriptor for LocalFree.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                ptr::null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let attributes = SecurityAttributes {
                length: std::mem::size_of::<SecurityAttributes>() as u32,
                descriptor,
                inherit_handle: 0,
            };
            let result = if CreateDirectoryW(path.as_ptr(), &attributes) == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            };
            LocalFree(descriptor);
            result
        }
    }

    pub(super) fn rename_exclusive(source: &Path, destination: &Path) -> io::Result<()> {
        let source = wide(source);
        let destination = wide(destination);
        // SAFETY: MoveFileW reads two live, NUL-terminated path strings.
        if unsafe { MoveFileW(source.as_ptr(), destination.as_ptr()) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}
