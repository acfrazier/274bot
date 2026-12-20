use super::*;

pub(crate) fn resolve_file_store(cache_dir: &str) -> Option<String> {
    let here = std::path::Path::new(cache_dir);
    if here.join("main_file_cache.dat").is_file() {
        return Some(cache_dir.to_string());
    }
    let parent = here.parent()?;
    if parent.join("main_file_cache.dat").is_file() {
        return Some(parent.to_str()?.to_string());
    }
    None
}

/// One read from the `main_file_cache` file store, the read path of the
/// engine `FileStream.read` / Java `FileStream.readFromFile` (the client
/// never writes its cache, so the write path is not ported). `pub(crate)`
/// so the client's `maininit` can unpack the whole store eagerly without a
/// server round-trip.
pub(crate) fn cache_read(cache_dir: &str, archive: i32, file: i32) -> Option<Vec<u8>> {
    cache_read_in(cache_dir, archive, file).or_else(|| {
        // Engine layout: jag packs live in pack/client, the main_file_cache
        // lives in pack/ (one directory up).
        let parent = std::path::Path::new(cache_dir).parent()?;
        cache_read_in(parent.to_str()?, archive, file)
    })
}

fn cache_read_in(cache_dir: &str, archive: i32, file: i32) -> Option<Vec<u8>> {
    if !(0..=4).contains(&archive) || file < 0 {
        return None;
    }
    use std::io::{Read, Seek, SeekFrom};
    let mut idx = std::fs::File::open(format!("{cache_dir}/main_file_cache.idx{archive}")).ok()?;
    let mut dat = std::fs::File::open(format!("{cache_dir}/main_file_cache.dat")).ok()?;
    idx.seek(SeekFrom::Start(file as u64 * 6)).ok()?;
    let mut rec = [0u8; 6];
    idx.read_exact(&mut rec).ok()?;
    let size = ((rec[0] as i32) << 16) + ((rec[1] as i32) << 8) + rec[2] as i32;
    let mut sector = ((rec[3] as i32) << 16) + ((rec[4] as i32) << 8) + rec[5] as i32;
    if size <= 0 || size > 2_000_000 {
        return None;
    }
    let mut out = Vec::with_capacity(size as usize);
    let mut part = 0i32;
    while (out.len() as i32) < size {
        if sector == 0 {
            return None;
        }
        dat.seek(SeekFrom::Start(sector as u64 * 520)).ok()?;
        let mut block = [0u8; 520];
        dat.read_exact(&mut block).ok()?;
        let file_id = ((block[0] as i32) << 8) + block[1] as i32;
        let part_id = ((block[2] as i32) << 8) + block[3] as i32;
        let next = ((block[4] as i32) << 16) + ((block[5] as i32) << 8) + block[6] as i32;
        let archive_id = block[7] as i32;
        if file_id != file || part_id != part || archive_id != archive + 1 {
            return None;
        }
        let take = ((size as usize) - out.len()).min(512);
        out.extend_from_slice(&block[8..8 + take]);
        sector = next;
        part += 1;
    }
    Some(out)
}

/// Cold-cache entry source: the client's update-protocol worker. The `unpack`
/// module drives snapshot preparation through this trait, so the snapshot
/// writer never owns a socket and the worker never owns the snapshot format.
/// Implementations must return only payloads that validate against the
/// versionlist crc/version tables (Java `OnDemand.validate`).
impl crate::unpack::EntrySource for OnDemand {
    fn request_entry(&mut self, archive: i32, file: i32) -> Result<(), String> {
        if self.has_tables && !self.valid_file(archive, file) {
            return Err(format!(
                "archive {archive} file {file}: not a required versionlist entry"
            ));
        }
        self.request(archive, file);
        Ok(())
    }

    fn take_entries(
        &mut self,
        until: Instant,
        out: &mut Vec<crate::unpack::FetchedEntry>,
    ) -> Result<(), String> {
        self.run(false);
        if self.completed.head().is_none() {
            self.wait_worker(until);
        }
        while let Some(mut req) = self.pop_completed_raw() {
            let archive = req.archive;
            // Archive 93 is the worker's remap of a map prefetch, never a
            // requested cold-fill entry.
            if !(0..4).contains(&archive) {
                continue;
            }
            let Some((version, crc)) = self.version_crc(archive, req.file) else {
                return Err(format!(
                    "archive {archive} file {}: no versionlist entry",
                    req.file
                ));
            };
            let Some(data) = req.data.take() else {
                return Err(format!(
                    "archive {archive} file {}: the engine reports the entry absent",
                    req.file
                ));
            };
            if !validate(crc, version, Some(&data)) {
                return Err(format!(
                    "archive {archive} file {}: downloaded payload failed the versionlist \
                     version/CRC check",
                    req.file
                ));
            }
            let body = if data.len() >= 2 {
                &data[..data.len() - 2]
            } else {
                &data
            };
            let mut payload = Vec::new();
            GzDecoder::new(body)
                .read_to_end(&mut payload)
                .map_err(|_| {
                    format!(
                        "archive {archive} file {}: downloaded payload is not a gzip stream",
                        req.file
                    )
                })?;
            out.push(crate::unpack::FetchedEntry {
                archive,
                file: req.file,
                payload,
            });
        }
        Ok(())
    }
}

/// Java `OnDemand.validate`: the 2-byte version trailer must match and the
/// CRC32 of the payload must match the versionlist table.
pub(crate) fn validate(crc: i32, version: i32, src: Option<&[u8]>) -> bool {
    let Some(src) = src else { return false };
    if src.len() < 2 {
        return false;
    }
    let trailer = src.len() - 2;
    let got_version = ((src[trailer] as i32) << 8) + src[trailer + 1] as i32;
    got_version == version && Packet::getcrc(src, 0, trailer) == crc
}

/// `gunzipSync(subarray(0, length - 2))` from TS `loop`. A corrupt stream
/// keeps the raw bytes so the failure surfaces downstream (the spec treats
/// bad ondemand data as a hard load error rather than an empty world).
pub(crate) fn gunzip(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if GzDecoder::new(src).read_to_end(&mut out).is_err() {
        return src.to_vec();
    }
    out
}

/// One g2/g4 table (`model_version`, `map_crc`, ...) from the versionlist.
pub(crate) fn read_table<F: Fn(&mut Packet) -> i32>(
    jag: &JagFile,
    names: &[&str],
    width: usize,
    read: F,
) -> Option<Vec<Vec<i32>>> {
    let mut tables = Vec::with_capacity(names.len());
    for name in names {
        let data = jag.read(name)?;
        let mut buf = Packet::new(data);
        let count = buf.length() / width;
        let mut table = Vec::with_capacity(count);
        for _ in 0..count {
            table.push(read(&mut buf));
        }
        tables.push(table);
    }
    Some(tables)
}

/// One raw index table (`anim_index` as g2s, `midi_index` as g1s).
pub(crate) fn read_raw_table<F: Fn(&mut Packet) -> i32>(
    jag: &JagFile,
    name: &str,
    width: usize,
    read: F,
) -> Vec<i32> {
    match jag.read(name) {
        Some(data) => {
            let mut buf = Packet::new(data);
            let count = buf.length() / width;
            (0..count).map(|_| read(&mut buf)).collect()
        }
        None => Vec::new(),
    }
}
