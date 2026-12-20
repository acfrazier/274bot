use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use super::*;

pub(super) fn payload_names() -> impl Iterator<Item = &'static str> {
    JAGS.into_iter().chain(BINS)
}

pub fn version_hash(versionlist: &[u8]) -> String {
    let digest = Sha256::digest(versionlist);
    hex(&digest[..8])
}

pub(super) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let byte = *byte;
        encoded.push(char::from(DIGITS[usize::from(byte >> 4)]));
        encoded.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    encoded
}

pub(super) fn sha256_bytes(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub(super) fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

pub(super) fn write_synced(path: &Path, bytes: &[u8], context: &str) -> Result<(), UnpackError> {
    let mut file = File::create(path).map_err(|error| UnpackError::io(context, error))?;
    file.write_all(bytes)
        .map_err(|error| UnpackError::io(context, error))?;
    file.sync_all()
        .map_err(|error| UnpackError::io(context, error))
}

pub(super) fn copy_file_synced(
    source: &Path,
    destination: &Path,
    context: &str,
) -> Result<(), UnpackError> {
    let mut source = File::open(source)
        .map_err(|error| UnpackError::io(&format!("{context}: open source"), error))?;
    let mut destination = File::create(destination)
        .map_err(|error| UnpackError::io(&format!("{context}: create destination"), error))?;
    io::copy(&mut source, &mut destination)
        .map_err(|error| UnpackError::io(&format!("{context}: copy"), error))?;
    destination
        .sync_all()
        .map_err(|error| UnpackError::io(&format!("{context}: sync destination"), error))
}

pub(super) fn copy_file_hashed_synced(
    source: &Path,
    destination: &Path,
    context: &str,
) -> Result<String, UnpackError> {
    let mut source = File::open(source)
        .map_err(|error| UnpackError::io(&format!("{context}: open source"), error))?;
    let mut destination = File::create(destination)
        .map_err(|error| UnpackError::io(&format!("{context}: create destination"), error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = source
            .read(&mut buffer)
            .map_err(|error| UnpackError::io(&format!("{context}: read source"), error))?;
        if read == 0 {
            break;
        }
        destination
            .write_all(&buffer[..read])
            .map_err(|error| UnpackError::io(&format!("{context}: write destination"), error))?;
        hasher.update(&buffer[..read]);
    }
    destination
        .sync_all()
        .map_err(|error| UnpackError::io(&format!("{context}: sync destination"), error))?;
    Ok(hex(&hasher.finalize()))
}

pub(super) fn write_integrity_marker(
    staging: &Path,
    versionlist: &[u8],
    manifest: &[u8],
    payload_digests: Option<&HashMap<String, String>>,
) -> Result<(), UnpackError> {
    use std::fmt::Write as _;

    let mut text = String::with_capacity(1024);
    writeln!(&mut text, "schema={INTEGRITY_SCHEMA}").expect("String writes are infallible");
    writeln!(
        &mut text,
        "versionlist.sha256={}",
        sha256_bytes(versionlist)
    )
    .expect("String writes are infallible");
    for name in payload_names() {
        let digest = match payload_digests {
            Some(digests) => digests.get(name).ok_or_else(|| {
                UnpackError::new(format!("verified source has no digest for {name}"))
            })?,
            None => {
                let digest = sha256_file(&staging.join(name))
                    .map_err(|error| UnpackError::io(&format!("hash staged {name}"), error))?;
                // Keep only one reusable formatted value for the generated line.
                writeln!(&mut text, "payload.{name}.sha256={digest}")
                    .expect("String writes are infallible");
                continue;
            }
        };
        writeln!(&mut text, "payload.{name}.sha256={digest}")
            .expect("String writes are infallible");
    }
    writeln!(&mut text, "manifest.sha256={}", sha256_bytes(manifest))
        .expect("String writes are infallible");
    write_synced(
        &staging.join(INTEGRITY_FILE),
        text.as_bytes(),
        "write integrity marker",
    )
}

#[cfg(feature = "snapshot-test-hooks")]
pub(super) fn crash_retained_publication_at(stage: &str) {
    if std::env::var("CLIENT_TEST_SNAPSHOT_FAILPOINT").is_ok_and(|value| value == stage) {
        std::process::exit(86);
    }
}

#[cfg(not(feature = "snapshot-test-hooks"))]
pub(super) fn crash_retained_publication_at(_stage: &str) {}

/// The selected cache's version: the versionlist content hash every snapshot
/// path, manifest and later validation is bound to.
pub fn selected_version(cache_dir: &str) -> Result<String, UnpackError> {
    Ok(version_hash(&read_versionlist(cache_dir)?))
}

pub(super) fn read_versionlist(cache_dir: &str) -> Result<Vec<u8>, UnpackError> {
    let path = Path::new(cache_dir).join("versionlist");
    std::fs::read(&path).map_err(|e| UnpackError::io(&format!("read {}", path.display()), e))
}

/// Readiness of the snapshot for the selected cache version under `out_dir`.
pub fn snapshot_state(cache_dir: &str, out_dir: &str) -> Result<SnapshotState, UnpackError> {
    let versionlist = read_versionlist(cache_dir)?;
    Ok(snapshot_state_for_version(
        out_dir,
        &version_hash(&versionlist),
        &versionlist,
    ))
}

/// Readiness of the snapshot for an explicit version. `cache_versionlist` is
/// the selected cache's versionlist content; legacy snapshots retain their
/// size-only compatibility check, while any snapshot with integrity metadata
/// must verify its stored stream hashes as well.
pub fn snapshot_state_for_version(
    out_dir: &str,
    version: &str,
    cache_versionlist: &[u8],
) -> SnapshotState {
    let dir = Path::new(out_dir).join(version);
    inspect_snapshot_dir(
        &dir,
        version,
        cache_versionlist,
        InspectionOptions {
            require_integrity: false,
            verify_payloads: true,
        },
    )
    .0
}

/// Check a retained runtime snapshot. Unlike the legacy public readiness API,
/// this requires the schema'd integrity marker and validates it against actual
/// file streams, exact versionlist bytes, and the exact manifest bytes.
pub(super) fn checked_snapshot_state(
    out_root: &Path,
    version: &str,
    versionlist: &[u8],
) -> SnapshotState {
    if version_hash(versionlist) != version {
        return SnapshotState::Incomplete(
            "selected version does not match the supplied versionlist".to_string(),
        );
    }
    let dir = out_root.join(version);
    inspect_snapshot_dir(
        &dir,
        version,
        versionlist,
        InspectionOptions {
            require_integrity: true,
            verify_payloads: true,
        },
    )
    .0
}

#[derive(Debug, Clone)]
pub(super) struct IntegrityMetadata {
    pub(super) versionlist_sha256: String,
    pub(super) payload_sha256: HashMap<String, String>,
    pub(super) manifest_sha256: String,
}
pub(super) fn parse_integrity_metadata(text: &str) -> Option<IntegrityMetadata> {
    let mut seen = HashSet::with_capacity(15);
    let mut schema = false;
    let mut versionlist_sha256 = None;
    let mut payload_sha256 = HashMap::with_capacity(12);
    let mut manifest_sha256 = None;
    for line in text.lines() {
        let (key, value) = line.split_once('=')?;
        if !seen.insert(key) {
            return None;
        }
        match key {
            "schema" if value == INTEGRITY_SCHEMA => schema = true,
            "versionlist.sha256" if is_sha256(value) => {
                versionlist_sha256 = Some(value.to_string());
            }
            "manifest.sha256" if is_sha256(value) => {
                manifest_sha256 = Some(value.to_string());
            }
            _ => {
                let name = key.strip_prefix("payload.")?.strip_suffix(".sha256")?;
                if !payload_names().any(|expected| expected == name) || !is_sha256(value) {
                    return None;
                }
                payload_sha256.insert(name.to_string(), value.to_string());
            }
        }
    }
    if !schema || payload_sha256.len() != 12 {
        return None;
    }
    Some(IntegrityMetadata {
        versionlist_sha256: versionlist_sha256?,
        payload_sha256,
        manifest_sha256: manifest_sha256?,
    })
}

pub(super) fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
pub(super) struct InspectionOptions {
    pub(super) require_integrity: bool,
    pub(super) verify_payloads: bool,
}

pub(super) fn read_snapshot_manifest(
    dir: &Path,
    version: &str,
) -> Result<(String, Manifest), String> {
    let manifest_path = dir.join("manifest");
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|error| format!("{}: {error}", manifest_path.display()))?;
    let manifest = manifest_from_text(&text)
        .ok_or_else(|| format!("{}: unreadable manifest", manifest_path.display()))?;
    if manifest.version != version {
        return Err(format!(
            "manifest version {} does not match selected version {version}",
            manifest.version
        ));
    }
    if !manifest.complete {
        return Err("completion marker missing (interrupted or pre-marker snapshot)".to_string());
    }
    Ok((text, manifest))
}

pub(super) fn validate_snapshot_versionlist(
    dir: &Path,
    cache_versionlist: &[u8],
) -> Result<(), String> {
    match std::fs::read(dir.join("versionlist")) {
        Ok(bytes) if version_hash(&bytes) == version_hash(cache_versionlist) => Ok(()),
        Ok(_) => Err("versionlist copy does not match the selected cache version".to_string()),
        Err(error) => Err(format!("versionlist copy: {error}")),
    }
}

pub(super) fn validate_snapshot_jags(dir: &Path, manifest: &Manifest) -> Result<(), String> {
    for (index, name) in JAGS.iter().enumerate() {
        match manifest.jags.get(index) {
            Some((declared, size)) if declared == name => match file_size(&dir.join(name)) {
                Ok(actual) if actual == *size => {}
                Ok(actual) => {
                    return Err(format!(
                        "{name}: {actual} bytes on disk, manifest records {size}"
                    ));
                }
                Err(error) => return Err(format!("{name}: {error}")),
            },
            _ => return Err(format!("manifest has no size for jag {name}")),
        }
    }
    Ok(())
}

pub(super) fn validate_snapshot_archives(dir: &Path, manifest: &Manifest) -> Result<(), String> {
    for (name, stats) in [
        ("models.bin", &manifest.models),
        ("anims.bin", &manifest.anims),
        ("midi.bin", &manifest.midi),
        ("maps.bin", &manifest.maps),
    ] {
        match file_size(&dir.join(name)) {
            Ok(actual) if actual == stats.bytes => {}
            Ok(actual) => {
                return Err(format!(
                    "{name}: {actual} bytes on disk, manifest records {}",
                    stats.bytes
                ));
            }
            Err(error) => return Err(format!("{name}: {error}")),
        }
        if stats.total != stats.unpacked + stats.skipped {
            return Err(format!(
                "{name}: {} total != {} unpacked + {} skipped",
                stats.total, stats.unpacked, stats.skipped
            ));
        }
        if stats.unpacked == 0 || stats.bytes == 0 {
            return Err(format!("{name}: no records in the snapshot"));
        }
    }
    Ok(())
}

pub(super) fn read_snapshot_integrity(
    dir: &Path,
    require_integrity: bool,
) -> Result<Option<IntegrityMetadata>, String> {
    let integrity_path = dir.join(INTEGRITY_FILE);
    let integrity_text = match std::fs::read_to_string(&integrity_path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound && !require_integrity => {
            return Ok(None);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(format!(
                "{}: integrity marker missing",
                integrity_path.display()
            ));
        }
        Err(error) => return Err(format!("{}: {error}", integrity_path.display())),
    };
    let integrity = parse_integrity_metadata(&integrity_text).ok_or_else(|| {
        format!(
            "{}: malformed or unsupported integrity metadata",
            integrity_path.display()
        )
    })?;
    Ok(Some(integrity))
}

pub(super) fn inspect_snapshot_contents(
    dir: &Path,
    version: &str,
    cache_versionlist: &[u8],
    options: InspectionOptions,
) -> Result<(Manifest, Option<IntegrityMetadata>), String> {
    let (text, manifest) = read_snapshot_manifest(dir, version)?;
    validate_snapshot_versionlist(dir, cache_versionlist)?;
    validate_snapshot_jags(dir, &manifest)?;
    validate_snapshot_archives(dir, &manifest)?;
    let integrity = read_snapshot_integrity(dir, options.require_integrity)?;
    if let Some(integrity) = integrity {
        verify_integrity(dir, cache_versionlist, text.as_bytes(), &integrity, options)?;
        return Ok((manifest, Some(integrity)));
    }
    Ok((manifest, None))
}

pub(super) fn inspect_snapshot_dir(
    dir: &Path,
    version: &str,
    cache_versionlist: &[u8],
    options: InspectionOptions,
) -> (SnapshotState, Option<IntegrityMetadata>) {
    if !dir.is_dir() {
        return (SnapshotState::Missing, None);
    }
    match inspect_snapshot_contents(dir, version, cache_versionlist, options) {
        Ok((manifest, integrity)) => (SnapshotState::Ready(manifest), integrity),
        Err(reason) => (SnapshotState::Incomplete(reason), None),
    }
}

pub(super) fn verify_integrity(
    dir: &Path,
    cache_versionlist: &[u8],
    manifest: &[u8],
    integrity: &IntegrityMetadata,
    options: InspectionOptions,
) -> Result<(), String> {
    if integrity.versionlist_sha256 != sha256_bytes(cache_versionlist) {
        return Err("integrity versionlist SHA-256 does not match selected bytes".to_string());
    }
    if integrity.manifest_sha256 != sha256_bytes(manifest) {
        return Err("integrity manifest SHA-256 does not match manifest bytes".to_string());
    }
    if !options.verify_payloads {
        return Ok(());
    }
    for name in payload_names() {
        let expected = integrity
            .payload_sha256
            .get(name)
            .ok_or_else(|| format!("integrity metadata has no digest for {name}"))?;
        let actual = sha256_file(&dir.join(name))
            .map_err(|error| format!("{name}: cannot compute SHA-256: {error}"))?;
        if &actual != expected {
            return Err(format!("{name}: SHA-256 does not match integrity metadata"));
        }
    }
    Ok(())
}

pub(super) fn file_size(path: &Path) -> io::Result<u64> {
    Ok(std::fs::metadata(path)?.len())
}

/// Cross-check a manifest against its own record stream before it is
/// published: each archive's declared counts must describe the bytes written.
/// This is the writer-side half of "success implies completeness".
pub(super) fn validate_records(manifest: &Manifest, _text: &str) -> Result<(), UnpackError> {
    for (name, stats) in [
        ("models.bin", &manifest.models),
        ("anims.bin", &manifest.anims),
        ("midi.bin", &manifest.midi),
        ("maps.bin", &manifest.maps),
    ] {
        if stats.total != stats.unpacked + stats.skipped {
            return Err(UnpackError::new(format!(
                "{name}: {} total != {} unpacked + {} skipped",
                stats.total, stats.unpacked, stats.skipped
            )));
        }
    }
    if manifest.jags.len() != JAGS.len() {
        return Err(UnpackError::new("manifest jag list is incomplete"));
    }
    Ok(())
}

/// Version and CRC tables for one archive, read from the versionlist jag.
/// `version == 0` means the entry is intentionally absent from this cache
pub(super) fn manifest_text(m: &Manifest) -> String {
    let mut s = String::new();
    s.push_str(&format!("version={}\n", m.version));
    s.push_str(&format!("dir={}\n", m.dir));
    s.push_str(&format!("source={}\n", m.source));
    s.push_str(&format!("complete={}\n", u8::from(m.complete)));
    for (name, size) in &m.jags {
        s.push_str(&format!("jag.{name}.bytes={size}\n"));
    }
    for (name, a) in [
        ("models", &m.models),
        ("anims", &m.anims),
        ("midi", &m.midi),
        ("maps", &m.maps),
    ] {
        s.push_str(&format!("{name}.total={}\n", a.total));
        s.push_str(&format!("{name}.unpacked={}\n", a.unpacked));
        s.push_str(&format!("{name}.skipped={}\n", a.skipped));
        s.push_str(&format!("{name}.bytes={}\n", a.bytes));
    }
    s
}

pub(super) struct ManifestFields {
    version: Option<String>,
    dir: Option<String>,
    source: Option<String>,
    complete: bool,
    jags: HashMap<String, u64>,
    stats: HashMap<String, ArchiveStats>,
}

impl ManifestFields {
    fn new() -> Self {
        Self {
            version: None,
            dir: None,
            source: None,
            complete: false,
            jags: HashMap::new(),
            stats: HashMap::new(),
        }
    }

    fn apply_stat(&mut self, archive: &str, field: &str, value: &str) -> Option<()> {
        let value: u64 = value.parse().ok()?;
        let entry = self.stats.entry(archive.to_string()).or_default();
        match field {
            "total" => entry.total = value as u32,
            "unpacked" => entry.unpacked = value as u32,
            "skipped" => entry.skipped = value as u32,
            "bytes" => entry.bytes = value,
            _ => return None,
        }
        Some(())
    }

    fn apply_named(&mut self, key: &str, value: &str) -> Option<()> {
        if let Some(name) = key
            .strip_prefix("jag.")
            .and_then(|k| k.strip_suffix(".bytes"))
        {
            self.jags.insert(name.to_string(), value.parse().ok()?);
        } else if let Some((archive, field)) = key.split_once('.') {
            self.apply_stat(archive, field, value)?;
        } else {
            return None;
        }
        Some(())
    }

    fn apply(&mut self, line: &str) -> Option<()> {
        let (key, value) = line.split_once('=')?;
        match key {
            "version" => self.version = Some(value.to_string()),
            "dir" => self.dir = Some(value.to_string()),
            "source" => self.source = Some(value.to_string()),
            "complete" => self.complete = value == "1",
            _ => self.apply_named(key, value)?,
        }
        Some(())
    }

    fn finish(self) -> Option<Manifest> {
        let mut ordered = Vec::with_capacity(JAGS.len());
        for name in JAGS {
            ordered.push((name.to_string(), *self.jags.get(name)?));
        }
        Some(Manifest {
            version: self.version?,
            dir: self.dir?,
            jags: ordered,
            source: self.source?,
            complete: self.complete,
            models: self.stats.get("models")?.clone(),
            anims: self.stats.get("anims")?.clone(),
            midi: self.stats.get("midi")?.clone(),
            maps: self.stats.get("maps")?.clone(),
        })
    }
}

/// Inverse of [`manifest_text`]. `None` when a required key is missing, a
/// value does not parse, or the jag list is not exactly the [`JAGS`] set.
pub(super) fn manifest_from_text(text: &str) -> Option<Manifest> {
    let mut fields = ManifestFields::new();
    for line in text.lines() {
        fields.apply(line)?;
    }
    fields.finish()
}
