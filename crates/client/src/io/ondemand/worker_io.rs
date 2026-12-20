use super::store::{cache_read, validate};
use super::*;

impl Worker {
    /// Java `read`: consume the 6-byte chunk header and the part payload from
    /// the ondemand socket. Errors close the socket and reset the part state,
    /// exactly like the Java `catch (IOException)`.
    pub(crate) fn read(&mut self) {
        if self.try_read().is_err() {
            self.recover_and_resend();
        }
    }

    pub(crate) fn try_read(&mut self) -> Result<(), ()> {
        let available = {
            let Some(stream) = &mut self.stream else {
                return Ok(());
            };
            stream.available().map_err(|_| ())?
        };
        if self.part_available == 0 && available >= 6 {
            self.read_chunk_header()?;
        }
        if self.part_available > 0 && available >= self.part_available {
            self.read_chunk_part()?;
        }
        Ok(())
    }

    fn read_chunk_header(&mut self) -> Result<(), ()> {
        self.active = true;
        let mut hdr = [0u8; 6];
        {
            let Some(stream) = &mut self.stream else {
                return Ok(());
            };
            stream.read_bytes(&mut hdr, 0, 6).map_err(|_| ())?;
        }
        let archive = hdr[0] as i32;
        let file = ((hdr[1] as i32) << 8) + hdr[2] as i32;
        let size = ((hdr[3] as i32) << 8) + hdr[4] as i32;
        let part = hdr[5] as i32;
        self.match_pending_header(archive, file);
        self.prepare_chunk_part(size, part)?;
        Ok(())
    }

    fn match_pending_header(&mut self, archive: i32, file: i32) {
        self.current = None;
        for index in 0..self.pending.len() {
            if self.pending[index].archive == archive && self.pending[index].file == file {
                self.current = Some(index);
            }
            if self.current.is_some() {
                self.pending[index].cycle = 0;
            }
        }
    }

    fn prepare_chunk_part(&mut self, size: i32, part: i32) -> Result<(), ()> {
        if let Some(index) = self.current {
            self.packet_cycle = 0;
            if size == 0 {
                let req = self.pending.remove(index);
                self.current = None;
                if req.urgent {
                    self.emit(WorkerMessage::Completed {
                        archive: req.archive,
                        file: req.file,
                        urgent: true,
                        data: None,
                        decoded: false,
                    });
                }
            } else {
                if self.pending[index].data.is_none() && part == 0 {
                    self.pending[index].data = Some(vec![0u8; size as usize]);
                }
                if self.pending[index].data.is_none() && part != 0 {
                    return Err(());
                }
            }
        }
        self.part_offset = part * 500;
        self.part_available = 500.min(size - part * 500);
        Ok(())
    }

    fn read_chunk_part(&mut self) -> Result<(), ()> {
        self.active = true;
        let (data_len, into_buf) = match self.current {
            Some(index) => (
                self.pending[index]
                    .data
                    .as_ref()
                    .map_or(0, |data| data.len()),
                false,
            ),
            None => (self.buf.len(), true),
        };
        {
            let Some(stream) = &mut self.stream else {
                return Ok(());
            };
            if into_buf {
                stream
                    .read_bytes(&mut self.buf, 0, self.part_available as usize)
                    .map_err(|_| ())?;
            } else {
                let index = self.current.expect("current matched above");
                let data = self.pending[index]
                    .data
                    .as_mut()
                    .expect("part data allocated with the header");
                stream
                    .read_bytes(
                        data,
                        self.part_offset as usize,
                        self.part_available as usize,
                    )
                    .map_err(|_| ())?;
            }
        }
        if self.part_available + self.part_offset >= data_len as i32 && self.current.is_some() {
            let index = self.current.take().expect("current matched above");
            let req = self.pending.remove(index);
            self.note_network_complete(&req);
            self.complete(req);
        }
        self.part_available = 0;
        Ok(())
    }

    /// Java `send`: open the ondemand socket on first use (4 s reconnect
    /// gate), write the 4-byte request, and reset the timeout bookkeeping.
    pub(crate) fn send(&mut self, archive: i32, file: i32, urgent: bool) {
        if self.stream.is_none() {
            let now = Instant::now();
            if now < self.next_socket_open {
                return;
            }
            if self.open_socket().is_err() {
                self.part_available = 0;
                // Java stamps `socketOpenTime` around the attempt, so a
                // refused connect sits out the 4 s gate (`fail_count` +1 per
                // open). Fast backoff is only for dead sockets.
                self.next_socket_open = now + SOCKET_OPEN_GATE;
                self.set_fail_count(self.fail_count + 1);
                return;
            }
            self.next_socket_open = now + SOCKET_OPEN_GATE;
            self.packet_cycle = 0;
        }
        self.buf[0] = archive as u8;
        self.buf[1] = (file >> 8) as u8;
        self.buf[2] = file as u8;
        self.buf[3] = if urgent {
            2
        } else if self.ingame.load(Ordering::Relaxed) {
            0
        } else {
            1
        };
        let ok = self
            .stream
            .as_mut()
            .is_some_and(|s| s.write(&self.buf, 4).is_ok());
        if ok {
            self.no_timeout_cycle = 0;
            self.set_fail_count(-10000);
        } else if self.recovering {
            self.note_dead_stream();
            self.set_fail_count(self.fail_count + 1);
        } else {
            self.recover_and_resend();
            self.set_fail_count(self.fail_count + 1);
        }
    }

    /// Java `openSocket(portOff + 43594)`: handshake is byte 15, then the
    /// engine replies with 8 bytes. A cold-fill worker connects to the
    /// addresses its fill looked up, through
    /// [`ClientStream::connect_cancellable`], so its hub's last detach can
    /// end a connect or handshake that the server never answers; every
    /// other worker resolves its host and waits as Java does.
    pub(crate) fn open_socket(&mut self) -> io::Result<()> {
        let mut stream = match (self.transport, &self.cold_connect) {
            (Some(transport), Some(cold)) => ClientStream::connect_cancellable(
                transport,
                &self.host,
                self.port,
                &cold.addrs,
                &cold.cancel,
            )?,
            (Some(transport), None) => ClientStream::connect_for(transport, &self.host, self.port)?,
            (None, _) => ClientStream::connect(&self.host, self.port)?,
        };
        stream.write(&[15], 1)?;
        for _ in 0..8 {
            stream.read()?;
        }
        if self.cold_connect.is_some() {
            // The handshake is over: a later cancel leaves this stream alone.
            stream.set_deadline(None)?;
        }
        self.saw_network_progress = false;
        self.stream = Some(stream);
        Ok(())
    }

    /// `complete`: remove the request from `pending`, convert finished
    /// non-urgent map prefetches to urgent archive 93 (TS `complete`), and
    /// post completions to the client. Java persists every completed file to
    /// its local cache, so only urgent files hit `completed` there; this port
    /// never writes the cache, so archive-0 files are posted even when not
    /// urgent — that is what warms the process-wide `Model` store for
    /// first-login `get_temp_model` (`on_demand_loop` -> `Model::unpack`).
    pub(crate) fn complete(&mut self, mut req: OnDemandRequest) {
        if let Some(i) = self
            .pending
            .iter()
            .position(|p| p.archive == req.archive && p.file == req.file)
        {
            self.pending.remove(i);
        }
        if !req.urgent && req.archive == 3 {
            req.urgent = true;
            req.archive = 93;
        }
        if req.urgent || req.archive == 0 {
            self.emit(WorkerMessage::Completed {
                archive: req.archive,
                file: req.file,
                urgent: req.urgent,
                data: req.data.map(Arc::new),
                decoded: req.decoded,
            });
        }
    }

    /// One `OnDemand.run` cycle: up to 100 queue/pending/extra/read passes,
    /// then the pending resend/timeout bookkeeping from Java `run`.
    pub(crate) fn tick(&mut self) {
        self.active = true;
        self.pump_cycles();
        self.retry_pending_sends();
        if !self.account_response_cycles() {
            return;
        }
        let loading = self.advance_pending_timeouts();
        self.update_packet_cycle(loading);
        self.send_keepalive_if_due();
    }

    fn pump_cycles(&mut self) {
        for i in 0..100 {
            if !self.active {
                break;
            }
            self.active = false;
            self.handle_queue();
            self.handle_pending();
            if self.urgent_count == 0 && i >= 5 {
                break;
            }
            self.handle_extra();
            if self.stream.is_some() {
                self.read();
            }
        }
    }

    fn retry_pending_sends(&mut self) {
        if self.stream.is_some() || self.pending.is_empty() {
            return;
        }
        let jobs: Vec<(i32, i32, bool)> = self
            .pending
            .iter()
            .map(|req| (req.archive, req.file, req.urgent))
            .collect();
        for (archive, file, urgent) in jobs {
            self.send(archive, file, urgent);
            if self.stream.is_none() {
                break;
            }
        }
    }

    fn account_response_cycles(&mut self) -> bool {
        if !self.wake_on_response {
            return true;
        }
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.counted_at);
        if elapsed < self.java_cycle {
            return false;
        }
        let cycle = self.java_cycle.as_nanos();
        let into_next = (elapsed.as_nanos() - cycle) % cycle;
        self.counted_at = now
            .checked_sub(Duration::from_nanos(into_next as u64))
            .unwrap_or(now);
        true
    }

    fn advance_pending_timeouts(&mut self) -> bool {
        let mut loading = false;
        let mut resend: Vec<(i32, i32, bool)> = Vec::new();
        for req in self.pending.iter_mut() {
            if req.urgent {
                loading = true;
                Self::advance_request_cycle(req, &mut resend);
            }
        }
        if !loading {
            for req in self.pending.iter_mut() {
                loading = true;
                Self::advance_request_cycle(req, &mut resend);
            }
        }
        for (archive, file, urgent) in resend {
            self.send(archive, file, urgent);
        }
        loading
    }

    fn advance_request_cycle(req: &mut OnDemandRequest, resend: &mut Vec<(i32, i32, bool)>) {
        req.cycle += 1;
        if req.cycle > 50 {
            req.cycle = 0;
            resend.push((req.archive, req.file, req.urgent));
        }
    }

    fn update_packet_cycle(&mut self, loading: bool) {
        if loading {
            self.packet_cycle += 1;
            if self.packet_cycle > 750 {
                self.recover_and_resend();
            }
        } else {
            self.packet_cycle = 0;
            self.set_message(String::new());
        }
    }

    fn send_keepalive_if_due(&mut self) {
        if !self.ingame.load(Ordering::Relaxed)
            || self.stream.is_none()
            || (self.top_priority == 0 && self.cache_dir.is_some())
            || !self.wants_java_keepalive()
        {
            return;
        }
        self.no_timeout_cycle += 1;
        if self.no_timeout_cycle <= 500 {
            return;
        }
        self.no_timeout_cycle = 0;
        self.buf[0] = 0;
        self.buf[1] = 0;
        self.buf[2] = 0;
        self.buf[3] = 10;
        let ok = self
            .stream
            .as_mut()
            .is_some_and(|stream| stream.write(&self.buf, 4).is_ok());
        if ok {
            return;
        }
        if self
            .revision
            .is_some_and(|rev| rev.spec().ondemand_keepalive_delays_recovery)
        {
            self.packet_cycle = 5000;
        } else {
            self.recover_and_resend();
        }
    }

    pub(crate) fn wants_java_keepalive(&self) -> bool {
        self.revision
            .is_some_and(|rev| rev.spec().ondemand_java_keepalive)
    }

    pub(crate) fn cached_payload(&self, archive: i32, file: i32) -> Option<Vec<u8>> {
        if archive < 0 || file < 0 {
            return None;
        }
        let crc = *self.crcs.get(archive as usize)?.get(file as usize)?;
        let version = *self.versions.get(archive as usize)?.get(file as usize)?;
        if let Some(data) = self.read_persisted(archive, file) {
            if validate(crc, version, Some(&data)) {
                return Some(data);
            }
        }
        let data = self
            .cache_dir
            .as_ref()
            .and_then(|dir| cache_read(dir, archive + 1, file))?;
        validate(crc, version, Some(&data)).then_some(data)
    }

    pub(crate) fn read_persisted(&self, archive: i32, file: i32) -> Option<Vec<u8>> {
        let path = self
            .persist_dir
            .as_ref()?
            .join(archive.to_string())
            .join(file.to_string());
        std::fs::read(path).ok()
    }

    pub(crate) fn persist_completed(&self, archive: i32, file: i32, data: &[u8]) {
        if !(0..=3).contains(&archive) || file < 0 {
            return;
        }
        let Some(root) = self.persist_dir.as_ref() else {
            return;
        };
        let Some((crc, version)) = self.validation_pair(archive, file) else {
            return;
        };
        if !validate(crc, version, Some(data)) {
            return;
        }
        let dir = root.join(archive.to_string());
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let _ = self.write_persisted_temp(&dir, file, data);
    }

    fn validation_pair(&self, archive: i32, file: i32) -> Option<(i32, i32)> {
        let crc = *self.crcs.get(archive as usize)?.get(file as usize)?;
        let version = *self.versions.get(archive as usize)?.get(file as usize)?;
        Some((crc, version))
    }

    fn write_persisted_temp(&self, dir: &Path, file: i32, data: &[u8]) -> Option<()> {
        static TMP: AtomicU64 = AtomicU64::new(1);
        let path = dir.join(file.to_string());
        let tmp = dir.join(format!(
            ".{file}.{}.{}.tmp",
            std::process::id(),
            TMP.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&tmp, data).ok()?;
        let _ = std::fs::rename(tmp, path);
        Some(())
    }

    pub(crate) fn note_network_complete(&mut self, req: &OnDemandRequest) {
        if let Some(data) = req.data.as_ref() {
            self.persist_completed(req.archive, req.file, data);
        }
        self.saw_network_progress = true;
        self.reconnect_backoff = Duration::ZERO;
    }

    pub(crate) fn apply_reconnect_gate(&mut self) {
        if self.saw_network_progress {
            // Consume progress so only this recovery skips the gate.
            self.saw_network_progress = false;
            self.next_socket_open = Instant::now();
            self.reconnect_backoff = Duration::ZERO;
            return;
        }
        if self.reconnect_backoff.is_zero() {
            self.reconnect_backoff = RECONNECT_BACKOFF_START;
        } else {
            self.reconnect_backoff = self
                .reconnect_backoff
                .saturating_mul(2)
                .min(SOCKET_OPEN_GATE);
        }
        self.next_socket_open = Instant::now() + self.reconnect_backoff;
    }

    pub(crate) fn note_dead_stream(&mut self) {
        if let Some(mut stream) = self.stream.take() {
            stream.close();
        }
        self.part_available = 0;
        self.current = None;
        self.apply_reconnect_gate();
    }

    pub(crate) fn recover_and_resend(&mut self) {
        if self.recovering {
            self.note_dead_stream();
            return;
        }
        self.recovering = true;
        self.note_dead_stream();
        let jobs: Vec<(i32, i32, bool)> = self
            .pending
            .iter()
            .map(|req| (req.archive, req.file, req.urgent))
            .collect();
        for req in &mut self.pending {
            req.cycle = 0;
        }
        for (archive, file, urgent) in jobs {
            self.send(archive, file, urgent);
            if self.stream.is_none() {
                break;
            }
        }
        self.recovering = false;
    }

    pub(crate) fn set_message(&mut self, message: String) {
        if self.message == message {
            return;
        }
        self.message = message;
        self.emit(WorkerMessage::Message(self.message.clone()));
    }

    pub(crate) fn set_fail_count(&mut self, fail_count: i32) {
        if self.fail_count == fail_count {
            return;
        }
        self.fail_count = fail_count;
        self.emit(WorkerMessage::FailCount(fail_count));
    }
}
