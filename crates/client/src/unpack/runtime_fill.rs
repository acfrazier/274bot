use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use sha2::{Digest, Sha256};

use super::super::fill::{FillProgress, SnapshotStart};
use super::super::http::HttpFetch;
use super::super::{
    accept_jag_download, checked_snapshot_state, download_jag, file_store_dir, jag_fetch_error,
    prepare_jag_dest, retain_completed_snapshot, reuse_jag, start_jag_download,
    unpack_cache_from_store, version_hash, PreparationLock, SnapshotState, UnpackError, JAGS,
    PREPARE_FETCHED,
};
use super::*;
use crate::client::client::AssetFetchError;
use crate::client::http_reply::BodyProof;
use crate::client::Client;
use crate::content_identity::compute_decoded_content_identity;
use crate::io::OnDemandBinding;

fn crc_error(kind: AssetFetchError) -> RuntimeCacheError {
    RuntimeCacheError::Asset {
        kind,
        message: format!("update server /crc: {}", kind.message()),
    }
}

fn lookup_error(host: &str) -> impl Fn(io::Error) -> RuntimeCacheError {
    let host = host.to_string();
    move |_| RuntimeCacheError::Lookup {
        host: host.clone(),
        message: crc_error(AssetFetchError::Connection).to_string(),
    }
}

fn addresses_at_port(addrs: &[SocketAddr], port: u16) -> Vec<SocketAddr> {
    let mut remapped = Vec::with_capacity(addrs.len());
    for addr in addrs {
        let mut addr = *addr;
        addr.set_port(port);
        remapped.push(addr);
    }
    remapped
}

impl RuntimeCacheFill {
    /// Capture the request. No I/O happens until the first [`Self::step`].
    pub fn begin(request: &RuntimeCacheRequest<'_>) -> Self {
        Self {
            request: OwnedRuntimeCacheRequest {
                revision: request.revision,
                transport: request.transport,
                jag_source: request.jag_source.to_path_buf(),
                snapshot_root: request.snapshot_root.to_path_buf(),
                asset_host: request.asset_host.to_string(),
                asset_port: request.asset_port,
                game_host: request.game_host.to_string(),
                game_port: request.game_port,
            },
            lookups: Lookups::default(),
            slow_lookups: None,
            stage: Stage::Negotiate(None),
        }
    }

    /// Give each name lookup step that ends after its deadline to
    /// `observer` ([`SlowLookup`]). Without an observer the fill reports
    /// nothing.
    pub fn observe_slow_lookups(&mut self, observer: fn(&SlowLookup<'_>)) {
        self.slow_lookups = Some(observer);
    }

    /// Do the next bounded unit of preparation. Waits for the update server,
    /// the locks or update-server entries end at `until`; `None` waits as
    /// the one-call preparation does. After an error the fill holds nothing
    /// and every later step fails.
    pub fn step(&mut self, until: Option<Instant>) -> Result<RuntimeCacheStep, RuntimeCacheError> {
        let stage = std::mem::replace(&mut self.stage, Stage::Done);
        let (next, outcome) = self.advance(stage, until)?;
        self.stage = next;
        Ok(outcome)
    }

    fn advance_negotiate(
        &mut self,
        fetch: Option<Box<HttpFetch>>,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let waiting = RuntimeCacheStep::Continue {
            written: 0,
            total: None,
        };
        let lookup_error = lookup_error(&self.request.asset_host);
        let checksums = match until {
            None => {
                // The one-call fill also looks the asset host up in
                // its own step, once, so that a failed name reaches
                // the caller (`RuntimeCacheError::failed_lookup`)
                // and the caller's world fallback skips each world
                // with that name.
                let Some(addrs) = looked_up(
                    &mut self.lookups.asset,
                    None,
                    "asset host",
                    &self.request.asset_host,
                    self.request.asset_port,
                    None,
                )
                .map_err(lookup_error)?
                else {
                    return Ok((Stage::Negotiate(None), waiting));
                };
                Client::get_jag_checksums_at(
                    self.request.transport,
                    &self.request.asset_host,
                    addrs,
                )
                .map_err(crc_error)?
            }
            Some(until) => {
                return self.advance_negotiate_stepped(fetch, until, waiting, lookup_error);
            }
        };
        self.finish_negotiation(checksums, waiting)
    }

    fn finish_negotiation(
        &self,
        checksums: [i32; 9],
        waiting: RuntimeCacheStep,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        // Negotiate before locking: different revision/transfer
        // negotiations do not serialize. The lock inode is stable and
        // explicitly unlocked on release.
        let revision_root = self
            .request
            .snapshot_root
            .join(format!("revision-{}", self.request.revision.as_i32()));
        std::fs::create_dir_all(&revision_root).map_err(|e| e.to_string())?;
        let negotiation_key = negotiation_key(&checksums);
        Ok((
            Stage::Lock(
                Negotiation {
                    checksums,
                    revision_root,
                    negotiation_key,
                },
                None,
            ),
            waiting,
        ))
    }

    fn advance_lock(
        &mut self,
        negotiation: Negotiation,
        lock: Option<PreparationLock>,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let waiting = RuntimeCacheStep::Continue {
            written: 0,
            total: None,
        };
        let lock = match lock {
            Some(lock) => lock,
            None => {
                let lock_path = negotiation
                    .revision_root
                    .join(format!(".{}.lock", negotiation.negotiation_key));
                match until {
                    None => PreparationLock::acquire(&lock_path)?,
                    Some(until) => {
                        match PreparationLock::acquire_until(&lock_path, until)? {
                            Some(lock) => lock,
                            // Another process is preparing the same namespace.
                            None => return Ok((Stage::Lock(negotiation, None), waiting)),
                        }
                    }
                }
            }
        };
        let Some(lease) = register_retention_owner(
            &negotiation.revision_root,
            &negotiation.negotiation_key,
            until,
        )?
        else {
            // Another preparation is registering or pruning.
            return Ok((Stage::Lock(negotiation, Some(lock)), waiting));
        };
        let held = self.lock_acquired(negotiation, lock, lease)?;
        Ok((Stage::Jag(held, 0, None), waiting))
    }

    fn advance_jag(
        &mut self,
        mut held: Box<Held>,
        slot: usize,
        fetch: Option<Box<HttpFetch>>,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let request = &self.request;
        let waiting = RuntimeCacheStep::Continue {
            written: 0,
            total: None,
        };
        let in_place = fetch.is_none() && {
            let sources: Vec<&Path> = held.jag_sources.iter().map(PathBuf::as_path).collect();
            reuse_jag(&sources, &held.jag_dir, slot, &mut held.refresh)?
        };
        if !in_place {
            match until {
                // Limit: this blocking download looks up the asset
                // host again and does not keep the `/crc` addresses.
                // If that lookup fails, the error does not name the
                // host (`failed_lookup()` is `None`). A world fallback
                // can then look up the name again for the next world
                // that shares it: one more resolver wait per world.
                None => download_jag(&held.jag_dir, request.endpoint(), slot, &mut held.refresh)?,
                Some(until) => {
                    let mut fetch = match fetch {
                        Some(fetch) => fetch,
                        None => {
                            // Looked up in the `/crc` step.
                            let addrs = looked_up(
                                &mut self.lookups.asset,
                                self.slow_lookups,
                                "asset host",
                                &request.asset_host,
                                request.asset_port,
                                Some(until),
                            )
                            .map_err(|_| jag_fetch_error(slot, AssetFetchError::Connection))?;
                            let Some(addrs) = addrs else {
                                return Ok((Stage::Jag(held, slot, None), waiting));
                            };
                            Box::new(start_jag_download(
                                request.endpoint(),
                                addrs,
                                slot,
                                &held.refresh,
                            )?)
                        }
                    };
                    let body = fetch
                        .poll(until)
                        .map_err(|kind| jag_fetch_error(slot, kind))?;
                    let Some(body) = body else {
                        return Ok((Stage::Jag(held, slot, Some(fetch)), waiting));
                    };
                    accept_jag_download(&held.jag_dir, slot, &mut held.refresh, body)?;
                }
            }
        }
        if slot + 1 < JAGS.len() {
            return Ok((Stage::Jag(held, slot + 1, None), waiting));
        }
        PREPARE_FETCHED.fetch_add(held.refresh.fetched.len() as u64, Ordering::Relaxed);
        Ok((Stage::Snapshot(held), waiting))
    }

    fn advance_snapshot(
        &mut self,
        mut held: Box<Held>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let waiting = RuntimeCacheStep::Continue {
            written: 0,
            total: None,
        };
        let transfer_sha256 = hashes(&held.jag_dir, &JAGS)?;
        let versionlist =
            std::fs::read(held.jag_dir.join("versionlist")).map_err(|e| e.to_string())?;
        let version = version_hash(&versionlist);
        let snapshot_dir = held.owned.path.join(&version);
        let transfer_key = format!("{:x}", Sha256::digest(&versionlist));
        let retained_root = held.negotiation_root.join(&transfer_key);
        let retained = retained_root.join(&version);
        held.cache()?;
        held.root()?;
        let ready = checked_snapshot_state(&retained_root, &version, &versionlist);
        held.files = Some(SnapshotFiles {
            transfer_sha256,
            versionlist,
            version,
            snapshot_dir,
            retained_root,
            retained,
            source: String::new(),
            needs_retention: true,
        });
        let SnapshotState::Ready(manifest) = ready else {
            return Ok((Stage::LocalStore(held), waiting));
        };
        // Recheck after locking, then publish private copies through
        // the same verified staged path. Replacement of retained files
        // cannot mutate an active prepared profile, even after this
        // lock has been released.
        let files = held.files();
        retain_completed_snapshot(&files.retained, &held.owned.path, &files.versionlist)?;
        let files = held.files_mut();
        files.source = manifest.source;
        files.needs_retention = false;
        Ok((Stage::Identity(held), waiting))
    }

    fn advance_local_store(
        &mut self,
        mut held: Box<Held>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let request = &self.request;
        let waiting = RuntimeCacheStep::Continue {
            written: 0,
            total: None,
        };
        // Legacy JagFile parsing can panic. Convert that boundary to a
        // useful preparation error rather than crashing the worker.
        let versionlist = held.files().versionlist.clone();
        let jag = std::panic::catch_unwind(|| JagFile::new(versionlist))
            .map_err(|_| "invalid runtime versionlist".to_string())?;
        let (cache, root) = (held.cache()?.to_string(), held.root()?.to_string());
        let store = request.jag_source.to_string_lossy().into_owned();
        let local = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            unpack_cache_from_store(&cache, &root, &store)
        }));
        let local_error = match local {
            Ok(Ok(manifest)) => {
                held.files_mut().source = manifest.source;
                return Ok((Stage::Identity(held), waiting));
            }
            Ok(Err(e)) => e.to_string(),
            Err(_) => "malformed local snapshot input".into(),
        };
        held.local_error = local_error;
        Ok((Stage::Worker(held, Box::new(jag)), waiting))
    }

    fn advance_worker(
        &mut self,
        mut held: Box<Held>,
        jag: Box<JagFile>,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let waiting = RuntimeCacheStep::Continue {
            written: 0,
            total: None,
        };
        self.share_asset_lookup_for_game();
        let game_host = self.request.game_host.clone();
        let game_port = self.request.game_port;
        let addrs = looked_up(
            &mut self.lookups.game,
            self.slow_lookups,
            "game host",
            &game_host,
            game_port,
            until,
        )
        .map_err(|error| RuntimeCacheError::Lookup {
            host: game_host.clone(),
            message: format!(
                "local store: {}; update-server fill: update server {}: \
                 name lookup failed: {error}",
                held.local_error, game_host
            ),
        })?;
        let Some(addrs) = addrs else {
            return Ok((Stage::Worker(held, jag), waiting));
        };
        let (cache, root) = (held.cache()?.to_string(), held.root()?.to_string());
        let store = self.request.jag_source.to_string_lossy().into_owned();
        let transfer_id = format!("{:x}", Sha256::digest(&held.files().versionlist));
        let worker = OnDemand::new_cold_fill(
            &jag,
            OnDemandBinding {
                transport: self.request.transport,
                revision: self.request.revision,
                host: &game_host,
                port: game_port,
                cache_dir: &cache,
                content_id: &transfer_id,
                file_store_dir: file_store_dir(&store).as_deref(),
            },
            addrs,
        )
        .map_err(RuntimeCacheError::Other)?;
        held.worker = Some(worker);
        match NetworkSnapshot::begin(&cache, &root).map_err(|e| held.fill_error(e))? {
            SnapshotStart::Ready(manifest) => {
                held.stop_worker();
                held.files_mut().source = manifest.source;
                Ok((Stage::Identity(held), waiting))
            }
            SnapshotStart::Fill(snapshot) => {
                let total = snapshot.total();
                held.snapshot = Some(*snapshot);
                Ok((
                    Stage::Network(held),
                    RuntimeCacheStep::Continue {
                        written: 0,
                        total: Some(total),
                    },
                ))
            }
        }
    }

    fn advance_negotiate_stepped(
        &mut self,
        fetch: Option<Box<HttpFetch>>,
        until: Instant,
        waiting: RuntimeCacheStep,
        lookup_error: impl Fn(io::Error) -> RuntimeCacheError,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let request = &self.request;
        let mut fetch = match fetch {
            Some(fetch) => fetch,
            None => {
                let addrs = looked_up(
                    &mut self.lookups.asset,
                    self.slow_lookups,
                    "asset host",
                    &request.asset_host,
                    request.asset_port,
                    Some(until),
                )
                .map_err(lookup_error)?;
                let Some(addrs) = addrs else {
                    return Ok((Stage::Negotiate(None), waiting));
                };
                Box::new(
                    HttpFetch::start(
                        request.transport,
                        &request.asset_host,
                        addrs,
                        "/crc",
                        BodyProof::Checksums,
                    )
                    .map_err(crc_error)?,
                )
            }
        };
        let Some(body) = fetch.poll(until).map_err(crc_error)? else {
            return Ok((Stage::Negotiate(Some(fetch)), waiting));
        };
        let checksums =
            Client::parse_jag_checksums(&body).map_err(|_| crc_error(AssetFetchError::Checksum))?;
        self.finish_negotiation(checksums, waiting)
    }

    fn share_asset_lookup_for_game(&mut self) {
        let request = &self.request;
        if self.lookups.game.is_some() || request.game_host != request.asset_host {
            return;
        }
        let game = self
            .lookups
            .asset
            .as_deref()
            .map(|addrs| addresses_at_port(addrs, request.game_port));
        self.lookups.game = game;
    }

    fn advance_network(
        &mut self,
        mut held: Box<Held>,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let Held {
            worker, snapshot, ..
        } = &mut *held;
        let (Some(worker), Some(snapshot)) = (worker.as_mut(), snapshot.as_mut()) else {
            unreachable!("the network stage owns its worker and snapshot");
        };
        let total = snapshot.total();
        let progress = snapshot.step(worker, until);
        match progress.map_err(|e| held.fill_error(e))? {
            FillProgress::Continue { written, total } => Ok((
                Stage::Network(held),
                RuntimeCacheStep::Continue {
                    written,
                    total: Some(total),
                },
            )),
            FillProgress::Staged => {
                held.entries = Some(total);
                let outcome = held.progress();
                Ok((Stage::Publish(held), outcome))
            }
        }
    }

    fn advance_publish(
        &mut self,
        mut held: Box<Held>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let snapshot = held
            .snapshot
            .take()
            .expect("the publish stage owns its staged snapshot");
        let published = snapshot.publish();
        held.stop_worker();
        let manifest = published.map_err(|e| held.fill_error(e))?;
        held.files_mut().source = manifest.source;
        let outcome = held.progress();
        Ok((Stage::Identity(held), outcome))
    }

    fn advance_identity(
        &mut self,
        held: Box<Held>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let request = &self.request;
        let identity = compute_decoded_content_identity(
            request.revision.as_i32() as u16,
            &held.jag_dir,
            &held.files().snapshot_dir,
        )
        .map_err(|e| format!("decoded content identity: {e}"))?;
        let outcome = held.progress();
        Ok((Stage::Finish(held, identity), outcome))
    }

    fn advance(
        &mut self,
        stage: Stage,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        match stage {
            Stage::Finish(held, identity) => self.advance_finish(held, identity, until),
            Stage::Prune(held, identity, retained) => {
                self.advance_prune(held, identity, retained, until)
            }
            Stage::Done => Err("runtime cache preparation already finished".into()),
            stage => self.advance_acquisition(stage, until),
        }
    }

    fn advance_acquisition(
        &mut self,
        stage: Stage,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        match stage {
            Stage::Negotiate(fetch) => self.advance_negotiate(fetch, until),
            Stage::Lock(negotiation, lock) => self.advance_lock(negotiation, lock, until),
            Stage::Jag(held, slot, fetch) => self.advance_jag(held, slot, fetch, until),
            Stage::Snapshot(held) => self.advance_snapshot(held),
            Stage::LocalStore(held) => self.advance_local_store(held),
            Stage::Worker(held, jag) => self.advance_worker(held, jag, until),
            Stage::Network(held) => self.advance_network(held, until),
            Stage::Publish(held) => self.advance_publish(held),
            Stage::Identity(held) => self.advance_identity(held),
            Stage::Finish(_, _) | Stage::Prune(_, _, _) | Stage::Done => {
                unreachable!("late runtime stages are dispatched by advance")
            }
        }
    }

    fn advance_prune(
        &mut self,
        held: Box<Held>,
        identity: DecodedContentIdentity,
        retained: Retained,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        self.prune_and_index(held, identity, retained, until)
    }

    fn advance_finish(
        &mut self,
        held: Box<Held>,
        identity: DecodedContentIdentity,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        let retained = self.retain(&held)?;
        self.prune_and_index(held, identity, retained, until)
    }

    /// Create the private runtime directory for a registered lease.
    fn lock_acquired(
        &self,
        negotiation: Negotiation,
        lock: PreparationLock,
        lease: RetentionLease,
    ) -> Result<Box<Held>, RuntimeCacheError> {
        let request = &self.request;
        let Negotiation {
            checksums,
            revision_root,
            negotiation_key,
        } = negotiation;
        let negotiation_root = revision_root.join(&negotiation_key);
        // Readers hold the same lock as publication. Packed retained inputs
        // are still individually checked against the freshly negotiated CRCs.
        let mut jag_sources = retained_jag_sources(&negotiation_root);
        jag_sources.push(request.jag_source.clone());
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(&request.snapshot_root).map_err(|e| e.to_string())?;
        sweep_leaked_runtime_staging(&request.snapshot_root);
        let owned = loop {
            let path = request.snapshot_root.join(format!(
                ".runtime-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    break Arc::new(OwnedDirectory {
                        path,
                        _retention: lease,
                    })
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("runtime staging: {e}").into()),
            }
        };
        let jag_dir = owned.path.join("jags");
        let sources: Vec<&Path> = jag_sources.iter().map(PathBuf::as_path).collect();
        prepare_jag_dest(&sources, &jag_dir)?;
        Ok(Box::new(Held {
            worker: None,
            snapshot: None,
            owned,
            _lock: lock,
            checksums,
            revision_root,
            negotiation_key,
            negotiation_root,
            jag_sources,
            jag_dir,
            refresh: JagRefresh {
                checksums,
                fetched: Vec::new(),
                reused: Vec::new(),
            },
            files: None,
            local_error: String::new(),
            entries: None,
        }))
    }

    /// Save the checked runtime files for reuse. A failure only costs the
    /// next launch a download, so it falls back to the runtime copy.
    fn retain(&self, held: &Held) -> Result<Retained, RuntimeCacheError> {
        let request = &self.request;
        let files = held.files();
        // Persist the already checked/decode-complete files, never drive the
        // entry source a second time. Canonical identity always hashes actual
        // owned bytes; retained metadata is a corruption check, not facts
        // authority.
        let persist_dir = files.retained.join("ondemand");
        let retention = Self::retain_snapshot_files(files, &persist_dir);
        match retention {
            Ok(()) => Ok(Retained {
                persist_dir,
                prune: true,
            }),
            Err(error) => {
                eprintln!(
                    "{}bot: warning: could not save game assets for reuse: {error}; \
                     using verified runtime assets; the next launch will download them again",
                    request.revision.as_i32()
                );
                let fallback = files.snapshot_dir.join("ondemand");
                std::fs::create_dir_all(&fallback).map_err(|e| e.to_string())?;
                Ok(Retained {
                    persist_dir: fallback,
                    prune: false,
                })
            }
        }
    }

    fn retain_snapshot_files(
        files: &SnapshotFiles,
        persist_dir: &Path,
    ) -> Result<(), RuntimeCacheError> {
        if files.needs_retention {
            retain_completed_snapshot(
                &files.snapshot_dir,
                &files.retained_root,
                &files.versionlist,
            )?;
        }
        std::fs::create_dir_all(persist_dir).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Prune older retained copies, then index the map headers. With a
    /// deadline, a retention lock that another holder keeps past it leaves
    /// the pruning to the next step.
    fn prune_and_index(
        &self,
        held: Box<Held>,
        identity: DecodedContentIdentity,
        retained: Retained,
        until: Option<Instant>,
    ) -> Result<(Stage, RuntimeCacheStep), RuntimeCacheError> {
        // Registration and pruning share a short revision lock; independent
        // negotiation keys still fill concurrently.
        if retained.prune
            && !prune_retained_copies(&held.revision_root, &held.negotiation_key, until)
        {
            let outcome = held.progress();
            return Ok((Stage::Prune(held, identity, retained), outcome));
        }
        let request = &self.request;
        let files = held.files();
        let store_dir = file_store_dir(&request.jag_source.to_string_lossy()).map(PathBuf::from);
        // Index headers only after canonical identity has verified the
        // payloads. The capability retains this immutable private copy, never
        // shared retained files.
        let map_archive = Arc::new(PreparedMapArchive::open(
            &files.snapshot_dir,
            request.revision,
            &identity,
            &held.jag_dir,
            Arc::clone(&held.owned),
        )?);
        let prepared = Arc::new(PreparedRuntimeCache {
            owned: Arc::clone(&held.owned),
            jag_dir: held.jag_dir.clone(),
            snapshot_dir: files.snapshot_dir.clone(),
            version: files.version.clone(),
            expected_crc: held.checksums,
            identity,
            transfer_sha256: files.transfer_sha256.clone(),
            source: files.source.clone(),
            asset_host: request.asset_host.clone(),
            asset_port: request.asset_port,
            fetched: held.refresh.fetched.clone(),
            reused: held.refresh.reused.clone(),
            store_dir,
            persist_dir: retained.persist_dir,
            map_archive,
        });
        Ok((Stage::Done, RuntimeCacheStep::Ready(prepared)))
    }
}

impl Held {
    fn stop_worker(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            worker.stop();
        }
    }

    /// The one-call preparation's combined local-store and fill message.
    fn fill_error(&self, error: UnpackError) -> RuntimeCacheError {
        RuntimeCacheError::Other(format!(
            "local store: {}; update-server fill: {error}",
            self.local_error
        ))
    }
}
