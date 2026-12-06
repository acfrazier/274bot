//! Archive checksums for a bound cache: the eight login archives' CRCs and,
//! for an offline cache, the `versionlist` hash that names its content.

use super::*;
use crate::cache::{CacheAvailability, CachePreparation};

// Login protocol CRC slots, in the client's archive order.
const JAGS: [&str; 8] = [
    "title",
    "config",
    "interface",
    "media",
    "versionlist",
    "textures",
    "wordenc",
    "sounds",
];

/// The archive checksums of one cache read. `version` is set only for an
/// offline cache, whose `versionlist` names its content.
pub(super) struct ArchiveSums {
    pub(super) version: Option<String>,
    pub(super) crcs: [i32; 9],
}

pub(super) fn read_archives(
    cache_dir: &Path,
    preparation: Option<&CachePreparation>,
    observer: &ProfileProgressObserver,
) -> Result<ArchiveSums, String> {
    let mut version = None;
    let mut crcs = [0; 9];
    let archive_total = JAGS.len() as u64;
    observer.report(ProfileProgress::files(
        ProfileProgressStage::CheckingGameFiles,
        0,
        archive_total,
    ));
    observer.report(ProfileProgress::files(
        ProfileProgressStage::ReadingCacheArchives,
        0,
        archive_total,
    ));
    for (index, name) in JAGS.iter().enumerate() {
        let bytes = std::fs::read(cache_dir.join(name))
            .map_err(|error| archive_error(name, &error, preparation))?;
        if preparation.is_some() && *name == "versionlist" {
            version = Some(client::unpack::version_hash(&bytes));
        }
        crcs[index + 1] = Packet::getcrc(&bytes, 0, bytes.len());
        let completed = index as u64 + 1;
        observer.report(ProfileProgress::files(
            ProfileProgressStage::CheckingGameFiles,
            completed,
            archive_total,
        ));
        observer.report(ProfileProgress::files(
            ProfileProgressStage::ReadingCacheArchives,
            completed,
            archive_total,
        ));
    }
    Ok(ArchiveSums { version, crcs })
}

/// The read error for archive `name`, naming a degraded cache preparation.
fn archive_error(
    name: &str,
    error: &std::io::Error,
    preparation: Option<&CachePreparation>,
) -> String {
    let archive_error = format!("cache {name}: {error}");
    match preparation.map(|prep| &prep.availability) {
        Some(CacheAvailability::Degraded(reason)) => {
            format!("{archive_error}; cache preparation degraded: {reason}")
        }
        _ => archive_error,
    }
}
