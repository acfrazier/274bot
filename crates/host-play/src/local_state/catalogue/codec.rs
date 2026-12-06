//! The catalogue's byte codecs: file cards, the saved root and their bounds.

use super::*;

pub(super) fn decode_file_component(
    packed: Packed,
    root: &StateRoot,
) -> Result<CatalogueComponent<Arc<[FileCardReference]>>, CatalogueReferenceError> {
    let rows = decode_files(&packed.body, packed.head.rows).ok_or_else(|| {
        state_error(
            root,
            "invalid file reference encoding; restore the paired state backup",
        )
    })?;
    Ok(CatalogueComponent {
        version: packed.head.version,
        value: rows.into(),
    })
}

pub(super) fn checked_root(text: &str) -> Result<PathBuf, &'static str> {
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return Err("not an absolute path");
    }
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err("the path contains `..`");
    }
    Ok(path)
}

struct Count(usize);
impl Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        if self.0 > MAX_CATALOGUE_FILE_BYTES {
            return Err(io::Error::other("file references exceed 4194304 bytes"));
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn encode_files(rows: &[FileCardReference]) -> Result<Vec<u8>, String> {
    if rows.len() > MAX_CATALOGUE_FILE_ROWS {
        return Err(format!(
            "file references exceed {MAX_CATALOGUE_FILE_ROWS} rows"
        ));
    }
    serde_json::to_writer(Count(0), rows).map_err(|error| error.to_string())?;
    let bytes = rows
        .iter()
        .map(|row| 8 + row.name.len() + row.path.len())
        .sum();
    let mut body = Vec::with_capacity(bytes);
    for row in rows {
        body.extend_from_slice(&(row.name.len() as u32).to_be_bytes());
        body.extend_from_slice(&(row.path.len() as u32).to_be_bytes());
        body.extend_from_slice(row.name.as_bytes());
        body.extend_from_slice(row.path.as_bytes());
    }
    Ok(body)
}

pub(super) fn decode_files(mut body: &[u8], rows: usize) -> Option<Vec<FileCardReference>> {
    if rows > MAX_CATALOGUE_FILE_ROWS || body.len() > MAX_CATALOGUE_FILE_BYTES {
        return None;
    }
    let mut result = Vec::with_capacity(rows);
    for _ in 0..rows {
        let lengths = body.get(..8)?;
        let name_len = u32::from_be_bytes(lengths[..4].try_into().ok()?) as usize;
        let path_len = u32::from_be_bytes(lengths[4..].try_into().ok()?) as usize;
        body = body.get(8..)?;
        let name = std::str::from_utf8(body.get(..name_len)?).ok()?.to_string();
        body = body.get(name_len..)?;
        let path = std::str::from_utf8(body.get(..path_len)?).ok()?.to_string();
        body = body.get(path_len..)?;
        result.push(FileCardReference { name, path });
    }
    body.is_empty().then_some(result)
}

pub(super) fn decode_saved_root(
    packed: Packed,
    root: &StateRoot,
) -> Result<CatalogueComponent<Option<PathBuf>>, CatalogueReferenceError> {
    let text = std::str::from_utf8(&packed.body).map_err(|error| state_error(root, error))?;
    let value = if text.is_empty() {
        None
    } else {
        Some(checked_root(text).map_err(|reason| state_error(root, reason))?)
    };
    Ok(CatalogueComponent {
        version: packed.head.version,
        value,
    })
}
