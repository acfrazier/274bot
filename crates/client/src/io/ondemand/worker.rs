use super::store::resolve_file_store;
use super::*;

pub(crate) struct HubSubscription<'a> {
    pub host: &'a str,
    pub port: u16,
    pub cache_dir: &'a str,
    pub tables: &'a OnDemandTables,
    pub identity: Option<HubIdentity>,
    pub revision: Option<ClientRevision>,
    pub cold_fill_addrs: Option<Vec<SocketAddr>>,
}

pub(crate) fn subscribe_hub(request: HubSubscription<'_>) -> Result<WorkerEnds, String> {
    let key = (request.host.to_string(), request.port);
    let slot_id = NEXT_SLOT.fetch_add(1, Ordering::Relaxed) as u64;
    let (msg_tx, msg_rx) = mpsc::channel();
    let mut guard = hubs();
    let map = guard.get_or_insert_with(HashMap::new);
    if let Some(hub) = map.get(&key) {
        return join_hub(hub, request.identity.clone(), msg_tx, msg_rx, slot_id);
    }
    start_hub(map, key, request, slot_id, msg_tx, msg_rx)
}

fn join_hub(
    hub: &Arc<OnDemandHub>,
    identity: Option<HubIdentity>,
    msg_tx: mpsc::Sender<WorkerMessage>,
    msg_rx: mpsc::Receiver<WorkerMessage>,
    slot_id: u64,
) -> Result<WorkerEnds, String> {
    if hub.identity != identity {
        return Err("OnDemand identity mismatch for occupied endpoint".into());
    }
    hub.clients.fetch_add(1, Ordering::Relaxed);
    hub.subs
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(slot_id, msg_tx);
    Ok((
        hub.cmd.clone(),
        msg_rx,
        hub.running.clone(),
        hub.ingame.clone(),
        slot_id,
    ))
}

struct BuiltWorker {
    worker: Worker,
    identity: Option<HubIdentity>,
    handshake_cancel: Option<LoginCancel>,
}

fn start_hub(
    map: &mut HubMap,
    key: (String, u16),
    request: HubSubscription<'_>,
    slot_id: u64,
    msg_tx: mpsc::Sender<WorkerMessage>,
    msg_rx: mpsc::Receiver<WorkerMessage>,
) -> Result<WorkerEnds, String> {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let mut first = HashMap::new();
    first.insert(slot_id, msg_tx);
    let subs = Arc::new(Mutex::new(first));
    let running = Arc::new(AtomicBool::new(true));
    let ingame = Arc::new(AtomicBool::new(false));
    let BuiltWorker {
        worker,
        identity,
        handshake_cancel,
    } = build_worker(
        request,
        cmd_rx,
        Arc::clone(&subs),
        Arc::clone(&running),
        Arc::clone(&ingame),
    );
    let handle = thread::Builder::new()
        .name("ondemand".into())
        .stack_size(1024 * 1024)
        .spawn(move || worker_main(worker))
        .map_err(|error| format!("failed to spawn OnDemand worker: {error}"))?;
    let hub = Arc::new(OnDemandHub {
        cmd: cmd_tx.clone(),
        subs,
        clients: AtomicUsize::new(1),
        ingame_n: AtomicUsize::new(0),
        running: Arc::clone(&running),
        ingame: Arc::clone(&ingame),
        handle: Mutex::new(Some(handle)),
        identity,
        handshake_cancel,
    });
    map.insert(key, hub);
    Ok((cmd_tx, msg_rx, running, ingame, slot_id))
}

fn build_worker(
    request: HubSubscription<'_>,
    cmd_rx: mpsc::Receiver<WorkerCommand>,
    subs: Arc<Mutex<HashMap<u64, mpsc::Sender<WorkerMessage>>>>,
    running: Arc<AtomicBool>,
    ingame: Arc<AtomicBool>,
) -> BuiltWorker {
    let HubSubscription {
        host,
        port,
        cache_dir,
        tables,
        identity,
        revision,
        cold_fill_addrs,
    } = request;
    let cold_connect = cold_fill_addrs.map(|addrs| ColdConnect {
        addrs,
        cancel: LoginCancel::new(),
    });
    let cold_fill = cold_connect.is_some();
    let handshake_cancel = cold_connect.as_ref().map(|cold| cold.cancel.clone());
    let worker = Worker {
        commands: cmd_rx,
        versions: tables.versions.clone(),
        crcs: tables.crcs.clone(),
        priorities: tables.versions.iter().map(|v| vec![0; v.len()]).collect(),
        top_priority: 0,
        queue: VecDeque::new(),
        missing: VecDeque::new(),
        pending: Vec::new(),
        prefetches: VecDeque::new(),
        message: String::new(),
        fail_count: 0,
        urgent_count: 0,
        request_count: 0,
        loaded_prefetch_files: 0,
        total_prefetch_files: 0,
        buf: [0; 500],
        part_offset: 0,
        part_available: 0,
        packet_cycle: 0,
        no_timeout_cycle: 0,
        active: false,
        next_socket_open: Instant::now(),
        current: None,
        stream: None,
        host: host.to_string(),
        port,
        transport: identity.as_ref().map(|identity| identity.transport),
        revision,
        cache_dir: resolve_file_store(cache_dir),
        persist_dir: identity
            .as_ref()
            .and_then(|identity| identity.persist_dir.as_ref().map(PathBuf::from)),
        map_archive: identity
            .as_ref()
            .and_then(|identity| identity.map_archive.clone()),
        wake_on_response: cold_fill,
        java_cycle: Duration::from_millis(20),
        counted_at: Instant::now(),
        cold_connect,
        recovering: false,
        reconnect_backoff: Duration::ZERO,
        saw_network_progress: false,
        subs,
        running,
        ingame,
    };
    BuiltWorker {
        worker,
        identity,
        handshake_cancel,
    }
}

pub(crate) fn tables_sha256(versions: &[Vec<i32>], crcs: &[Vec<i32>]) -> [u8; 32] {
    let mut digest = Sha256::new();
    for tables in [versions, crcs] {
        digest.update((tables.len() as u64).to_be_bytes());
        for table in tables {
            digest.update((table.len() as u64).to_be_bytes());
            for value in table {
                digest.update(value.to_be_bytes());
            }
        }
    }
    digest.finalize().into()
}

/// Worker thread body: Java `OnDemand.run` with the command channel drained
/// each pass (TS message handling). Sleeps 20 ms (50 ms when only prefetches
/// remain and a local cache exists), then one pump cycle. Queued demand is
/// pumped immediately so a matching local map is not delayed by the idle
/// prefetch interval. A cold-fill worker ([`OnDemand::new_cold_fill`]) ends
/// the same wait early when a response is readable.
fn worker_main(mut worker: Worker) {
    while worker.running.load(Ordering::Relaxed) {
        worker.drain_commands();
        let delay = if !worker.queue.is_empty() {
            0
        } else if worker.top_priority == 0 && worker.cache_dir.is_some() {
            50
        } else {
            20
        };
        worker.java_cycle = Duration::from_millis(delay.max(20));
        if delay > 0 {
            worker.idle(worker.java_cycle);
        }
        worker.tick();
    }
}

impl Worker {
    /// The wait between Java cycles. Only a cold-fill worker with a request
    /// in flight stops early, once the next chunk header or part is readable;
    /// every other worker sleeps the whole cycle as Java does.
    pub(crate) fn idle(&mut self, cycle: Duration) {
        if self.wake_on_response && !self.pending.is_empty() {
            if let Some(stream) = self.stream.as_mut() {
                let need = if self.part_available == 0 {
                    6
                } else {
                    self.part_available
                };
                stream.wait_available(need, cycle);
                return;
            }
        }
        thread::sleep(cycle);
    }

    pub(crate) fn drain_commands(&mut self) {
        while let Ok(cmd) = self.commands.try_recv() {
            match cmd {
                WorkerCommand::Request { archive, file } => {
                    if !self.valid_file(archive, file) {
                        continue;
                    }
                    if self.promote_urgent(archive, file) {
                        continue;
                    }
                    self.queue.push_back(OnDemandRequest::new(archive, file));
                }
                WorkerCommand::PrefetchPriority {
                    archive,
                    file,
                    priority,
                } => {
                    self.prefetch_priority(archive, file, priority);
                }
                WorkerCommand::Prefetch { archive, file } => {
                    self.prefetch(archive, file);
                }
                WorkerCommand::ClearPrefetches => self.prefetches.clear(),
                WorkerCommand::DropSocket => {
                    if let Some(mut stream) = self.stream.take() {
                        stream.close();
                    }
                    self.packet_cycle = 0;
                    self.part_available = 0;
                    self.current = None;
                    self.reconnect_backoff = Duration::ZERO;
                    self.saw_network_progress = false;
                    self.next_socket_open = Instant::now();
                }
                WorkerCommand::Stop => {
                    self.running.store(false, Ordering::Relaxed);
                }
            }
        }
    }

    /// A later urgent `request` must not be dropped just because a
    /// prefetch of the same file is already queued: `complete` remaps
    /// non-urgent archive-3 to 93, and `check_scene` would wait forever
    /// for the map square.
    pub(crate) fn promote_urgent(&mut self, archive: i32, file: i32) -> bool {
        let bump = |r: &mut OnDemandRequest| {
            if r.archive == archive && r.file == file {
                r.urgent = true;
                true
            } else {
                false
            }
        };
        self.queue.iter_mut().any(bump)
            || self.missing.iter_mut().any(bump)
            || self.pending.iter_mut().any(bump)
            || self.prefetches.iter_mut().any(bump)
    }

    pub(crate) fn emit(&self, msg: WorkerMessage) {
        let mut subs = self.subs.lock().unwrap_or_else(|p| p.into_inner());
        subs.retain(|_, s| s.send(msg.clone()).is_ok());
    }

    pub(crate) fn valid_file(&self, archive: i32, file: i32) -> bool {
        archive >= 0
            && (archive as usize) < self.versions.len()
            && file >= 0
            && (file as usize) < self.versions[archive as usize].len()
            && self.versions[archive as usize][file as usize] != 0
    }

    /// Java `prefetchPriority`: only meaningful when a local cache exists;
    /// the file is dropped from the prefetch set when the cache copy already
    /// validates against its crc/version.
    pub(crate) fn prefetch_priority(&mut self, archive: i32, file: i32, priority: i32) {
        if self.cache_dir.is_none() && self.persist_dir.is_none() {
            return;
        }
        if !self.valid_file(archive, file) {
            return;
        }
        if archive == 3
            && self
                .map_archive
                .as_ref()
                .is_some_and(|maps| maps.contains(file))
        {
            return;
        }
        if let Some(data) = self.cached_payload(archive, file) {
            // Java skips the extra-files download. This port never writes
            // idx, so Model::unpack only runs on Completed: post archive-0
            // cache hits the same way `complete` posts non-urgent models.
            if archive == 0 {
                let mut req = OnDemandRequest::new(archive, file);
                req.urgent = false;
                req.data = Some(data);
                self.complete(req);
            }
            return;
        }
        self.priorities[archive as usize][file as usize] = priority;
        if priority > self.top_priority {
            self.top_priority = priority;
        }
        self.total_prefetch_files += 1;
    }

    /// Java `prefetch`: only files already given a priority are pushed, and
    /// only when a prefetch pass is active (`topPriority != 0`). Unlike the
    /// Java subscript swap (a 317 bug), the guard indexes by archive/file.
    pub(crate) fn prefetch(&mut self, archive: i32, file: i32) {
        if (self.cache_dir.is_none() && self.persist_dir.is_none())
            || !self.valid_file(archive, file)
        {
            return;
        }
        if self.priorities[archive as usize][file as usize] == 0 || self.top_priority == 0 {
            return;
        }
        let mut req = OnDemandRequest::new(archive, file);
        req.urgent = false;
        self.prefetches.push_back(req);
    }

    /// Java `handleQueue`: serve requests from the local cache when the copy
    /// validates; anything else goes to `missing` and then the network.
    pub(crate) fn handle_queue(&mut self) {
        while let Some(mut req) = self.queue.pop_front() {
            self.active = true;
            if req.archive == 3 {
                if let Some(data) = self
                    .map_archive
                    .as_ref()
                    .and_then(|maps| maps.read(req.file).ok().flatten())
                {
                    req.data = Some(data);
                    req.decoded = true;
                    self.complete(req);
                    continue;
                }
            }
            if let Some(cached) = self.cached_payload(req.archive, req.file) {
                req.data = Some(cached);
                self.complete(req);
            } else {
                self.missing.push_back(req);
            }
        }
    }

    /// Java `handlePending`: count urgent/non-urgent pending, then promote
    /// `missing` requests into `pending` (up to 10 urgent) and send them.
    pub(crate) fn handle_pending(&mut self) {
        self.urgent_count = 0;
        self.request_count = 0;
        for req in &self.pending {
            if req.urgent {
                self.urgent_count += 1;
            } else {
                self.request_count += 1;
            }
        }
        while self.urgent_count < 10 {
            let Some(req) = self.missing.pop_front() else {
                break;
            };
            if self.priorities[req.archive as usize][req.file as usize] != 0 {
                self.loaded_prefetch_files += 1;
            }
            self.priorities[req.archive as usize][req.file as usize] = 0;
            let (archive, file, urgent) = (req.archive, req.file, req.urgent);
            self.pending.push(req);
            self.urgent_count += 1;
            self.send(archive, file, urgent);
            self.active = true;
        }
    }

    /// Java `handleExtra`: while nothing urgent is pending, serve prefetches
    /// by priority (lowest priority first, `topPriority` stepping down).
    pub(crate) fn handle_extra(&mut self) {
        while self.urgent_count == 0 {
            if self.request_count >= 10 || self.top_priority == 0 {
                return;
            }
            if self.serve_queued_prefetches() || self.serve_priority_prefetches() {
                return;
            }
            self.top_priority -= 1;
        }
    }

    fn serve_queued_prefetches(&mut self) -> bool {
        while let Some(extra) = self.prefetches.pop_front() {
            if self.priorities[extra.archive as usize][extra.file as usize] == 0 {
                continue;
            }
            self.priorities[extra.archive as usize][extra.file as usize] = 0;
            let (archive, file, urgent) = (extra.archive, extra.file, extra.urgent);
            self.pending.push(extra);
            self.send(archive, file, urgent);
            self.active = true;
            self.bump_prefetch_progress();
            self.request_count += 1;
            if self.request_count == 10 {
                return true;
            }
        }
        false
    }

    fn serve_priority_prefetches(&mut self) -> bool {
        for archive in 0..4 {
            for file in 0..self.priorities[archive].len() {
                if self.priorities[archive][file] != self.top_priority {
                    continue;
                }
                self.priorities[archive][file] = 0;
                let mut req = OnDemandRequest::new(archive as i32, file as i32);
                req.urgent = false;
                self.pending.push(req);
                self.send(archive as i32, file as i32, false);
                self.active = true;
                self.bump_prefetch_progress();
                self.request_count += 1;
                if self.request_count == 10 {
                    return true;
                }
            }
        }
        false
    }

    pub(crate) fn bump_prefetch_progress(&mut self) {
        if self.loaded_prefetch_files < self.total_prefetch_files {
            self.loaded_prefetch_files += 1;
        }
        self.set_message(format!(
            "Loading extra files - {}%",
            self.loaded_prefetch_files * 100 / self.total_prefetch_files
        ));
    }
}
