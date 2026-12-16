use super::*;

pub(in crate::scenario_luau) fn read_hashed(
    path: &Path,
    label: &str,
    maximum: u64,
    hasher: &mut Sha256,
) -> Result<Vec<u8>, String> {
    let bytes = read_bounded(path, label, maximum)?;
    let label_len =
        u64::try_from(label.len()).map_err(|_| "fixture label is too long".to_string())?;
    let byte_len =
        u64::try_from(bytes.len()).map_err(|_| "fixture input is too large".to_string())?;
    hasher.update(label_len.to_be_bytes());
    hasher.update(label.as_bytes());
    hasher.update(byte_len.to_be_bytes());
    hasher.update(&bytes);
    Ok(bytes)
}

pub(in crate::scenario_luau) fn read_bounded(
    path: &Path,
    label: &str,
    maximum: u64,
) -> Result<Vec<u8>, String> {
    let file =
        File::open(path).map_err(|error| format!("could not open {label}: {:?}", error.kind()))?;
    let declared = file
        .metadata()
        .map_err(|error| format!("could not read {label} metadata: {:?}", error.kind()))?
        .len();
    if declared > maximum {
        return Err(format!("{label} exceeds its bounded input size"));
    }
    let capacity = usize::try_from(declared).map_err(|_| format!("{label} is too large"))?;
    let mut bytes = Vec::with_capacity(capacity);
    file.take(maximum.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read {label}: {:?}", error.kind()))?;
    if bytes.len() > capacity || bytes.len() as u64 != declared {
        return Err(format!("{label} changed while it was being read"));
    }
    Ok(bytes)
}

pub(in crate::scenario_luau) fn source_text(bytes: Vec<u8>, label: &str) -> Result<String, String> {
    String::from_utf8(bytes).map_err(|_| format!("{label} is not valid UTF-8"))
}

pub(in crate::scenario_luau) fn parse_name_pack(
    bytes: &[u8],
    label: &str,
) -> Result<BTreeMap<i32, String>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| format!("{label} is not valid UTF-8"))?;
    let mut by_id = BTreeMap::new();
    let mut names = BTreeSet::new();
    for (line_number, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let Some((id_text, name_text)) = line.split_once('=') else {
            return Err(format!("{label} line {} is not id=name", line_number + 1));
        };
        let id = id_text
            .trim()
            .parse::<i32>()
            .map_err(|_| format!("{label} contains an invalid id"))?;
        if id < 0 {
            return Err(format!("{label} contains a negative id"));
        }
        let name = name_text.trim();
        validate_name(name, label)?;
        if by_id.insert(id, name.to_owned()).is_some() || !names.insert(name.to_owned()) {
            return Err(format!("{label} contains a duplicate id or name"));
        }
    }
    Ok(by_id)
}

pub(in crate::scenario_luau) fn validate_pack_ids(
    pack: &BTreeMap<i32, String>,
    definition_count: usize,
    label: &str,
) -> Result<(), String> {
    if pack
        .keys()
        .any(|id| id_outside_table(*id, definition_count))
    {
        return Err(format!("{label} references an id outside its server table"));
    }
    Ok(())
}

fn id_outside_table(id: i32, definition_count: usize) -> bool {
    usize::try_from(id).map_or(true, |id| id >= definition_count)
}

pub(in crate::scenario_luau) fn record_count(bytes: &[u8], label: &str) -> Result<usize, String> {
    if bytes.len() < 2 {
        return Err(format!("{label} has no record count"));
    }
    Ok(usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
}
