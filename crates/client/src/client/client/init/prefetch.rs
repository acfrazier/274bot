// Focused Client implementation slice.
use super::super::*;
use crate::io::PrefetchMode;

impl Client {
    pub(super) fn init_prefetch(&mut self, progress: &mut ProgressCb<'_>, snapshot_loaded: bool) {
        // TS anim/model prefetch (893-960): request every anim, then the
        // in-use models, draining with `on_demand_loop` until the request
        // lists empty. Skipped when OnDemand is `None` (no versionlist —
        // the dummy-file tests) or when the snapshot already injected them.
        if self.on_demand.is_none() {
            return;
        }
        if !snapshot_loaded {
            self.init_prefetch_anim_models(progress);
        }
        self.init_prefetch_maps(progress);
        if !snapshot_loaded {
            self.init_prefetch_extra(progress);
        }
    }

    fn init_prefetch_anim_models(&mut self, progress: &mut ProgressCb<'_>) {
        self.report_progress(progress, "Requesting animations", 65);
        let on_demand = self.prefetch_on_demand();
        let anim_count = on_demand.get_file_count(1);
        for i in 0..anim_count {
            on_demand.request(1, i);
        }
        while self.prefetch_on_demand().remaining() > 0 {
            let done = anim_count - self.prefetch_on_demand().remaining() as i32;
            // Report every pass (not only on progress): the callback pumps
            // the window/audio, so a prefetch stall cannot beachball the headed client.
            self.report_progress(
                progress,
                &format!("Loading animations - {}%", (done * 100) / anim_count),
                65,
            );
            self.on_demand_loop();
            thread::sleep(Duration::from_millis(100));
        }
        self.init_prefetch_models(progress);
    }

    fn init_prefetch_models(&mut self, progress: &mut ProgressCb<'_>) {
        self.report_progress(progress, "Requesting models", 70);
        // Java 5206-5210: remaining()==0 only for `getModelUse & 1`.
        // Other use bits + maps + midi jingles are prefetchPriority
        // after the bar (5251-5285). Title `titleScreenDraw` plots
        // `onDemand.message` ("Loading extra files - x%") under the
        // two login buttons while those drain (Java 3927, colour
        // 7711145). Live-verify used to urgent-request every
        // `priority != 0` model on the bar; that skipped the title
        // extra-files pass and made startup slower than Java.
        let on_demand = self.prefetch_on_demand();
        on_demand.request_all_models();
        let model_total = on_demand.remaining() as i32;
        while self.prefetch_on_demand().remaining() > 0 {
            let done = model_total - self.prefetch_on_demand().remaining() as i32;
            self.report_progress(
                progress,
                &format!("Loading models - {}%", (done * 100) / model_total.max(1)),
                70,
            );
            self.on_demand_loop();
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn init_prefetch_maps(&mut self, progress: &mut ProgressCb<'_>) {
        // Java `Client.java:5224-5250`: urgent Lumbridge starter maps,
        // waited on the loading bar (`remaining() == 0`) before title.
        self.report_progress(progress, "Requesting maps", 75);
        const LUMBRIDGE_SQUARES: [(i32, i32); 6] =
            [(47, 48), (48, 48), (49, 48), (47, 47), (48, 47), (48, 148)];
        let on_demand = self.prefetch_on_demand();
        for (x, z) in LUMBRIDGE_SQUARES {
            for ty in [0, 1] {
                let file = on_demand.get_map_file(x, z, ty);
                if file != -1 {
                    on_demand.request(3, file);
                }
            }
        }
        let map_total = on_demand.remaining() as i32;
        while self.prefetch_on_demand().remaining() > 0 {
            let done = map_total - self.prefetch_on_demand().remaining() as i32;
            self.report_progress(
                progress,
                &format!("Loading maps - {}%", (done * 100) / map_total.max(1)),
                75,
            );
            self.on_demand_loop();
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn init_prefetch_extra(&mut self, progress: &mut ProgressCb<'_>) {
        // Snapshot already injected every model/anim. Prefetching the
        // rest of the map archive on every slot is ~15 MB × N clients
        // sitting in OnDemand worker queues (skip-paint heads still
        // paid it). Lumbridge urgent maps above are enough to scene 2.
        let members = self.config.members;
        let lowmem = self.config.lowmem;
        self.prefetch_on_demand()
            .prefetch_extra_files(PrefetchMode { members, lowmem });
        // Prefetch is not in remaining(). Cache-hit extra models post
        // Completed on the worker; drain them so CLI login (no title
        // extra-files window) still unpacks before the first frame.
        let started = Instant::now();
        let deadline = started + Duration::from_secs(2);
        let mut idle = 0;
        while Instant::now() < deadline {
            self.report_progress(progress, "Loading extra files", 70);
            let n = self.on_demand_loop();
            if n == 0 {
                idle += 1;
            } else {
                idle = 0;
            }
            if idle >= 5 && started.elapsed() > Duration::from_millis(150) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}
