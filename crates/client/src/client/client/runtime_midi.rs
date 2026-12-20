// Focused Client implementation slice.
use super::*;

impl Client {
    pub fn run<F: FnMut(&mut Self)>(&mut self, renderer: &mut Renderer, mut on_loop: F) {
        if !self.already_started {
            self.maininit_with_progress(Some(&mut |c, m, p| renderer.draw_progress(c, m, p)));
        }
        let _mouse_recorder = self.shell.start_mouse_recorder();
        while self.shell.state >= 0 {
            if self.shell.state > 0 {
                self.shell.state -= 1;
                if self.shell.state == 0 {
                    self.shell.stop();
                    return;
                }
            }

            if let Some(present) = self.present.as_mut() {
                if !present.poll(&mut self.shell) {
                    self.shell.state = -1;
                }
            }

            let delta = self.shell.begin_frame();
            if delta > 0 {
                thread::sleep(Duration::from_millis(delta as u64));
            }

            while self.shell.count < 256 {
                self.shell.latch_click();
                self.mainloop();
                self.shell.key_queue_read = self.shell.key_queue_write;
                on_loop(self);
                self.shell.count += self.shell.ratio;
            }
            self.shell.count &= 0xff;
            self.shell.end_frame();

            let output = renderer.mainredraw(self);

            if let Some(present) = self.present.as_mut() {
                present.present(output);
            }
        }

        if self.shell.state == -1 {
            self.shell.stop();
        }
    }

    pub fn save_midi(&mut self, data: &[u8], fading: bool) {
        let play_now = !fading
            || !self.midi_playing
            || !self.midi.lock().expect("midi lock poisoned").is_playing();
        if play_now {
            if self.play_midi(data, self.midi_volume, fading) {
                self.fade
                    .lock()
                    .expect("midi fade lock poisoned")
                    .finish_fade(self.midi_volume);
                self.midi_playing = true;
                self.midi_pending = None;
                self.midi_deferred = self
                    .midi
                    .lock()
                    .expect("midi lock poisoned")
                    .awaiting_sound_font();
            }
            // A rejected play keeps the old state: no gain restore, no
            // `midi_playing`, and any held pending swap survives.
        } else {
            self.midi_pending = Some((data.to_vec(), self.midi_volume));
            self.fade
                .lock()
                .expect("midi fade lock poisoned")
                .fade_out();
        }
    }

    pub(crate) fn play_midi(&self, data: &[u8], volume: i32, fading: bool) -> bool {
        let preparer = self.midi.lock().expect("midi lock poisoned").preparer();
        match preparer {
            Some(prepare) => {
                let song = prepare(data);
                self.midi
                    .lock()
                    .expect("midi lock poisoned")
                    .play_prepared(song, volume, fading)
            }
            None => self
                .midi
                .lock()
                .expect("midi lock poisoned")
                .play(data, volume, fading),
        }
    }

    pub fn music_tick(&mut self) {
        if self.midi_deferred {
            self.start_deferred_midi();
        }
        if !self
            .fade
            .lock()
            .expect("midi fade lock poisoned")
            .swap_due()
        {
            return;
        }
        if let Some((data, volume)) = self.midi_pending.take() {
            if self.play_midi(&data, volume, false) {
                self.fade
                    .lock()
                    .expect("midi fade lock poisoned")
                    .finish_fade(volume);
            }
            // A rejected swap-in leaves the fade at the floor: the new song
            // never started, so the old song must not come back at volume.
        }
    }

    pub(crate) fn start_deferred_midi(&mut self) {
        let (start, still_held) = {
            let mut midi = self.midi.lock().expect("midi lock poisoned");
            (midi.take_deferred_start(), midi.awaiting_sound_font())
        };
        self.midi_deferred = still_held;
        if let Some(start) = start {
            let song = start();
            let mut midi = self.midi.lock().expect("midi lock poisoned");
            if !midi.play_prepared(song, self.midi_volume, false) {
                self.midi_playing = false;
            }
            self.midi_deferred = midi.awaiting_sound_font();
        }
    }

    pub fn stop_midi(&mut self) {
        self.midi_fading = false;
        self.fade
            .lock()
            .expect("midi fade lock poisoned")
            .stop_hard();
        self.midi.lock().expect("midi lock poisoned").stop();
        self.midi_pending = None;
        self.midi_playing = false;
        self.midi_deferred = false;
    }

    pub fn set_midi_volume(&mut self, active: bool, volume: i32) {
        self.midi_volume = volume;
        if active {
            self.fade
                .lock()
                .expect("midi fade lock poisoned")
                .set_target_vol(volume);
        }
    }

    pub fn client_var(&mut self, id: i32) {
        let Some(varp) = self.cache.varps.get(id as usize) else {
            return;
        };
        let value = self.var.get(id as usize).copied().unwrap_or(0);
        self.apply_clientcode(varp.clientcode, value);
    }
}
