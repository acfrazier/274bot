// Focused Client implementation slice.
use super::super::*;

impl Client {
    pub(super) fn init_load_on_demand(&mut self, progress: &mut ProgressCb<'_>) -> bool {
        let profile = self.session_profile.clone();
        self.on_demand = match Self::load_on_demand(&self.config, profile.as_deref(), self.revision)
        {
            Ok(on_demand) => on_demand,
            Err(error) => {
                self.error_loading = true;
                self.shell.set_framerate(1);
                self.report_progress(progress, &error, 60);
                return false;
            }
        };
        if !self.init_wait_for_main_music(progress) {
            return false;
        }
        self.init_global_stores();
        true
    }

    fn init_wait_for_main_music(&mut self, progress: &mut ProgressCb<'_>) -> bool {
        // Java 5164-5182: request scape_main on *this* OnDemand (maininit
        // replaces any Client::new worker) and wait remaining()==0 so
        // onDemandLoop → saveMidi fires before anim/model flood. A prior
        // prepare_title request on the discarded worker must not skip this
        // (`midi_song` may already be 0).
        if self.config.lowmem {
            return true;
        }
        if let Some(od) = &mut self.on_demand {
            self.midi_song = 0;
            self.midi_fading = true;
            od.request(2, 0);
        }
        while self.on_demand.as_ref().is_some_and(|od| od.remaining() > 0) {
            // Report each pass (TS 874) so the progress callback pumps
            // the window/audio through the OnDemand wait instead of a
            // silent `thread::sleep` block.
            self.report_progress(progress, "Connecting to update server", 60);
            self.on_demand_loop();
            thread::sleep(Duration::from_millis(100));
            if self.on_demand.as_ref().is_some_and(|od| od.fail_count > 3) {
                self.error_loading = true;
                self.shell.set_framerate(1);
                return false;
            }
        }
        true
    }

    fn init_global_stores(&mut self) {
        // TS maininit 886-888: `AnimFrame.init`/`Model.init` size the
        // process-wide stores from the versionlist before any prefetch.
        // `Model.init` also wires the provider that routes `requestDownload`
        // archive-0 requests back to this OnDemand's worker.
        if let Some(od) = self.on_demand.as_ref() {
            AnimFrame::init(od.get_anim_frame_count());
            if let Some(provider) = od.model_provider() {
                Model::init(od.get_file_count(0), provider);
            }
        }
    }
}
