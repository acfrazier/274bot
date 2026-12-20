use super::store::gunzip;
use super::*;

impl OnDemand {
    /// `getFileCount(archive)`.
    pub fn get_file_count(&self, archive: i32) -> i32 {
        self.tables.versions[archive as usize].len() as i32
    }

    /// A `'static` handle for `Model.init`'s provider hook (`None` for
    /// `new_unconnected`, which has no worker to send to).
    pub fn model_provider(&self) -> Option<Box<dyn ModelProvider + Send>> {
        self.tx.as_ref().map(|tx| {
            Box::new(ModelProviderHandle { tx: tx.clone() }) as Box<dyn ModelProvider + Send>
        })
    }

    /// `getAnimFrameCount()`.
    pub fn get_anim_frame_count(&self) -> i32 {
        self.tables.anim_frame_index.len() as i32
    }

    /// `getMapFile(x, z, type)`: the land (type 0) or location (type 1) file
    /// id for the square, or -1 when the map index has no entry.
    pub fn get_map_file(&self, x: i32, z: i32, ty: i32) -> i32 {
        let map = (x << 8) + z;
        for i in 0..self.tables.map_index.len() {
            if self.tables.map_index[i] == map {
                return if ty == 0 {
                    self.tables.map_land[i]
                } else {
                    self.tables.map_loc[i]
                };
            }
        }
        -1
    }

    /// `prefetchMaps(members)`.
    pub fn prefetch_maps(&mut self, members: bool) {
        for i in 0..self.tables.map_index.len() {
            if members || self.tables.map_free[i] != 0 {
                self.prefetch_priority(3, self.tables.map_loc[i], 2);
                self.prefetch_priority(3, self.tables.map_land[i], 2);
            }
        }
    }

    /// `hasMapLocFile(file)`.
    pub fn has_map_loc_file(&self, file: i32) -> bool {
        self.tables.map_loc.contains(&file)
    }

    /// `getModelUse(id)`.
    pub fn get_model_use(&self, id: i32) -> i32 {
        self.tables.model_use[id as usize] & 0xFF
    }

    /// Java `Client.maininit` (5251-5277) `getModelUse` bits to a prefetch
    /// priority: the first matching bit in the 8/0x20/0x10/0x40/0x80/2/4
    /// ladder wins, then `& 1` overrides everything with 3.
    pub fn model_use_priority(use_bits: i32) -> i32 {
        if use_bits & 0x1 != 0 {
            return 3;
        }
        for (mask, priority) in [
            (0x8, 10),
            (0x20, 9),
            (0x10, 8),
            (0x40, 7),
            (0x80, 6),
            (0x2, 5),
            (0x4, 4),
        ] {
            if use_bits & mask != 0 {
                return priority;
            }
        }
        0
    }

    /// `isMidiJingle(id)`.
    pub fn is_midi_jingle(&self, id: i32) -> bool {
        self.tables.midi_jingle.get(id as usize).copied() == Some(1)
    }

    /// Java `Client.maininit` 5206-5210: urgent `request` of models whose
    /// `getModelUse & 1` bit is set. The red loading bar waits
    /// `remaining()==0` on this set only.
    pub fn request_in_use_models(&mut self) {
        let n = self.get_file_count(0);
        for i in 0..n {
            if self.get_model_use(i) & 1 != 0 {
                self.request(0, i);
            }
        }
    }

    /// Request **every** model (archive 0), not just the `model_use & 1`
    /// "in-use" subset. The bot host unpacks the whole 2004 cache on boot,
    /// so any model a random event (the Maze), an on-demand map, or a
    /// script later needs is already fetched — `Model::load` never misses
    /// because a loc was placed before its model arrived.
    pub fn request_all_models(&mut self) {
        let n = self.get_file_count(0);
        for i in 0..n {
            self.request(0, i);
        }
    }

    /// Unpack every model present in the local file store (idx1) directly —
    /// no OnDemand/server round-trip. The bot host's cache is complete, so a
    /// random-event model (the Maze walls) is available at boot and
    /// `Model::load` never misses because a loc was placed before its model
    /// arrived. Returns the number of models unpacked.
    pub fn unpack_models_from_cache(&self, cache_dir: &str) -> usize {
        let n = self.get_file_count(0);
        let mut count = 0;
        for i in 0..n {
            if let Some(data) = cache_read(cache_dir, 1, i) {
                // The store keeps gzip + a 2-byte version trailer, exactly
                // what `loop_request` strips before handing to `Model::unpack`.
                let body = if data.len() >= 2 {
                    &data[..data.len() - 2]
                } else {
                    &data
                };
                let raw = gunzip(body);
                crate::dash3d::Model::unpack(i, Some(raw.as_slice()));
                count += 1;
            }
        }
        count
    }

    /// Java `Client.maininit` 5251-5285: `prefetchPriority` the rest of the
    /// models, then maps, then midi jingles. These are not in `remaining()`
    /// — OnDemand downloads them after title, and `onDemand.message`
    /// becomes `"Loading extra files - x%"` under the login buttons.
    pub fn prefetch_extra_files(&mut self, mode: PrefetchMode) {
        let n = self.get_file_count(0);
        for i in 0..n {
            let priority = Self::model_use_priority(self.get_model_use(i));
            if priority != 0 {
                self.prefetch_priority(0, i, priority);
            }
        }
        self.prefetch_maps(mode.members);
        if !mode.lowmem {
            let midi = self.get_file_count(2);
            for i in 1..midi {
                if self.is_midi_jingle(i) {
                    self.prefetch_priority(2, i, 1);
                }
            }
        }
    }

    /// `prefetchPriority(archive, file, priority)` — forwarded to the worker,
    /// which validates against the local cache before raising the priority
    /// (Java does the same read on its thread).
    pub fn prefetch_priority(&mut self, archive: i32, file: i32, priority: i32) {
        self.want_file(archive, file);
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::PrefetchPriority {
                archive,
                file,
                priority,
            });
        }
    }

    /// `clearPrefetches()`.
    pub fn clear_prefetches(&mut self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::ClearPrefetches);
        }
    }

    /// `prefetch(archive, file)`.
    pub fn prefetch(&mut self, archive: i32, file: i32) {
        self.want_file(archive, file);
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::Prefetch { archive, file });
        }
    }

    /// `request(archive, file)`: guard against invalid files, dedupe against
    /// the `requests` list, queue the request, and tell the worker. Without a
    /// versionlist (`new_unconnected`) the guard is skipped.
    pub fn request(&mut self, archive: i32, file: i32) {
        if self.has_tables && !self.valid_file(archive, file) {
            return;
        }
        if self.find_request_id(archive, file).is_some() {
            return;
        }
        self.want_file(archive, file);
        let id = self.arena.alloc(OnDemandRequest::new(archive, file));
        self.requests.push(&mut self.arena, id);
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerCommand::Request { archive, file });
        }
    }

    /// `remaining()`: outstanding requests, counted on the `requests` list as
    /// Java/TS do (includes in-flight requests until `loop_request` pops).
    pub fn remaining(&self) -> usize {
        self.requests.size(&self.arena)
    }

    /// Pop a completed request. Wire/store payloads lose their two-byte
    /// version trailer and are gunzipped; verified snapshot maps are already
    /// decoded and pass through without recompression or trailer stripping.
    pub fn loop_request(&mut self) -> Option<OnDemandRequest> {
        let mut req = self.pop_completed_raw()?;
        if !req.decoded {
            if let Some(data) = req.data.take() {
                let body = if data.len() >= 2 {
                    &data[..data.len() - 2]
                } else {
                    &data
                };
                req.data = Some(gunzip(body));
            }
            req.decoded = true;
        }
        Some(req)
    }

    /// Pop one completed request with its **raw** payload (gzip + the 2-byte
    /// version trailer, exactly as the wire/store carry it) and unlink it from
    /// `requests`. Cold cache preparation needs the raw bytes to run
    /// `validate` against the versionlist crc/version tables before gunzipping.
    pub(crate) fn pop_completed_raw(&mut self) -> Option<OnDemandRequest> {
        let req = self.completed.pop_front()?;
        if let Some(id) = self.find_request_id(req.archive, req.file) {
            self.arena.unlink2(id);
            self.arena.take(id);
        }
        Some(req)
    }

    /// Version/CRC table entries for `(archive, file)`, or `None` when the
    /// tables do not cover the file. `OnDemand.validate` arguments.
    pub(crate) fn version_crc(&self, archive: i32, file: i32) -> Option<(i32, i32)> {
        if archive < 0 || file < 0 {
            return None;
        }
        let version = *self
            .tables
            .versions
            .get(archive as usize)?
            .get(file as usize)?;
        let crc = *self.tables.crcs.get(archive as usize)?.get(file as usize)?;
        Some((version, crc))
    }
}
