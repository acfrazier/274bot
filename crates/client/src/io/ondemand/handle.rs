use super::tables::{make_hub_identity, read_on_demand_tables, unwrap_shared_payload};
use super::worker::{subscribe_hub, HubSubscription};
use super::*;

impl OnDemand {
    /// Test constructor: no versionlist, no worker, no socket. `request`
    /// still queues into `requests` so `remaining()` behaves like the live
    /// object (the brief's unit-test path).
    pub fn new_unconnected() -> Self {
        let mut arena = Arena::new();
        let requests = LinkList2::new(&mut arena);
        let (_tx, rx) = mpsc::channel();
        OnDemand {
            tables: Arc::clone(&EMPTY_TABLES),
            has_tables: false,
            message: String::new(),
            fail_count: 0,
            cycle: 0,
            running: true,
            arena,
            requests,
            completed: LinkList::new(),
            tx: None,
            rx,
            worker: None,
            ingame: Arc::new(AtomicBool::new(false)),
            worker_running: Arc::new(AtomicBool::new(false)),
            hub_key: None,
            slot_id: None,
            want: HashSet::new(),
            reported_ingame: false,
        }
    }

    /// How many live hub workers exist for `(host, port)` (0 or 1). Tests
    /// prove fifty slots share one update socket.
    pub fn live_workers_for(host: &str, port: u16) -> usize {
        let map = hubs();
        match map.as_ref() {
            Some(m) if m.contains_key(&(host.to_string(), port)) => 1,
            _ => 0,
        }
    }

    /// Worker keepalive flag: true if any subscribed handle last `run` with
    /// `ingame == true`.
    pub fn hub_ingame_for(host: &str, port: u16) -> bool {
        let map = hubs();
        map.as_ref()
            .and_then(|m| m.get(&(host.to_string(), port)))
            .is_some_and(|h| h.ingame.load(Ordering::Relaxed))
    }

    /// Parse the version/crc/index tables from the versionlist jag and spawn
    /// the worker thread (TS `new OnDemand(versionlist, app)` + Java `init`).
    /// Returns `None` when the versionlist lacks one of the four version or
    /// crc tables (TS throws on those). Unbound handles default to revision
    /// 274 so the Java keepalive still fires.
    pub fn new(
        versionlist: &JagFile,
        host: &str,
        port: u16,
        cache_dir: &str,
        ingame: Arc<AtomicBool>,
    ) -> Option<Self> {
        Self::new_with_revision(
            versionlist,
            host,
            port,
            cache_dir,
            ingame,
            ClientRevision::R274,
        )
    }

    /// Unbound constructor with an explicit protocol revision. Revision 289
    /// must not send the Java keepalive (`00 00 00 0a`); 274 still does.
    pub fn new_with_revision(
        versionlist: &JagFile,
        host: &str,
        port: u16,
        cache_dir: &str,
        _ingame: Arc<AtomicBool>,
        revision: ClientRevision,
    ) -> Option<Self> {
        Self::new_inner(versionlist, host, port, cache_dir, None, Some(revision))
            .ok()
            .flatten()
    }

    /// Bind the worker to one frozen resource identity. `map_archive` must
    /// originate from the matching actual-byte-verified runtime preparation.
    pub fn new_bound(
        versionlist: &JagFile,
        binding: OnDemandBinding<'_>,
        persist_dir: Option<&str>,
        map_archive: Option<Arc<PreparedMapArchive>>,
    ) -> Result<Self, String> {
        let OnDemandBinding {
            transport,
            revision,
            host,
            port,
            cache_dir,
            content_id,
            file_store_dir,
        } = binding;
        if map_archive
            .as_ref()
            .is_some_and(|maps| !maps.matches_binding(revision, content_id, Path::new(cache_dir)))
        {
            return Err("prepared maps do not match the OnDemand binding".into());
        }
        Self::new_inner(
            versionlist,
            host,
            port,
            cache_dir,
            Some(BoundHubIdentity {
                transport,
                revision,
                cache_dir,
                content_id,
                file_store_dir,
                persist_dir,
                map_archive,
                cold_fill_addrs: None,
            }),
            None,
        )?
        .ok_or_else(|| "bound OnDemand versionlist is missing required tables".to_string())
    }

    /// Bot-host cold cache fill only (never an in-game handle): a private
    /// bound hub whose worker, while a request is in flight, wakes as soon as
    /// a response is readable instead of sleeping Java's whole 20/50 ms cycle.
    /// Requests, the 10-urgent in-flight cap and the wire protocol are Java's,
    /// and the resend and reconnect timeouts still count Java's 20/50 ms
    /// cycles, not wake-ups.
    /// The identity differs from every [`Self::new_bound`] hub, so in-game
    /// handles never share this worker or its pacing.
    /// `addrs` are the addresses of `binding.host` at `binding.port`, looked
    /// up by the caller: the worker connects to them and never calls the
    /// resolver, so a cancel never waits for a name lookup. `binding.host`
    /// keys the hub and names the server for the TLS and WebSocket setup.
    pub fn new_cold_fill(
        versionlist: &JagFile,
        binding: OnDemandBinding<'_>,
        addrs: &[SocketAddr],
    ) -> Result<Self, String> {
        let OnDemandBinding {
            transport,
            revision,
            host,
            port,
            cache_dir,
            content_id,
            file_store_dir,
        } = binding;
        Self::new_inner(
            versionlist,
            host,
            port,
            cache_dir,
            Some(BoundHubIdentity {
                transport,
                revision,
                cache_dir,
                content_id,
                file_store_dir,
                persist_dir: None,
                map_archive: None,
                cold_fill_addrs: Some(addrs),
            }),
            None,
        )?
        .ok_or_else(|| "cold-fill OnDemand versionlist is missing required tables".to_string())
    }

    pub(crate) fn new_inner(
        versionlist: &JagFile,
        host: &str,
        port: u16,
        cache_dir: &str,
        bound: Option<BoundHubIdentity<'_>>,
        unbound_revision: Option<ClientRevision>,
    ) -> Result<Option<Self>, String> {
        let Some(tables) = read_on_demand_tables(versionlist) else {
            return Ok(None);
        };
        let tables = intern_tables(tables);

        let identity = make_hub_identity(&bound, &tables);
        let store_hint = bound
            .as_ref()
            .and_then(|identity| identity.file_store_dir)
            .unwrap_or(cache_dir);
        let revision = bound
            .as_ref()
            .map(|identity| identity.revision)
            .or(unbound_revision);
        let cold_fill_addrs = bound
            .as_ref()
            .and_then(|identity| identity.cold_fill_addrs)
            .map(<[SocketAddr]>::to_vec);
        let (cmd, message_rx, worker_running, hub_ingame, slot_id) =
            subscribe_hub(HubSubscription {
                host,
                port,
                cache_dir: store_hint,
                tables: &tables,
                identity,
                revision,
                cold_fill_addrs,
            })?;

        let mut arena = Arena::new();
        let requests = LinkList2::new(&mut arena);
        Ok(Some(OnDemand {
            tables,
            has_tables: true,
            message: String::new(),
            fail_count: 0,
            cycle: 0,
            running: true,
            arena,
            requests,
            completed: LinkList::new(),
            tx: Some(cmd),
            rx: message_rx,
            worker: None,
            ingame: hub_ingame,
            worker_running,
            hub_key: Some((host.to_string(), port)),
            slot_id: Some(slot_id),
            want: HashSet::new(),
            reported_ingame: false,
        }))
    }

    /// TS `OnDemand.stop()`: detach this handle. The hub worker stays up
    /// while other slots are subscribed; the last detach Stops it.
    pub fn stop(&mut self) {
        self.running = false;
        self.detach_hub();
        if self.worker.is_some() {
            self.worker_running.store(false, Ordering::Relaxed);
            if let Some(tx) = &self.tx {
                let _ = tx.send(WorkerCommand::Stop);
            }
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        }
    }

    pub(crate) fn detach_hub(&mut self) {
        let Some(key) = self.hub_key.take() else {
            return;
        };
        let slot_id = self.slot_id.take();
        let clear_ingame = self.reported_ingame;
        self.reported_ingame = false;
        let join_handle;
        {
            let mut guard = hubs();
            let map = guard.get_or_insert_with(HashMap::new);
            let Some(hub) = map.get(&key).cloned() else {
                return;
            };
            if let Some(id) = slot_id {
                hub.subs
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id);
            }
            if clear_ingame {
                let prev = hub.ingame_n.fetch_sub(1, Ordering::Relaxed);
                if prev == 1 {
                    hub.ingame.store(false, Ordering::Relaxed);
                }
            }
            let prev = hub.clients.fetch_sub(1, Ordering::Relaxed);
            if prev == 1 {
                hub.running.store(false, Ordering::Relaxed);
                let _ = hub.cmd.send(WorkerCommand::Stop);
                if let Some(cancel) = &hub.handshake_cancel {
                    cancel.cancel();
                }
                join_handle = hub.handle.lock().unwrap_or_else(|p| p.into_inner()).take();
                map.remove(&key);
            } else {
                join_handle = None;
            }
        }
        if let Some(handle) = join_handle {
            let _ = handle.join();
        }
    }

    /// `logout` path: only the **last** slot may drop the process update
    /// socket. A sibling still in game must keep the byte-15 connection.
    pub fn drop_socket(&self) {
        if let Some(key) = &self.hub_key {
            let guard = hubs();
            if let Some(hub) = guard.as_ref().and_then(|m| m.get(key)) {
                if hub.clients.load(Ordering::Relaxed) > 1 {
                    return;
                }
            }
        }
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::DropSocket);
        }
    }

    /// `OnDemand.run()` heartbeat: sync the shared ingame flag, bump `cycle`,
    /// and pull worker messages into `completed`/`message`/`fail_count`.
    pub fn run(&mut self, ingame: bool) {
        if !self.running {
            return;
        }
        self.set_reported_ingame(ingame);
        self.cycle += 1;
        self.drain_worker();
    }

    pub(crate) fn want_file(&mut self, archive: i32, file: i32) {
        self.want.insert((archive, file));
        // Worker remaps non-urgent archive-3 completions to 93.
        if archive == 3 {
            self.want.insert((93, file));
        }
    }

    pub(crate) fn set_reported_ingame(&mut self, ingame: bool) {
        if self.hub_key.is_none() {
            self.ingame.store(ingame, Ordering::Relaxed);
            return;
        }
        if ingame == self.reported_ingame {
            return;
        }
        self.reported_ingame = ingame;
        let Some(key) = &self.hub_key else { return };
        let guard = hubs();
        let Some(hub) = guard.as_ref().and_then(|m| m.get(key)) else {
            return;
        };
        if ingame {
            hub.ingame_n.fetch_add(1, Ordering::Relaxed);
            hub.ingame.store(true, Ordering::Relaxed);
        } else {
            let prev = hub.ingame_n.fetch_sub(1, Ordering::Relaxed);
            if prev == 1 {
                hub.ingame.store(false, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn valid_file(&self, archive: i32, file: i32) -> bool {
        archive >= 0
            && (archive as usize) < self.tables.versions.len()
            && file >= 0
            && (file as usize) < self.tables.versions[archive as usize].len()
            && self.tables.versions[archive as usize][file as usize] != 0
    }

    pub(crate) fn find_request_id(&mut self, archive: i32, file: i32) -> Option<usize> {
        let mut id = self.requests.head(&self.arena);
        while let Some(node_id) = id {
            let node = self.arena.get(node_id);
            if node.archive == archive && node.file == file {
                return Some(node_id);
            }
            id = self.requests.next(&self.arena);
        }
        None
    }

    pub(crate) fn drain_worker(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            self.accept_worker_message(msg);
        }
    }

    /// Block until the worker posts its next message or `until` passes, then
    /// drain the rest. Cold-fill consumers wake on each completion instead of
    /// polling `run`.
    pub(crate) fn wait_worker(&mut self, until: Instant) {
        let timeout = until.saturating_duration_since(Instant::now());
        if let Ok(msg) = self.rx.recv_timeout(timeout) {
            self.accept_worker_message(msg);
            self.drain_worker();
        }
    }

    pub(crate) fn accept_worker_message(&mut self, msg: WorkerMessage) {
        match msg {
            WorkerMessage::Completed {
                archive,
                file,
                urgent,
                data,
                decoded,
            } => {
                // `want` is the per-handle request/prefetch set. Archive 0/1
                // Completeds also arrive from `Model::request_download` via
                // the process provider, which never touches `want` — drop
                // those and `check_scene` stays on scene 1 (-3, loc models).
                let keep = archive == 0 || archive == 1 || self.want.remove(&(archive, file));
                if !keep {
                    return;
                }
                let mut req = OnDemandRequest::new(archive, file);
                req.urgent = urgent;
                req.data = data.map(unwrap_shared_payload);
                req.decoded = decoded;
                self.completed.push(req);
            }
            WorkerMessage::Message(m) => self.message = m,
            WorkerMessage::FailCount(n) => self.fail_count = n,
        }
    }
}
