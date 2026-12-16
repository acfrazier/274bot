use super::MAX_PACK_BYTES;
use std::{fs::File, io::Read, path::Path};

pub(super) fn read_pack(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|error| format!("seed pack: {}", error.kind()))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("seed pack metadata: {}", error.kind()))?;
    if !metadata.is_file() {
        return Err("seed pack must be a regular file".into());
    }
    let declared = metadata.len();
    if declared > MAX_PACK_BYTES {
        return Err("seed pack exceeds the 64 KiB size limit".into());
    }
    let capacity = usize::try_from(declared).map_err(|_| "seed pack is too large".to_string())?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take(MAX_PACK_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("seed pack read: {}", error.kind()))?;
    if bytes.len() > capacity || bytes.len() as u64 != declared {
        return Err("seed pack changed while it was being read".into());
    }
    Ok(bytes)
}
