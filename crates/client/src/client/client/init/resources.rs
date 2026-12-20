// Focused Client implementation slice.
use super::super::*;

const JAG_FETCH: [(&str, &str, usize, i32); 8] = [
    ("title screen", "title", 1, 25),
    ("config", "config", 2, 30),
    ("interface", "interface", 3, 35),
    ("2d graphics", "media", 4, 40),
    ("textures", "textures", 6, 45),
    ("chat system", "wordenc", 7, 50),
    ("sound effects", "sounds", 8, 55),
    ("update list", "versionlist", 5, 60),
];

impl Client {
    pub(super) fn init_fetch_resources(&mut self, progress: &mut ProgressCb<'_>) -> bool {
        // TS maininit fetch order/progress: title 25, config 30, interface
        // 35, media 40, textures 45, wordenc 50, sounds 55, versionlist 60
        // (checksum slots 1-8 of `JAG_FILES`). `wordenc` is fetched and
        // persisted; `WordFilter.unpack` reads it back after load_cache.
        let jag_checksum = self.jag_checksum;
        for (display, filename, index, pct) in JAG_FETCH {
            if self
                .fetch_jag_file(progress, display, pct, filename, index, &jag_checksum)
                .is_none()
            {
                if self.shell.state == -2 {
                    return false;
                }
                self.error_loading = true;
            }
        }
        true
    }

    pub(super) fn init_load_cache(&mut self) {
        // Unpack config/interface from the files now on disk (`load_cache`
        // reads the same persisted paths `get_jag_file` wrote). A missing or
        // invalid config jag is `Err` → `errorLoading`. Skipped when the
        // cache was injected already-unpacked via `from_shared`: the host
        // unpacked once per `cache_dir`, the shared `Arc<Cache>` is current,
        // and re-unpacking would throw it away. `Client::new` (marker false)
        // still re-unpacks after the fresh jag fetch — that unpack is
        // intentional and must not be skipped.
        if self.cache_from_shared {
            return;
        }
        let cache_dir = self.session_cache_dir();
        match Self::load_cache_revision(&cache_dir, self.config.lowmem, self.revision) {
            Ok((cache, ifaces, ifaces_mut)) => {
                self.cache = Arc::new(cache);
                self.ifaces = Arc::new(ifaces);
                self.ifaces_mut = Arc::new(ifaces_mut);
            }
            Err(()) => {
                self.error_loading = true;
                self.shell.set_framerate(1);
            }
        }
    }

    pub(super) fn init_load_resources(&mut self) {
        // TS 1168-1171: unpack sounds.dat after the jag is on disk.
        if !self.config.lowmem {
            self.jagfx = Self::unpack_jagfx(&self.session_cache_dir(), false, self.revision);
        }
        // Java unpacks textures during maininit (progress 45) before any
        // scene build. Unheaded slots never run `prepare_game`, so bake
        // the averages the sim's `finish_build` reads for overlay rgb.
        self.load_tex_averages();
        // TS maininit 1236 `WordFilter.unpack(wordenc)`: read the jag the
        // fetch persisted. A missing or corrupt file is skipped — the
        // filter stays identity and maininit must not fail. `unpack` is
        // idempotent (OnceLock), so repeated maininit calls are no-ops.
        let wordenc_path = format!("{}/wordenc", self.session_cache_dir());
        if let Ok(bytes) = std::fs::read(&wordenc_path) {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                WordFilter::unpack(&JagFile::new(bytes))
            }));
        }
    }
}
