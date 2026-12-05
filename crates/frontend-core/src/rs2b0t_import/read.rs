//! Reading the export file: bounded, non-blocking, zeroed.

use std::io::Read;
use std::path::Path;

use serde_json::Value;
use vault::Secret;
use zeroize::{Zeroize, Zeroizing};

use super::parse::{parse_profile_file_inner, ExportFile, ImportError, ImportFailure};
use super::MAX_FILE_BYTES;

/// Zero every string value in a parsed JSON tree when it goes out of scope,
/// so the passwords it held do not stay in freed memory (best effort, as
/// [`Secret`]; what this does not reach is listed in the module docs).
pub(crate) struct WipeOnDrop(pub(crate) Value);

impl Drop for WipeOnDrop {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

fn wipe(value: &mut Value) {
    match value {
        Value::String(text) => text.zeroize(),
        Value::Array(items) => items.iter_mut().for_each(wipe),
        Value::Object(map) => map.values_mut().for_each(wipe),
        _ => {}
    }
}

/// Open `path` for reading without waiting: a FIFO with no writer would
/// otherwise block the caller's frame in `open`. A directory opens too, so
/// the check on the handle refuses it as not a file on every platform.
fn open_for_reading(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.open(path)
}

/// Read at most `limit` bytes from `reader` into a buffer that is zeroed
/// when dropped; `Ok(None)` when there is more. `expected` (the file's
/// length) sizes the buffer, so reading a file that does not grow meanwhile
/// never reallocates it and leaves no unzeroed copy behind.
fn read_bounded(
    reader: impl Read,
    limit: u64,
    expected: u64,
) -> std::io::Result<Option<Zeroizing<Vec<u8>>>> {
    let capacity = usize::try_from(expected.min(limit).saturating_add(1)).unwrap_or(0);
    let mut bytes = Zeroizing::new(Vec::with_capacity(capacity));
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Ok(None);
    }
    Ok(Some(bytes))
}

/// Read and parse the export at `path`: a regular file of at most 16 MiB,
/// bounded on the opened handle (whatever its metadata said). The file
/// text is wiped once parsed.
pub fn read_profile_file(path: &Path) -> Result<ExportFile, ImportError> {
    read_profile_file_inner(path).map_err(ImportError::from)
}

fn read_profile_file_inner(path: &Path) -> Result<ExportFile, ImportFailure> {
    let read_error = |source| ImportFailure::Read {
        path: path.to_path_buf(),
        source: Box::new(source),
    };
    let file = open_for_reading(path).map_err(read_error)?;
    let metadata = file.metadata().map_err(read_error)?;
    if !metadata.is_file() {
        return Err(ImportFailure::NotAFile {
            path: path.to_path_buf(),
        });
    }
    let Some(mut bytes) = read_bounded(file, MAX_FILE_BYTES, metadata.len()).map_err(read_error)?
    else {
        return Err(ImportFailure::TooLarge {
            path: path.to_path_buf(),
        });
    };
    let text = match String::from_utf8(std::mem::take(&mut *bytes)) {
        Ok(text) => Secret::from(text),
        Err(error) => {
            error.into_bytes().zeroize();
            return Err(ImportFailure::NotJson);
        }
    };
    parse_profile_file_inner(&text)
}
