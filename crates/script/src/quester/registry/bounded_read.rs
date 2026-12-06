//! Cooperative bounded reads of folder Path and index files. Each read unit
//! takes at most one chunk, and the whole file is capped at the registry's
//! per-file byte bound.

use super::*;

const FILE_READ_CHUNK_BYTES: usize = 64 * 1024;

pub(super) struct BoundedRead {
    file: File,
    bytes: Vec<u8>,
}

impl BoundedRead {
    pub(super) fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Read at most one fixed-size chunk. `Some` means EOF and transfers the
    /// bounded bytes; `None` means another cooperative read unit is required.
    pub(super) fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, CompileError> {
        let mut chunk = [0_u8; FILE_READ_CHUNK_BYTES];
        let remaining = MAX_REGISTRY_FILE_BYTES + 1 - self.bytes.len();
        let limit = remaining.min(FILE_READ_CHUNK_BYTES);
        let count = self
            .file
            .read(&mut chunk[..limit])
            .map_err(|error| CompileError::code("read-file").with_detail(error.to_string()))?;
        if count == 0 {
            return Ok(Some(std::mem::take(&mut self.bytes)));
        }
        self.bytes.extend_from_slice(&chunk[..count]);
        if self.bytes.len() > MAX_REGISTRY_FILE_BYTES {
            return Err(CompileError::code("file-too-large").with_detail("Path file exceeds 1 MiB"));
        }
        Ok(None)
    }
}

fn open_nonblocking(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path)
}

pub(super) fn open_bounded(path: &Path) -> Result<BoundedRead, CompileError> {
    let file = open_nonblocking(path)
        .map_err(|error| CompileError::code("read-file").with_detail(error.to_string()))?;
    let metadata = file
        .metadata()
        .map_err(|error| CompileError::code("read-file").with_detail(error.to_string()))?;
    if !metadata.is_file() {
        return Err(CompileError::code("not-a-file").with_detail("Path must be a regular file"));
    }
    if metadata.len() > MAX_PATH_BYTES {
        return Err(CompileError::code("file-too-large").with_detail("Path file exceeds 1 MiB"));
    }
    Ok(BoundedRead {
        file,
        bytes: Vec::with_capacity(metadata.len() as usize),
    })
}
