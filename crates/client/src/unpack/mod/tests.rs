use super::*;

use crate::io::jagfile::JagFile;

fn write_snapshot_jags(dir: &Path, versionlist: &[u8]) -> Vec<(String, u64)> {
    let mut jags = Vec::new();
    for name in JAGS {
        let bytes: &[u8] = if name == "versionlist" {
            versionlist
        } else {
            b"\0\0\x06\0\0\x06\0\0"
        };
        std::fs::write(dir.join(name), bytes).unwrap();
        jags.push((name.to_string(), bytes.len() as u64));
    }
    jags
}

/// Write every file a complete snapshot must contain for `versionlist`,
/// with `models`/`anims` as the record streams the loader reads.
fn plant_snapshot(out_dir: &Path, versionlist: &[u8], models: &[u8], anims: &[u8]) -> Manifest {
    let version = version_hash(versionlist);
    let dir = out_dir.join(&version);
    std::fs::create_dir_all(&dir).unwrap();
    let jags = write_snapshot_jags(&dir, versionlist);
    std::fs::write(dir.join("models.bin"), models).unwrap();
    std::fs::write(dir.join("anims.bin"), anims).unwrap();
    let manifest = Manifest {
        version,
        dir: dir.to_string_lossy().into_owned(),
        jags,
        source: "test-fixture".to_string(),
        complete: true,
        models: ArchiveStats {
            total: 1,
            unpacked: 1,
            skipped: 0,
            bytes: models.len() as u64,
        },
        anims: ArchiveStats {
            total: 1,
            unpacked: 1,
            skipped: 0,
            bytes: anims.len() as u64,
        },
        midi: ArchiveStats {
            total: 1,
            unpacked: 1,
            skipped: 0,
            bytes: 1,
        },
        maps: ArchiveStats {
            total: 1,
            unpacked: 1,
            skipped: 0,
            bytes: 1,
        },
    };
    std::fs::write(dir.join("midi.bin"), [0u8]).unwrap();
    std::fs::write(dir.join("maps.bin"), [0u8]).unwrap();
    std::fs::write(dir.join("manifest"), manifest_text(&manifest)).unwrap();
    manifest
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("274bot-unpack-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn retained_staging_sweep_removes_only_dead_foreign_staging_directories() {
    let root = tmp("retained-staging-sweep");
    let self_pid = std::process::id();
    let mut foreign_pids = (1..=4).filter(|pid| *pid != self_pid);
    let dead_pid = foreign_pids.next().unwrap();
    let live_pid = foreign_pids.next().unwrap();
    let unknown_pid = foreign_pids.next().unwrap();

    let dead = root.join(format!(".0123456789abcdef.staging-{dead_pid}-0"));
    let current = root.join(format!(".0123456789abcdef.staging-{self_pid}-1"));
    let live = root.join(format!(".0123456789abcdef.staging-{live_pid}-2"));
    let unknown = root.join(format!(".0123456789abcdef.staging-{unknown_pid}-3"));
    let malformed = [
        ".not-a-version.staging-1-0",
        ".0123456789abcdef.staging-0-0",
        ".0123456789abcdef.staging-1-18446744073709551616",
        ".0123456789abcdef.staging-1-0-extra",
        ".0123456789abcdef.not-staging-1-0",
    ]
    .map(|name| root.join(name));
    let non_directory = root.join(format!(".0123456789abcdef.staging-{dead_pid}-1"));
    for path in [&dead, &current, &live, &unknown]
        .into_iter()
        .chain(malformed.iter())
    {
        std::fs::create_dir(path).unwrap();
    }
    std::fs::write(&non_directory, b"not a directory").unwrap();

    sweep_retained_staging(&root, self_pid, |pid| pid != dead_pid);

    assert!(!dead.exists(), "dead foreign staging is swept");
    assert!(
        current.is_dir(),
        "the current process's staging is retained"
    );
    assert!(live.is_dir(), "live-owner staging is retained");
    assert!(unknown.is_dir(), "unknown-owner staging is retained");
    assert!(
        malformed.iter().all(|path| path.is_dir()),
        "malformed and nonstaging paths are untouched"
    );
    assert!(non_directory.is_file(), "matching files are untouched");
    let _ = std::fs::remove_dir_all(&root);
}

/// One gzipped `main_file_cache` record per archive plus the versionlist
/// jag the unpacker reads its archive tables from: version 1 for every
/// entry (required) and the CRC of the stored gzip payload, exactly the
/// pairs `OnDemand.validate` compares.
fn write_cache_entry(
    dir: &Path,
    index: usize,
    entry: &(i32, &str, &[u8]),
    dat: &mut [u8],
    jag_files: &mut Vec<(String, Vec<u8>)>,
) {
    let (archive, name, raw) = *entry;
    let sector = index + 1;
    let mut payload = gzip(raw);
    let crc = Packet::getcrc(&payload, 0, payload.len());
    payload.extend_from_slice(&[0x00, 0x01]);
    let block = sector * 520;
    dat[block..block + 2].copy_from_slice(&0u16.to_be_bytes());
    dat[block + 2..block + 4].copy_from_slice(&0u16.to_be_bytes());
    dat[block + 4..block + 7].copy_from_slice(&[0, 0, 0]);
    dat[block + 7] = (archive + 1) as u8;
    dat[block + 8..block + 8 + payload.len()].copy_from_slice(&payload);
    let size = payload.len() as u32;
    let mut idx = [0u8; 6];
    idx[0] = ((size >> 16) & 0xff) as u8;
    idx[1] = ((size >> 8) & 0xff) as u8;
    idx[2] = (size & 0xff) as u8;
    idx[3] = ((sector as u32 >> 16) & 0xff) as u8;
    idx[4] = ((sector as u32 >> 8) & 0xff) as u8;
    idx[5] = (sector as u32 & 0xff) as u8;
    std::fs::write(dir.join(format!("main_file_cache.idx{archive}")), idx).unwrap();
    jag_files.push((format!("{name}_version"), vec![0x00, 0x01]));
    jag_files.push((format!("{name}_crc"), crc.to_be_bytes().to_vec()));
}

fn synthetic_cache(dir: &Path) -> Vec<u8> {
    let entries: [(i32, &str, &[u8]); 4] = [
        (MODELS, "model", &[0u8; 18]),
        (
            ANIMS,
            "anim",
            &[
                0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        ),
        (MIDI, "midi", &[1u8, 2, 3]),
        (MAPS, "map", &[4u8, 5, 6, 7]),
    ];
    let mut jag_files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut dat = vec![0u8; 520 * (entries.len() + 1)];
    for (index, entry) in entries.iter().enumerate() {
        write_cache_entry(dir, index, entry, &mut dat, &mut jag_files);
    }
    std::fs::write(dir.join("main_file_cache.dat"), dat).unwrap();
    let refs: Vec<(&str, &[u8])> = jag_files
        .iter()
        .map(|(name, data)| (name.as_str(), data.as_slice()))
        .collect();
    let versionlist = jag(&refs);
    std::fs::write(dir.join("versionlist"), &versionlist).unwrap();
    for name in JAGS {
        if name != "versionlist" {
            std::fs::write(dir.join(name), b"\0\0\x06\0\0\x06\0\0").unwrap();
        }
    }
    versionlist
}

fn gzip(raw: &[u8]) -> Vec<u8> {
    use flate2::write::GzEncoder;
    let mut enc = GzEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(raw).unwrap();
    enc.finish().unwrap()
}

/// One `[id][len][raw]` record as a standalone byte stream.
fn record(id: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_record(&mut out, id, data).unwrap();
    out
}

#[test]
fn load_snapshot_once_injects_only_the_first_call() {
    reset_snapshot_inject_for_tests();
    let pid = std::process::id();
    let cache = std::env::temp_dir().join(format!("274bot-once-cache-{pid}"));
    let out = std::env::temp_dir().join(format!("274bot-once-out-{pid}"));
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&cache).unwrap();
    let versionlist = b"once-inject versionlist";
    std::fs::write(cache.join("versionlist"), versionlist).unwrap();
    let mut models = Vec::new();
    encode_record(&mut models, 1, &[0u8; 18]).unwrap();
    // One empty-ish anim record is still a truncated error; write a
    // minimal valid frame stream (same layout as tests/inject.rs).
    let anim_data: [u8; 15] = [
        0x00, 0x01, 0x75, 0x31, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    ];
    let mut anims = Vec::new();
    encode_record(&mut anims, 0, &anim_data).unwrap();
    plant_snapshot(&out, versionlist, &models, &anims);
    crate::dash3d::AnimFrame::init(16);

    let (a, first) = load_snapshot_once(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
    assert!(first);
    assert_eq!(a.models, 1);
    let (b, first) = load_snapshot_once(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
    assert!(!first);
    assert_eq!(a, b);
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn snapshot_state_requires_a_complete_version_bound_snapshot() {
    let cache = tmp("state-cache");
    let out = tmp("state-out");
    let versionlist = synthetic_cache(&cache);
    let version = version_hash(&versionlist);

    assert_eq!(
        snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
        SnapshotState::Missing
    );

    let models = record(1, &[0u8; 18]);
    let anims = record(0, &[0x00, 0x01, 0x75, 0x31]);
    let manifest = plant_snapshot(&out, &versionlist, &models, &anims);
    assert!(matches!(
        snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
        SnapshotState::Ready(_)
    ));

    // An interrupted publication (payload present, marker gone) is never
    // ready, even though the directory is nonempty.
    let dir = out.join(&version);
    std::fs::remove_file(dir.join("manifest")).unwrap();
    let state = snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
    assert!(
        matches!(&state, SnapshotState::Incomplete(reason) if reason.contains("manifest")),
        "missing marker must be incomplete, got {state:?}"
    );

    // A pre-marker (legacy) manifest is not complete either.
    let mut legacy = manifest.clone();
    legacy.complete = false;
    std::fs::write(dir.join("manifest"), manifest_text(&legacy)).unwrap();
    let state = snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
    assert!(
        matches!(&state, SnapshotState::Incomplete(reason) if reason.contains("completion marker")),
        "legacy manifest must be incomplete, got {state:?}"
    );

    std::fs::write(dir.join("manifest"), manifest_text(&manifest)).unwrap();
    std::fs::write(dir.join("models.bin"), &models[..models.len() - 1]).unwrap();
    let state = snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
    assert!(
        matches!(&state, SnapshotState::Incomplete(reason) if reason.contains("models.bin")),
        "a truncated archive must be incomplete, got {state:?}"
    );
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn unpack_cache_publishes_completely_then_reuses_without_rewriting() {
    let cache = tmp("publish-cache");
    let out = tmp("publish-out");
    synthetic_cache(&cache);

    let first = unpack_cache(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
    assert!(first.complete);
    assert_eq!(first.models.unpacked, 1);
    assert_eq!(first.models.bytes, 26); // [id u32][len u32][18 bytes]
    assert_eq!(first.source, "local-store");
    assert!(matches!(
        snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
        SnapshotState::Ready(_)
    ));
    let models = Path::new(&first.dir).join("models.bin");
    let published = std::fs::metadata(&models).unwrap().modified().unwrap();

    // Warm: an already verified snapshot is returned as-is, not rewritten.
    let second = unpack_cache(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap();
    assert_eq!(first, second);
    assert_eq!(
        std::fs::metadata(&models).unwrap().modified().unwrap(),
        published,
        "a complete snapshot must not be rewritten"
    );
    assert!(
        !std::fs::read_dir(&out)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".staging-")),
        "staging directories must be cleaned up"
    );
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn prepare_snapshot_repairs_an_interrupted_snapshot_and_shares_one_attempt() {
    reset_preparation_for_tests();
    let cache = tmp("prepare-cache");
    let out = tmp("prepare-out");
    let versionlist = synthetic_cache(&cache);
    let version = version_hash(&versionlist);

    // A published snapshot whose completion marker was lost (interrupted
    // publish) must be repaired, not accepted.
    let models = record(1, &[0u8; 18]);
    let anims = record(0, &[0x00, 0x01, 0x75, 0x31]);
    plant_snapshot(&out, &versionlist, &models, &anims);
    std::fs::remove_file(out.join(&version).join("manifest")).unwrap();

    let prepared = prepare_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), None, None);
    match &*prepared {
        SnapshotPreparation::Ready {
            version: prepared_version,
            published,
            models: unpacked_models,
            ..
        } => {
            assert_eq!(prepared_version, &version);
            assert!(published, "an interrupted snapshot must be republished");
            assert_eq!(*unpacked_models, 1);
        }
        other => panic!("expected a repaired snapshot, got {other:?}"),
    }
    assert!(matches!(
        snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
        SnapshotState::Ready(_)
    ));

    // Concurrent callers share one attempt: every thread observes the same
    // outcome, and only the first reports having published it. All eight
    // start before the first join, so their preparations overlap.
    let mut threads = Vec::with_capacity(8);
    for _ in 0..8 {
        let cache = cache.clone();
        let out = out.clone();
        threads.push(std::thread::spawn(move || {
            prepare_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), None, None)
        }));
    }
    let outcomes: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let first = outcomes[0].clone();
    assert!(
        outcomes.iter().all(|outcome| Arc::ptr_eq(outcome, &first)),
        "concurrent preparations must share one attempt"
    );
    match &*first {
        SnapshotPreparation::Ready { published, .. } => {
            assert!(published, "the shared attempt is the repair that ran");
        }
        other => panic!("expected Ready, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn failed_preparation_is_shared_but_not_reused() {
    reset_preparation_for_tests();
    let cache = tmp("failed-cache");
    let out = tmp("failed-out");
    let versionlist = synthetic_cache(&cache);
    // Remove the local file store: nothing can be unpacked from here, and
    // no HTTP fetch can supply it.
    std::fs::remove_file(cache.join("main_file_cache.dat")).unwrap();

    let prepared = prepare_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), None, None);
    match &*prepared {
        SnapshotPreparation::Unavailable { reason } => {
            assert!(
                reason.contains("main_file_cache.dat"),
                "the reason must name the missing store, got {reason}"
            );
        }
        other => panic!("unpacking without a file store must be unavailable, got {other:?}"),
    }
    assert!(
        !out.join(version_hash(&versionlist)).exists(),
        "a failed preparation must not publish anything"
    );

    // A later request retries instead of inheriting the stale failure.
    synthetic_cache(&cache);
    let retried = prepare_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), None, None);
    assert!(
        retried.is_ready(),
        "a repaired cache must prepare on a later request: {retried:?}"
    );
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&out);
}

/// The real local caches must satisfy the same rule the writer enforces:
/// every entry with a nonzero versionlist version is present in the store
/// and validates against its CRC/version pairing, while version-0 entries
/// are the only ones skipped. This is the no-mirror check on real data:
/// it fails the moment a store and its versionlist disagree.
#[test]
fn real_store_required_entries_validate() {
    for (label, cache) in [
        (
            "274",
            std::env::var("HOME")
                .ok()
                .map(|h| format!("{h}/experiments/Server/engine/data/pack/client")),
        ),
        (
            "289",
            std::env::var("HOME")
                .ok()
                .map(|h| format!("{h}/experiments/lostcity-289/engine/data/pack/client")),
        ),
    ] {
        let Some(cache) = cache else { continue };
        let Ok(versionlist) = std::fs::read(format!("{cache}/versionlist")) else {
            continue;
        };
        let jag = JagFile::new(versionlist);
        for (table, crc_table, idx) in [
            ("model_version", "model_crc", MODELS),
            ("anim_version", "anim_crc", ANIMS),
            ("midi_version", "midi_crc", MIDI),
            ("map_version", "map_crc", MAPS),
        ] {
            let versions_raw = jag.read(table).unwrap_or_default();
            let crcs_raw = jag.read(crc_table).unwrap_or_default();
            let total = versions_raw.len() / 2;
            let store = match file_store_dir(&cache) {
                Some(store) => store,
                None => continue,
            };
            let mut idx_file = File::open(format!("{store}/main_file_cache.idx{idx}")).unwrap();
            let idx_entries = (idx_file.metadata().unwrap().len() / 6) as i32;
            let (mut zero, mut nonzero, mut missing_idx, mut zero_size, mut read_fail) =
                (0, 0, 0, 0, 0);
            let mut bad_validate = 0;
            let mut bad_examples: Vec<(i32, i32, i32, usize)> = Vec::new();
            for file in 0..total as i32 {
                let version = ((versions_raw[file as usize * 2] as i32) << 8)
                    | versions_raw[file as usize * 2 + 1] as i32;
                let crc = if (file as usize) * 4 + 4 <= crcs_raw.len() {
                    i32::from_be_bytes([
                        crcs_raw[file as usize * 4],
                        crcs_raw[file as usize * 4 + 1],
                        crcs_raw[file as usize * 4 + 2],
                        crcs_raw[file as usize * 4 + 3],
                    ])
                } else {
                    0
                };
                if version == 0 {
                    zero += 1;
                    continue;
                }
                nonzero += 1;
                if file >= idx_entries {
                    missing_idx += 1;
                    continue;
                }
                let size = idx_size(&mut idx_file, file).unwrap();
                if size <= 0 {
                    zero_size += 1;
                    continue;
                }
                let Some(data) = cache_read(&cache, idx, file) else {
                    read_fail += 1;
                    continue;
                };
                if !crate::io::ondemand::validate(crc, version, Some(&data)) {
                    bad_validate += 1;
                    if bad_examples.len() < 3 {
                        bad_examples.push((file, version, crc, data.len()));
                    }
                }
            }
            assert_eq!(
                (missing_idx, zero_size, read_fail, bad_validate),
                (0, 0, 0, 0),
                "{label} {table}: required entries must all be present and validate \
                     (zero={zero} nonzero={nonzero} examples={bad_examples:?})"
            );
            assert_eq!(
                zero + nonzero,
                total,
                "{label} {table}: every versionlist entry is either absent (version 0) or required"
            );
        }
    }
}

/// A fake update-server entry source: serves payloads per
/// `(on-demand archive, file)` and can report entries the engine rejects.
struct FakeSource {
    payloads: HashMap<(i32, i32), Vec<u8>>,
    absent: Vec<(i32, i32)>,
    requested: Vec<(i32, i32)>,
    calls: usize,
}

impl EntrySource for FakeSource {
    fn request_entry(&mut self, archive: i32, file: i32) -> Result<(), String> {
        self.requested.push((archive, file));
        Ok(())
    }

    fn take_entries(
        &mut self,
        _until: std::time::Instant,
        out: &mut Vec<FetchedEntry>,
    ) -> Result<(), String> {
        self.calls += 1;
        for (archive, file) in self.requested.drain(..) {
            if self.absent.contains(&(archive, file)) {
                return Err(format!(
                    "archive {archive} file {file}: the engine reports the entry absent"
                ));
            }
            let payload = self
                .payloads
                .get(&(archive, file))
                .cloned()
                .ok_or_else(|| {
                    format!("archive {archive} file {file}: the engine returned no payload")
                })?;
            out.push(FetchedEntry {
                archive,
                file,
                payload,
            });
        }
        Ok(())
    }
}

fn cold_fill_source() -> FakeSource {
    let mut source = FakeSource {
        payloads: HashMap::new(),
        absent: Vec::new(),
        requested: Vec::new(),
        calls: 0,
    };
    source.payloads.insert((0, 0), vec![0u8; 18]);
    source.payloads.insert(
        (1, 0),
        vec![
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
    );
    source.payloads.insert((2, 0), vec![1, 2, 3]);
    source.payloads.insert((3, 0), vec![4, 5, 6, 7]);
    source
}

#[test]
fn cold_fill_uses_the_update_server_source_and_requires_every_entry() {
    let cache = tmp("cold-fill-cache");
    let out = tmp("cold-fill-out");
    synthetic_cache(&cache);
    // No local file store at all: the only source left is the update
    // server, which is exactly the genuinely cold case.
    for idx in 1..=4 {
        let _ = std::fs::remove_file(cache.join(format!("main_file_cache.idx{idx}")));
    }
    std::fs::remove_file(cache.join("main_file_cache.dat")).unwrap();

    let mut source = cold_fill_source();
    let manifest =
        fetch_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), &mut source).unwrap();
    assert_eq!(manifest.source, "update-server");
    assert!(manifest.complete);
    assert_eq!(manifest.models.unpacked, 1);
    assert_eq!(manifest.anims.unpacked, 1);
    assert!(source.calls >= 1, "the fill must go through the source");
    assert!(matches!(
        snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
        SnapshotState::Ready(_)
    ));

    // A required entry the engine cannot produce fails the fill and
    // publishes nothing, even after the earlier archives were staged.
    let out = tmp("cold-fill-failed-out");
    let mut source = cold_fill_source();
    source.absent.push((3, 0));
    let err =
        fetch_snapshot(cache.to_str().unwrap(), out.to_str().unwrap(), &mut source).unwrap_err();
    assert!(
        err.to_string().contains("absent"),
        "an absent required entry must fail the fill, got: {err}"
    );
    assert!(
        matches!(
            snapshot_state(cache.to_str().unwrap(), out.to_str().unwrap()).unwrap(),
            SnapshotState::Missing
        ),
        "a failed cold fill must not leave a snapshot behind"
    );
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn record_round_trip() {
    let mut buf = Vec::new();
    let payload = b"gunzipped model bytes";
    encode_record(&mut buf, 7, payload).unwrap();
    encode_record(&mut buf, 42, b"").unwrap();

    let mut pos = 0;
    let (id0, data0) = decode_record(&buf, &mut pos).unwrap();
    assert_eq!(id0, 7);
    assert_eq!(data0, payload);

    let (id1, data1) = decode_record(&buf, &mut pos).unwrap();
    assert_eq!(id1, 42);
    assert!(data1.is_empty());
    assert_eq!(pos, buf.len());
}

#[test]
fn decode_rejects_truncated_header() {
    let mut pos = 0;
    assert!(decode_record(&[1, 2, 3], &mut pos).is_none());
}

#[test]
fn decode_rejects_truncated_body() {
    let mut buf = Vec::new();
    encode_record(&mut buf, 1, b"abcdef").unwrap();
    // Header (8 bytes) declares 6 bytes, but the slice ends after 9.
    let mut pos = 0;
    assert!(decode_record(&buf[..9], &mut pos).is_none());
}

#[test]
fn manifest_text_round_trips() {
    let cache = tmp("manifest-cache");
    let out = tmp("manifest-out");
    let versionlist = synthetic_cache(&cache);
    let models = record(1, &[0u8; 18]);
    let anims = record(0, &[0x00, 0x01, 0x75, 0x31]);
    let manifest = plant_snapshot(&out, &versionlist, &models, &anims);
    let parsed = manifest_from_text(&manifest_text(&manifest)).unwrap();
    assert_eq!(parsed, manifest);
    assert!(manifest_from_text("version=x\n").is_none());
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn empty_record_stream_is_an_error() {
    let path = std::env::temp_dir().join(format!("274bot-empty-records-{}", std::process::id()));
    std::fs::write(&path, b"").unwrap();
    let err = load_records(&path, |_, _| {}).unwrap_err();
    assert!(err.to_string().contains("empty"), "got: {err}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn version_hash_is_stable_and_short() {
    assert_ne!(version_hash(b"same"), version_hash(b"diff"));
    assert_eq!(version_hash(b"x").len(), 16);
}

#[test]
fn gunzip_rejects_truncated_stream() {
    // Valid gzip magic but a truncated header/stream must not decode.
    let bytes = [0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00];
    assert!(gunzip(&bytes).is_none());
}

#[test]
fn corrupt_gzip_payload_is_an_error() {
    let version = [0x00u8, 0x01];
    let crc = [0x00u8, 0x00, 0x00, 0x00];
    let versionlist = JagFile::new(jag(&[
        ("model_version", &version[..]),
        ("model_crc", &crc[..]),
    ]));

    let tmp = std::env::temp_dir().join(format!("274bot-unpack-corrupt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // idx1: one entry, size=10, sector=1.
    std::fs::write(tmp.join("main_file_cache.idx1"), [0, 0, 10, 0, 0, 1]).unwrap();

    // dat: one 520-byte block at sector 1 (block offset 520).
    let mut dat = vec![0u8; 520 * 2];
    let b = 520;
    dat[b + 7] = 2; // archive_id = idx + 1
    dat[b + 8..b + 16].copy_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00]);
    dat[b + 16] = 0x00; // 2-byte version trailer
    dat[b + 17] = 0x01;
    std::fs::write(tmp.join("main_file_cache.dat"), dat).unwrap();

    let tables = ArchiveTables::read(&versionlist, "model_version", "model_crc").unwrap();
    let mut source = StorePayload::open(tmp.to_str().unwrap(), MODELS, &tables).unwrap();
    let err = unpack_archive(&tmp, &tables, MODELS, "models.bin", &mut source).unwrap_err();
    assert!(
        err.to_string().contains("gzip") || err.to_string().contains("version/CRC check"),
        "a payload whose trailer/CRC do not match must be a hard error, got: {err}"
    );
}

/// A required (`version != 0`) entry the store cannot produce is an error,
/// while `version == 0` entries are counted as intentionally absent. This
/// is the gate that separates "engine never had it" from "preparation is
/// incomplete".
#[test]
fn required_entries_must_be_present_and_validate() {
    let cache = tmp("required-cache");
    let out = tmp("required-out");
    let versionlist = synthetic_cache(&cache);
    let jagfile = JagFile::new(versionlist);

    // One required model entry, present and valid: unpacks.
    let tables = ArchiveTables::read(&jagfile, "model_version", "model_crc").unwrap();
    assert_eq!(tables.total(), 1);
    assert_eq!(tables.required().count(), 1);
    let mut source = StorePayload::open(cache.to_str().unwrap(), MODELS, &tables).unwrap();
    let stats = unpack_archive(&out, &tables, MODELS, "models.bin", &mut source).unwrap();
    assert_eq!(stats.unpacked, 1);
    assert_eq!(stats.skipped, 0);

    // A version-0 entry is intentionally absent, not an error.
    let absent_version = [0x00u8, 0x00];
    let absent_crc = [0x00u8, 0x00, 0x00, 0x00];
    let absent = JagFile::new(jag(&[
        ("model_version", &absent_version[..]),
        ("model_crc", &absent_crc[..]),
    ]));
    let tables = ArchiveTables::read(&absent, "model_version", "model_crc").unwrap();
    assert_eq!(tables.required().count(), 0);
    let mut source = StorePayload::open(cache.to_str().unwrap(), MODELS, &tables).unwrap();
    let stats = unpack_archive(&out, &tables, MODELS, "models.bin", &mut source).unwrap();
    assert_eq!(stats.unpacked, 0);
    assert_eq!(stats.skipped, 1);

    // The same required entry with no store record is a hard error.
    std::fs::write(cache.join("main_file_cache.idx1"), [0, 0, 0, 0, 0, 0]).unwrap();
    let tables = ArchiveTables::read(&jagfile, "model_version", "model_crc").unwrap();
    let mut source = StorePayload::open(cache.to_str().unwrap(), MODELS, &tables).unwrap();
    let err = unpack_archive(&out, &tables, MODELS, "models.bin", &mut source).unwrap_err();
    assert!(
        err.to_string().contains("store entry is empty"),
        "a required entry with no store record must fail, got: {err}"
    );

    // And a required entry whose payload does not validate is an error.
    synthetic_cache(&cache);
    let mut dat = std::fs::read(cache.join("main_file_cache.dat")).unwrap();
    dat[520 + 8] ^= 0xff; // corrupt the gzip payload, leaving the trailer
    std::fs::write(cache.join("main_file_cache.dat"), dat).unwrap();
    let tables = ArchiveTables::read(&jagfile, "model_version", "model_crc").unwrap();
    let mut source = StorePayload::open(cache.to_str().unwrap(), MODELS, &tables).unwrap();
    let err = unpack_archive(&out, &tables, MODELS, "models.bin", &mut source).unwrap_err();
    assert!(
        err.to_string().contains("version/CRC check"),
        "a required entry that does not validate must fail, got: {err}"
    );
    let _ = std::fs::remove_dir_all(&cache);
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn stage_jags_falls_back_to_raw_wordenc_and_idx0_slot_7() {
    let root =
        std::env::temp_dir().join(format!("client-stage-jags-wordenc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let cache = root.join("data/pack/client");
    let raw = root.join("data/raw");
    let staging = root.join("staging");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    for name in [
        "title",
        "config",
        "interface",
        "media",
        "versionlist",
        "textures",
        "sounds",
    ] {
        std::fs::write(cache.join(name), jag(&[(name, b"ok")])).unwrap();
    }
    let raw_wordenc = jag(&[("badenc.txt", b"from-raw")]);
    std::fs::write(raw.join("wordenc"), &raw_wordenc).unwrap();
    let staged = stage_jags(cache.to_str().unwrap(), &staging).unwrap();
    assert_eq!(staged.len(), JAGS.len());
    assert_eq!(std::fs::read(staging.join("wordenc")).unwrap(), raw_wordenc);

    // Remove data/raw/wordenc and populate main_file_cache.idx0 slot 7.
    std::fs::remove_file(raw.join("wordenc")).unwrap();
    std::fs::remove_file(staging.join("wordenc")).unwrap();
    let idx0_wordenc = jag(&[("badenc.txt", b"from-idx0")]);
    let mut dat = vec![0u8; 520];
    let mut sector = vec![0u8; 520];
    sector[0] = 0;
    sector[1] = 7;
    sector[2] = 0;
    sector[3] = 0;
    sector[4] = 0;
    sector[5] = 0;
    sector[6] = 0;
    sector[7] = 1; // archive id = 0 + 1
    sector[8..8 + idx0_wordenc.len()].copy_from_slice(&idx0_wordenc);
    dat.extend_from_slice(&sector);
    std::fs::write(cache.join("main_file_cache.dat"), &dat).unwrap();
    let mut idx0 = vec![0u8; 8 * 6];
    let off = 7 * 6;
    let len = idx0_wordenc.len();
    idx0[off] = ((len >> 16) & 0xff) as u8;
    idx0[off + 1] = ((len >> 8) & 0xff) as u8;
    idx0[off + 2] = (len & 0xff) as u8;
    idx0[off + 3] = 0;
    idx0[off + 4] = 0;
    idx0[off + 5] = 1; // first sector = 1
    std::fs::write(cache.join("main_file_cache.idx0"), &idx0).unwrap();

    let staged2 = stage_jags(cache.to_str().unwrap(), &staging).unwrap();
    assert_eq!(staged2.len(), JAGS.len());
    assert_eq!(
        std::fs::read(staging.join("wordenc")).unwrap(),
        idx0_wordenc
    );
    let _ = std::fs::remove_dir_all(&root);
}

fn jag(files: &[(&str, &[u8])]) -> Vec<u8> {
    let packed: Vec<Vec<u8>> = files.iter().map(|(_, d)| bz2(d)).collect();
    let data_len: usize = packed.iter().map(|d| d.len()).sum();
    let total = (8 + 10 * files.len() + data_len) as i32;
    let mut out = Vec::new();
    g3(&mut out, total);
    g3(&mut out, total);
    out.push((files.len() >> 8) as u8);
    out.push(files.len() as u8);
    for ((name, data), packed_data) in files.iter().zip(packed.iter()) {
        out.extend_from_slice(&JagFile::gen_hash(name).to_be_bytes());
        g3(&mut out, data.len() as i32);
        g3(&mut out, packed_data.len() as i32);
    }
    for d in &packed {
        out.extend_from_slice(d);
    }
    out
}

fn bz2(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    enc.write_all(data).unwrap();
    let out = enc.finish().unwrap();
    assert!(out.starts_with(b"BZh"));
    out[4..].to_vec()
}

fn g3(out: &mut Vec<u8>, value: i32) {
    out.push((value >> 16) as u8);
    out.push((value >> 8) as u8);
    out.push(value as u8);
}
