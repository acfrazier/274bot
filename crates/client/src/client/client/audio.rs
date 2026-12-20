// Focused Client implementation slice.
use super::*;

impl Client {
    pub fn apply_clientcode(&mut self, clientcode: i32, value: i32) {
        match clientcode {
            0 => {}
            1 => self.apply_brightness_clientcode(value),
            3 => self.apply_midi_clientcode(value),
            4 => self.apply_wave_clientcode(value),
            5 => self.one_mouse_button = value,
            6 => self.chat_effects = value,
            8 => {
                self.split_private_chat = value;
                self.redraw_chat = true;
            }
            9 => self.bank_arrange_mode = value,
            _ => {}
        }
    }

    fn apply_brightness_clientcode(&mut self, value: i32) {
        let brightness = match value {
            1 => Some(0.9),
            2 => Some(0.8),
            3 => Some(0.7),
            4 => Some(0.6),
            _ => None,
        };
        if let Some(brightness) = brightness {
            Pix3D::init_colour_table(brightness);
            self.pending_brightness = Some(brightness);
        }
        ObjType::clear_sprite_cache();
        self.redraw_frame = true;
    }

    fn apply_midi_clientcode(&mut self, value: i32) {
        let last_midi_active = self.midi_active;
        let volume = match value {
            0 => Some(0),
            1 => Some(-400),
            2 => Some(-800),
            3 => Some(-1200),
            _ => None,
        };
        if let Some(volume) = volume {
            self.set_midi_volume(self.midi_active, volume);
            self.midi_active = true;
        } else if value == 4 {
            self.midi_active = false;
        }
        if self.midi_active != last_midi_active && !self.config.lowmem {
            self.update_midi_active();
            self.next_music_delay = 0;
        }
    }

    fn update_midi_active(&mut self) {
        if self.midi_active {
            self.midi_song = self.next_midi_song;
            self.midi_fading = true;
            if let Some(od) = &mut self.on_demand {
                od.request(2, self.midi_song);
            }
        } else {
            self.stop_midi();
        }
    }

    fn apply_wave_clientcode(&mut self, value: i32) {
        let volume = match value {
            0 => Some(0),
            1 => Some(-400),
            2 => Some(-800),
            3 => Some(-1200),
            _ => None,
        };
        if let Some(volume) = volume {
            self.wave_volume = volume;
            self.wave_enabled = true;
        } else if value == 4 {
            self.wave_enabled = false;
        }
        if self.wave_enabled {
            self.waves
                .lock()
                .expect("wave playback lock poisoned")
                .set_volume(self.wave_volume);
        }
    }

    pub fn sounds_do_queue(&mut self) {
        self.sounds_do_queue_at(Instant::now());
    }

    pub(crate) fn wave_duration(samples: usize) -> Duration {
        Duration::from_nanos((samples as u64).saturating_mul(1_000_000_000) / 22_050)
    }

    pub(crate) fn wave_ends_later(
        now: Instant,
        new_len: usize,
        last_start: Option<Instant>,
        last_len: usize,
    ) -> bool {
        let Some(last_start) = last_start else {
            return true;
        };
        now.saturating_duration_since(last_start)
            .saturating_add(Self::wave_duration(new_len))
            > Self::wave_duration(last_len)
    }

    pub(crate) fn sounds_do_queue_at(&mut self, now: Instant) {
        let mut wave = 0usize;
        while wave < self.wave_count as usize {
            if self.wave_delay[wave] > 0 {
                self.wave_delay[wave] -= 1;
                wave += 1;
                continue;
            }
            self.process_due_wave(wave, now);
            self.remove_due_wave(wave);
        }
        self.tick_next_music_delay();
    }

    fn process_due_wave(&mut self, wave: usize, now: Instant) {
        let id = self.wave_ids[wave];
        let loops = self.wave_loops[wave];
        if id == self.last_wave_id && loops == self.last_wave_loops {
            self.waves
                .lock()
                .expect("wave playback lock poisoned")
                .replay();
            return;
        }
        let last_start = self.last_wave_start;
        let last_len = self.last_wave_len;
        if let Some(wav) = self.jagfx.generate(id, loops) {
            let end = wav.pos;
            let sample_len = end.saturating_sub(44);
            if Self::wave_ends_later(now, sample_len, last_start, last_len) {
                let samples = Self::wave_samples(wav);
                let old_samples = {
                    let mut playback = self.waves.lock().expect("wave playback lock poisoned");
                    playback.replace(samples)
                };
                drop(old_samples);
                self.last_wave_id = id;
                self.last_wave_loops = loops;
                self.last_wave_start = Some(now);
                self.last_wave_len = sample_len;
            }
        } else if self.revision.spec().reports_synth_errors {
            let report_wave_id = self.synth_error_reporting_enabled_377();
            super::super::outbound_377::event_synth_error_377(&mut self.out, id, report_wave_id);
        }
    }

    fn wave_samples(wav: &Packet) -> Vec<i16> {
        let end = wav.pos;
        let sample_len = end.saturating_sub(44);
        let data = wav.data();
        let mut samples = Vec::with_capacity(sample_len);
        for &b in &data[44..end] {
            samples.push(((b as i16) - 128) << 8);
        }
        samples
    }

    fn remove_due_wave(&mut self, wave: usize) {
        self.wave_count -= 1;
        for i in wave..self.wave_count as usize {
            self.wave_ids[i] = self.wave_ids[i + 1];
            self.wave_loops[i] = self.wave_loops[i + 1];
            self.wave_delay[i] = self.wave_delay[i + 1];
        }
    }

    fn tick_next_music_delay(&mut self) {
        if self.next_music_delay <= 0 {
            return;
        }
        self.next_music_delay -= 20;
        if self.next_music_delay < 0 {
            self.next_music_delay = 0;
        }
        if self.next_music_delay == 0 && self.midi_active && !self.config.lowmem {
            self.midi_song = self.next_midi_song;
            self.midi_fading = true;
            if let Some(od) = &mut self.on_demand {
                od.request(2, self.midi_song);
            }
        }
    }

    pub fn on_demand_loop(&mut self) -> usize {
        let mut done = Vec::new();
        if let Some(od) = &mut self.on_demand {
            od.run(self.ingame);
            while let Some(req) = od.loop_request() {
                done.push(req);
            }
        }
        let n = done.len();
        for req in done {
            let Some(data) = req.data else {
                self.on_demand_request_missing(req.archive);
                continue;
            };
            self.apply_on_demand_request(req.archive, req.file, data);
        }
        n
    }

    fn on_demand_request_missing(&mut self, archive: i32) {
        if archive == 3 {
            self.error_loading = true;
            self.shell.set_framerate(1);
        }
    }

    fn apply_on_demand_request(&mut self, archive: i32, file: i32, data: Vec<u8>) {
        match archive {
            0 => self.apply_model_download(file, &data),
            1 => AnimFrame::unpack(&data),
            2 => {
                if self.midi_song == file {
                    self.save_midi(&data, self.midi_fading);
                }
            }
            3 => self.fill_map_build_square(file, data),
            93 => self.prefetch_map_locations(file, data),
            _ => {}
        }
    }

    fn apply_model_download(&mut self, file: i32, data: &[u8]) {
        Model::unpack(file, Some(data));
        if self
            .on_demand
            .as_ref()
            .is_some_and(|od| od.get_model_use(file) & 0x62 != 0)
        {
            self.redraw_side = true;
        }
    }

    fn prefetch_map_locations(&mut self, file: i32, data: Vec<u8>) {
        if let Some(od) = self.on_demand.as_mut() {
            if od.has_map_loc_file(file) {
                ClientBuild::prefetch_locations(&self.cache, &mut Packet::new(data), od);
            }
        }
    }
}
