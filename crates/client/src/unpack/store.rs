use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use flate2::read::GzDecoder;

use super::{file_size, ArchiveStats, UnpackError, ARCHIVES};
use crate::io::jagfile::JagFile;
use crate::io::ondemand::cache_read;
use crate::io::packet::Packet;

/// Version and CRC tables for one archive, read from the versionlist jag.
/// `version == 0` means the entry is intentionally absent from this cache
/// revision (Java `OnDemand.validFile` / `versions[archive][file] != 0`);
/// any entry with a nonzero version is *required* and must be readable and
/// validate against its CRC.
pub(super) struct ArchiveTables {
    pub(super) version_table: &'static str,
    pub(super) crc_table: &'static str,
    pub(super) versions: Vec<i32>,
    pub(super) crcs: Vec<i32>,
}

impl ArchiveTables {
    pub(super) fn read(
        jag: &JagFile,
        version_table: &'static str,
        crc_table: &'static str,
    ) -> Result<Self, UnpackError> {
        let versions_raw = jag.read(version_table).ok_or_else(|| {
            UnpackError::new(format!("versionlist missing `{version_table}` table"))
        })?;
        let crcs_raw = jag
            .read(crc_table)
            .ok_or_else(|| UnpackError::new(format!("versionlist missing `{crc_table}` table")))?;
        let mut versions = Vec::with_capacity(versions_raw.len() / 2);
        let mut packet = Packet::new(versions_raw);
        while packet.pos + 2 <= packet.data().len() {
            versions.push(packet.g2());
        }
        let mut crcs = Vec::with_capacity(crcs_raw.len() / 4);
        let mut packet = Packet::new(crcs_raw);
        while packet.pos + 4 <= packet.data().len() {
            crcs.push(packet.g4());
        }
        if crcs.len() < versions.len() {
            return Err(UnpackError::new(format!(
                "versionlist `{crc_table}` covers {} of {} `{version_table}` entries",
                crcs.len(),
                versions.len()
            )));
        }
        Ok(Self {
            version_table,
            crc_table,
            versions,
            crcs,
        })
    }

    pub(super) fn total(&self) -> u32 {
        self.versions.len() as u32
    }

    /// Selected version of one entry; 0 (absent) when the table does not
    /// cover the index.
    pub(super) fn version(&self, file: i32) -> i32 {
        self.versions.get(file as usize).copied().unwrap_or(0)
    }

    pub(super) fn crc(&self, file: i32) -> i32 {
        self.crcs.get(file as usize).copied().unwrap_or(0)
    }

    /// `(file, version)` for every required entry, in index order.
    pub(super) fn required(&self) -> impl Iterator<Item = i32> + '_ {
        (0..self.versions.len() as i32).filter(move |file| self.version(*file) != 0)
    }
}

pub(super) fn read_archive_tables(
    jag: &JagFile,
) -> Result<[ArchiveTables; ARCHIVES.len()], UnpackError> {
    Ok([
        ArchiveTables::read(jag, ARCHIVES[0].0, ARCHIVES[0].1)?,
        ArchiveTables::read(jag, ARCHIVES[1].0, ARCHIVES[1].1)?,
        ArchiveTables::read(jag, ARCHIVES[2].0, ARCHIVES[2].1)?,
        ArchiveTables::read(jag, ARCHIVES[3].0, ARCHIVES[3].1)?,
    ])
}

/// Local `main_file_cache` store reader: the normal source when the cache was
/// unpacked by the engine (or a previous run) and is complete.
pub(super) struct StorePayload<'a> {
    cache_dir: &'a str,
    idx: i32,
    tables: &'a ArchiveTables,
    idx_file: File,
    idx_entries: i32,
}

impl<'a> StorePayload<'a> {
    pub(super) fn open(
        cache_dir: &'a str,
        idx: i32,
        tables: &'a ArchiveTables,
    ) -> Result<Self, UnpackError> {
        let store_dir = file_store_dir(cache_dir)
            .ok_or_else(|| UnpackError::new("main_file_cache.dat not found"))?;
        let path = format!("{store_dir}/main_file_cache.idx{idx}");
        let idx_file = File::open(&path).map_err(|e| UnpackError::io("open idx", e))?;
        let idx_entries = (idx_file
            .metadata()
            .map_err(|e| UnpackError::io("stat idx", e))?
            .len()
            / 6) as i32;
        Ok(Self {
            cache_dir,
            idx,
            tables,
            idx_file,
            idx_entries,
        })
    }
}

impl StorePayload<'_> {
    /// **Validated, gunzipped** payloads for `files` — the same bytes
    /// `unpack_archive` writes as records. A required entry the store cannot
    /// produce is an error.
    pub(super) fn payloads(
        &mut self,
        archive: i32,
        files: &[i32],
    ) -> Result<Vec<Vec<u8>>, UnpackError> {
        let mut out = Vec::with_capacity(files.len());
        for &file in files {
            let version = self.tables.version(file);
            if file >= self.idx_entries {
                return Err(UnpackError::new(format!(
                    "archive {archive} file {file}: index {} requires version {version} but has no store record",
                    self.tables.version_table
                )));
            }
            let size =
                idx_size(&mut self.idx_file, file).map_err(|e| UnpackError::io("read idx", e))?;
            if size <= 0 {
                return Err(UnpackError::new(format!(
                    "archive {archive} file {file}: index {} requires version {version} but the store entry is empty",
                    self.tables.version_table
                )));
            }
            let data = cache_read(self.cache_dir, self.idx, file).ok_or_else(|| {
                UnpackError::new(format!(
                    "archive {archive} file {file}: idx size {size} but read failed (corrupt sector chain)"
                ))
            })?;
            if !crate::io::ondemand::validate(self.tables.crc(file), version, Some(&data)) {
                return Err(UnpackError::new(format!(
                    "archive {archive} file {file}: index {} version {version} but the store payload failed the versionlist version/CRC check ({})",
                    self.tables.version_table, self.tables.crc_table
                )));
            }
            let body = if data.len() >= 2 {
                &data[..data.len() - 2]
            } else {
                &data
            };
            let raw = gunzip(body).ok_or_else(|| {
                UnpackError::new(format!(
                    "archive {archive} file {file}: corrupt gzip stream"
                ))
            })?;
            out.push(raw);
        }
        Ok(out)
    }
}

/// Local-store entries read before each write; bounds the payloads held.
const PAYLOAD_BATCH: usize = 16;

/// Write one archive's record stream from the local store: every required
/// entry is read and written in index order, `version == 0` entries are
/// counted as intentionally absent, and any required entry the store cannot
/// produce is a hard error — an incomplete store never yields a snapshot.
/// The network fill writes the same records through [`super::fill::NetworkSnapshot`].
pub(super) fn unpack_archive(
    out_dir: &Path,
    tables: &ArchiveTables,
    idx: i32,
    file_name: &str,
    source: &mut StorePayload<'_>,
) -> Result<ArchiveStats, UnpackError> {
    let out_path = out_dir.join(file_name);
    let mut out = File::create(&out_path).map_err(|e| UnpackError::io("create archive file", e))?;
    let mut stats = ArchiveStats {
        total: tables.total(),
        unpacked: 0,
        skipped: 0,
        bytes: 0,
    };
    // Count the intentionally absent entries first so `total == unpacked +
    // skipped` holds even when a required entry fails.
    stats.skipped = (0..tables.versions.len() as i32)
        .filter(|file| tables.version(*file) == 0)
        .count() as u32;

    let mut pending: Vec<i32> = Vec::with_capacity(PAYLOAD_BATCH);
    for file in tables.required() {
        pending.push(file);
        if pending.len() >= PAYLOAD_BATCH {
            write_records(&mut out, &mut stats, &mut pending, &mut *source, idx)?;
        }
    }
    if !pending.is_empty() {
        write_records(&mut out, &mut stats, &mut pending, &mut *source, idx)?;
    }

    out.flush()
        .map_err(|e| UnpackError::io("flush archive file", e))?;
    out.sync_all()
        .map_err(|e| UnpackError::io("sync archive file", e))?;
    drop(out);
    stats.bytes = file_size(&out_path).map_err(|e| UnpackError::io("stat archive file", e))?;
    Ok(stats)
}

fn write_records(
    out: &mut File,
    stats: &mut ArchiveStats,
    pending: &mut Vec<i32>,
    source: &mut StorePayload<'_>,
    idx: i32,
) -> Result<(), UnpackError> {
    let payloads = source.payloads(idx, pending)?;
    debug_assert_eq!(payloads.len(), pending.len());
    for (file, raw) in pending.iter().zip(payloads.iter()) {
        encode_record(out, *file as u32, raw).map_err(|e| UnpackError::io("write record", e))?;
        stats.unpacked += 1;
    }
    pending.clear();
    Ok(())
}

/// Directory that actually holds `main_file_cache.dat`: `cache_dir` itself,
/// or (the engine layout) its parent — one level above the jag pack.
pub(crate) fn file_store_dir(cache_dir: &str) -> Option<String> {
    let here = Path::new(cache_dir);
    if here.join("main_file_cache.dat").is_file() {
        return Some(cache_dir.to_string());
    }
    let parent = here.parent()?;
    if parent.join("main_file_cache.dat").is_file() {
        return Some(parent.to_str()?.to_string());
    }
    None
}

pub(super) fn idx_size(idx_file: &mut File, file: i32) -> io::Result<i32> {
    idx_file.seek(SeekFrom::Start(file as u64 * 6))?;
    let mut rec = [0u8; 6];
    idx_file.read_exact(&mut rec)?;
    Ok(((rec[0] as i32) << 16) + ((rec[1] as i32) << 8) + rec[2] as i32)
}

/// `gunzipSync(subarray(0, length - 2))` from TS `loop`/`OnDemand::loop_request`.
/// Unlike the network path (which keeps the raw bytes so a failure surfaces
/// downstream), the one-shot tool has no downstream: a corrupt stream must be
/// a hard error, so failure is signalled as `None`.
pub(super) fn gunzip(src: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    GzDecoder::new(src).read_to_end(&mut out).ok()?;
    Some(out)
}

/// Length-prefixed record: `[id: u32 LE][len: u32 LE][len bytes]`.
pub(super) fn encode_record<W: Write>(out: &mut W, id: u32, data: &[u8]) -> io::Result<()> {
    out.write_all(&id.to_le_bytes())?;
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)
}

/// Inverse of `encode_record`; `None` on a truncated header or body.
pub(super) fn decode_record<'a>(data: &'a [u8], pos: &mut usize) -> Option<(u32, &'a [u8])> {
    if *pos + 8 > data.len() {
        return None;
    }
    let id = u32::from_le_bytes(data[*pos..*pos + 4].try_into().ok()?);
    let len = u32::from_le_bytes(data[*pos + 4..*pos + 8].try_into().ok()?) as usize;
    *pos += 8;
    if *pos + len > data.len() {
        return None;
    }
    let bytes = &data[*pos..*pos + len];
    *pos += len;
    Some((id, bytes))
}

pub(super) fn open_store_payloads<'a>(
    store_dir: &'a str,
    tables: &'a [ArchiveTables; ARCHIVES.len()],
) -> Result<[StorePayload<'a>; ARCHIVES.len()], UnpackError> {
    Ok([
        StorePayload::open(store_dir, ARCHIVES[0].2, &tables[0])?,
        StorePayload::open(store_dir, ARCHIVES[1].2, &tables[1])?,
        StorePayload::open(store_dir, ARCHIVES[2].2, &tables[2])?,
        StorePayload::open(store_dir, ARCHIVES[3].2, &tables[3])?,
    ])
}

pub(super) fn unpack_stores(
    staging: &Path,
    tables: &[ArchiveTables; ARCHIVES.len()],
    stores: &mut [StorePayload<'_>; ARCHIVES.len()],
) -> Result<[ArchiveStats; ARCHIVES.len()], UnpackError> {
    let mut archives: [ArchiveStats; ARCHIVES.len()] = Default::default();
    for (index, (_, _, store_idx, file_name)) in ARCHIVES.into_iter().enumerate() {
        archives[index] = unpack_archive(
            staging,
            &tables[index],
            store_idx,
            file_name,
            &mut stores[index],
        )?;
    }
    Ok(archives)
}
