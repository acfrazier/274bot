//! Speaker output and the mandatory period fade.
//!
//! `Fade` is the output-gain envelope every build needs (the control plane
//! arms it from `saveMidi`/`stopMidi`/`setMidiVolume`), so it is always
//! compiled. `AudioOut` needs a real audio device and lives behind
//! `feature = "audio"`.

/// One fade tick moves the output 0.25 dB (tinymidipcm.js `fadeStepDb`).
/// The 274 deob exposes only the `midifade` boolean and the `midivol`
/// ladder; the native signlink player's curve is not in the source, so this
/// is a documented TS-proxy for it.
const FADE_STEP_DB: f32 = 0.25;
/// One fade tick per 50 ms (tinymidipcm.js `fadeInterval`).
const FADE_TICK_MS: u64 = 50;
/// The fade-out floor (-36 dB; tinymidipcm.js `fadeEndStep * fadeStepDb`).
const FADE_FLOOR_DB: f32 = -36.0;

const WAVE_SAMPLE_RATE: usize = 22_050;
const MAX_WAVE_SAMPLES: usize = WAVE_SAMPLE_RATE * 20;

/// The one JagFX wave Java's signlink player owns at a time.
///
/// Consumed samples remain in the allocation so `wavereplay` can restart the
/// last successful id/loop pair without regenerating or copying it. The
/// position is only the output device's cursor; Java's replacement deadline
/// stays on the client thread.
pub struct WavePlayback {
    samples: Vec<i16>,
    position: usize,
    gain: f32,
}

impl WavePlayback {
    pub fn new() -> Self {
        Self {
            samples: Vec::new(),
            position: 0,
            gain: 1.0,
        }
    }

    /// Samples that have not yet reached the output device.
    pub fn len(&self) -> usize {
        self.samples.len().saturating_sub(self.position)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> std::slice::Iter<'_, i16> {
        self.samples[self.position.min(self.samples.len())..].iter()
    }

    /// Install new PCM and return the old allocation for the caller to drop
    /// after releasing the audio callback's mutex.
    pub(crate) fn replace(&mut self, mut samples: Vec<i16>) -> Vec<i16> {
        samples.truncate(MAX_WAVE_SAMPLES);
        self.position = 0;
        std::mem::replace(&mut self.samples, samples)
    }

    pub(crate) fn replay(&mut self) {
        self.position = 0;
    }

    /// Finish the current playback without discarding retained PCM, so a
    /// later Java `wavereplay` can still restart it.
    pub(crate) fn stop(&mut self) {
        self.position = self.samples.len();
    }

    /// Java 289 stores `wavevol` in hundredths of a decibel
    /// (`client.java` 7702-7707, 12382-12398). The web client applies the
    /// native setting as `10^(dB/20)` (`audio.js` 59-65; `Client.ts`
    /// 10655-10674).
    pub(crate) fn set_volume(&mut self, wavevol: i32) {
        self.gain = db_to_gain(midivol_to_db(wavevol));
    }

    #[cfg(feature = "audio")]
    fn gain(&self) -> f32 {
        self.gain
    }

    #[cfg(feature = "audio")]
    fn sample(&self, offset: usize) -> i16 {
        self.samples
            .get(self.position.saturating_add(offset))
            .copied()
            .unwrap_or(0)
    }

    #[cfg(feature = "audio")]
    fn advance(&mut self, samples: usize) {
        self.position = self
            .position
            .saturating_add(samples)
            .min(self.samples.len());
    }
}

impl Default for WavePlayback {
    fn default() -> Self {
        Self::new()
    }
}

impl From<Vec<i16>> for WavePlayback {
    fn from(samples: Vec<i16>) -> Self {
        let mut playback = Self::new();
        drop(playback.replace(samples));
        playback
    }
}

/// 274 `midivol` (1/100 dB) → dB, the fade swap-in target.
fn midivol_to_db(midivol: i32) -> f32 {
    midivol as f32 / 100.0
}

/// dB → linear gain (equivalently `10^(midivol/2000)`).
fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// The output-gain envelope: a zone-song change (`saveMidi(fading=true)`)
/// ramps the current song out to the floor; `Client::music_tick` then swaps
/// the pending song in at the `midivol` target (`finish_fade`). Jingles and
/// `stopMidi` hard-cut. There is no fade-in leg — Java's `midifade` is a
/// boolean "fade the outgoing song out", nothing more. `gain()` is the
/// linear multiplier the mixer applies; `step_ms` advances the 0.25 dB /
/// 50 ms ramp from the audio callback clock.
pub struct Fade {
    /// Current output gain in dB; `-inf` after `stop_hard` (gain 0.0).
    db: f32,
    /// Ramp endpoint from `midivol` (`finish_fade`/`set_target_vol`).
    target_db: f32,
    /// A zone-song fade-out is running.
    fading: bool,
    /// Ramping down to the floor (the only direction a fade runs).
    fading_out: bool,
    /// Latched once when the ramp hits the floor; `swap_due` consumes it.
    swap_due: bool,
    /// Milliseconds accumulated toward the next 50 ms fade tick.
    tick_ms: u64,
}

impl Fade {
    /// A fresh fade, open at 0 dB until the control plane arms it.
    pub fn new() -> Self {
        Fade {
            db: 0.0,
            target_db: 0.0,
            fading: false,
            fading_out: false,
            swap_due: false,
            tick_ms: 0,
        }
    }

    /// `saveMidi(fading=true)`: arm a fade-out of the current song. The new
    /// song is held (`Client::midi_pending`) until the ramp hits the floor.
    pub fn fade_out(&mut self) {
        self.fading = true;
        self.fading_out = true;
        self.swap_due = false;
        self.tick_ms = 0;
    }

    /// `saveMidi(fading=false)` / the swap-in: jump the gain to the `midivol`
    /// target and end any fade (Java `midisave` starts the new song at the
    /// current `midivol`, with no fade-in).
    pub fn finish_fade(&mut self, target_midivol: i32) {
        self.target_db = midivol_to_db(target_midivol);
        self.db = self.target_db;
        self.fading = false;
        self.fading_out = false;
        self.swap_due = false;
        self.tick_ms = 0;
    }

    /// `Client::music_tick`: `true` once when the fade-out ramp reached the
    /// floor (-36 dB), clearing the latch.
    pub fn swap_due(&mut self) -> bool {
        std::mem::take(&mut self.swap_due)
    }

    /// `stopMidi()`: hard-cut to silence.
    pub fn stop_hard(&mut self) {
        self.fading = false;
        self.fading_out = false;
        self.db = f32::NEG_INFINITY;
        self.tick_ms = 0;
    }

    /// `setMidiVolume(midivol)`: retarget the ramp; when nothing is ramping
    /// the gain jumps to the new ladder value ("voladjust").
    pub fn set_target_vol(&mut self, midivol: i32) {
        self.target_db = midivol_to_db(midivol);
        if !self.fading {
            self.db = self.target_db;
        }
    }

    /// Linear output multiplier for the mixer (1.0 = unity).
    pub fn gain(&self) -> f32 {
        db_to_gain(self.db)
    }

    /// Advance the fade clock by `ms`; every 50 ms tick moves 0.25 dB.
    pub fn step_ms(&mut self, ms: u64) {
        self.tick_ms += ms;
        while self.tick_ms >= FADE_TICK_MS {
            self.tick_ms -= FADE_TICK_MS;
            if self.fading {
                self.step();
            }
        }
    }

    fn step(&mut self) {
        if self.fading_out {
            self.db = (self.db - FADE_STEP_DB).max(FADE_FLOOR_DB);
            if self.db <= FADE_FLOOR_DB {
                self.fading_out = false;
                self.fading = false;
                self.swap_due = true;
            }
        }
    }
}

impl Default for Fade {
    fn default() -> Self {
        Self::new()
    }
}

/// The cpal speaker: one 22050 Hz stereo stream mixing the rustysynth
/// render (scaled by the shared `Fade`) with the current JagFX wave.
/// Opening fails with `AudioError` and the caller keeps running headless
/// (spec: audio device failure is not fatal).
#[cfg(feature = "audio")]
pub use device::{AudioError, AudioOut};

#[cfg(feature = "audio")]
mod device {
    use std::sync::{Arc, Mutex};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    use crate::sound::Midi;

    use super::{Fade, WavePlayback};

    /// 22050 Hz, the rustysynth/JagFX rate (tinymidipcm.js `sampleRate`).
    const SAMPLE_RATE: u32 = 22050;

    /// The open speaker. Dropping the `Stream` stops the callback.
    pub struct AudioOut {
        _stream: cpal::Stream,
        pub sample_rate: u32,
    }

    /// Why the speaker could not be opened (Task 6 logs and continues).
    #[derive(Debug)]
    pub enum AudioError {
        NoDevice,
        Config(String),
        Build(cpal::Error),
        Play(cpal::Error),
    }

    impl AudioOut {
        /// Open the default output at 22050 Hz stereo. `midi`/`waves`/`fade`
        /// are the shared client state: the callback renders the synth,
        /// steps the fade clock, and advances the current wave's sample cursor.
        pub fn try_open(
            midi: Arc<Mutex<dyn Midi>>,
            waves: Arc<Mutex<WavePlayback>>,
            fade: Arc<Mutex<Fade>>,
        ) -> Result<Self, AudioError> {
            let host = cpal::default_host();
            let device = host.default_output_device().ok_or(AudioError::NoDevice)?;
            // Prefer the 274 rate (rustysynth/JagFX). Many macOS devices
            // reject 22050; fall back to the device default and resample.
            let (config, src_rate, dst_rate) = Self::pick_config(&device)?;
            // A headless client can retain completed PCM while no callback
            // advances it. Never play that stale sound when a speaker opens.
            waves.lock().expect("audio waves lock poisoned").stop();
            let stream = device
                .build_output_stream::<i16, _, _>(
                    config,
                    {
                        // Scratch lives on the stream callback so the
                        // steady-state path never allocates (it only grows
                        // if the device changes its buffer size).
                        let mut scratch: Vec<f32> = Vec::new();
                        move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                            fill_buffer(
                                data,
                                &mut scratch,
                                &midi,
                                &waves,
                                &fade,
                                BufferRates {
                                    source: src_rate,
                                    destination: dst_rate,
                                },
                            );
                        }
                    },
                    |err| eprintln!("audio: output stream error: {err}"),
                    None,
                )
                .map_err(AudioError::Build)?;
            stream.play().map_err(AudioError::Play)?;
            Ok(AudioOut {
                _stream: stream,
                sample_rate: dst_rate,
            })
        }

        fn pick_config(
            device: &cpal::Device,
        ) -> Result<(cpal::StreamConfig, u32, u32), AudioError> {
            if let Ok(cfgs) = device.supported_output_configs() {
                for range in cfgs {
                    if range.channels() >= 2
                        && range.min_sample_rate() <= SAMPLE_RATE
                        && range.max_sample_rate() >= SAMPLE_RATE
                    {
                        let config = cpal::StreamConfig {
                            channels: 2,
                            sample_rate: SAMPLE_RATE,
                            buffer_size: cpal::BufferSize::Default,
                        };
                        return Ok((config, SAMPLE_RATE, SAMPLE_RATE));
                    }
                }
            }
            let supported = device
                .default_output_config()
                .map_err(|e| AudioError::Config(e.to_string()))?;
            let dst = supported.sample_rate();
            let config = cpal::StreamConfig {
                channels: 2,
                sample_rate: dst,
                buffer_size: cpal::BufferSize::Default,
            };
            Ok((config, SAMPLE_RATE, dst))
        }
    }

    impl std::fmt::Display for AudioError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                AudioError::NoDevice => write!(f, "no default output device"),
                AudioError::Config(e) => write!(f, "output config: {e}"),
                AudioError::Build(e) => write!(f, "build output stream: {e}"),
                AudioError::Play(e) => write!(f, "start output stream: {e}"),
            }
        }
    }

    impl std::error::Error for AudioError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            match self {
                AudioError::Build(e) => Some(e),
                AudioError::Play(e) => Some(e),
                AudioError::NoDevice | AudioError::Config(_) => None,
            }
        }
    }

    #[derive(Clone, Copy)]
    struct BufferRates {
        source: u32,
        destination: u32,
    }

    #[derive(Clone, Copy)]
    struct MixSettings {
        gain: f32,
        input_frames: usize,
        output_frames: usize,
        rates: BufferRates,
        wave_gain: f32,
    }

    fn input_frames(out_frames: usize, rates: BufferRates) -> usize {
        if rates.source == rates.destination {
            out_frames
        } else {
            // +1 neighbor for linear interpolation at the last output frame.
            ((out_frames as u64 * rates.source as u64) / rates.destination as u64) as usize + 2
        }
    }

    fn step_fade(fade: &Mutex<Fade>, out_frames: usize, dst_rate: u32) -> f32 {
        let mut fade = fade.lock().expect("audio fade lock poisoned");
        fade.step_ms((out_frames as u64 * 1000) / dst_rate.max(1) as u64);
        fade.gain()
    }

    fn fill_buffer(
        data: &mut [i16],
        scratch: &mut Vec<f32>,
        midi: &Mutex<dyn Midi>,
        waves: &Mutex<WavePlayback>,
        fade: &Mutex<Fade>,
        rates: BufferRates,
    ) {
        let out_frames = data.len() / 2;
        let in_frames = input_frames(out_frames, rates);
        if scratch.len() < in_frames * 2 {
            scratch.resize(in_frames * 2, 0.0);
        }
        // Fade clock follows wall-clock of the output buffer.
        let gain = step_fade(fade, out_frames, rates.destination);
        let (left, rest) = scratch.split_at_mut(in_frames);
        let right = &mut rest[..in_frames];
        {
            let mut midi = midi.lock().expect("audio midi lock poisoned");
            midi.render(left, right);
        }
        let mut waves = waves.lock().expect("audio waves lock poisoned");
        let settings = MixSettings {
            gain,
            input_frames: in_frames,
            output_frames: out_frames,
            rates,
            wave_gain: waves.gain(),
        };
        mix_output(data, &mut waves, left, right, settings);
    }

    fn mix_output(
        data: &mut [i16],
        waves: &mut WavePlayback,
        left: &[f32],
        right: &[f32],
        settings: MixSettings,
    ) {
        if settings.rates.source == settings.rates.destination {
            mix_direct(data, waves, left, right, settings);
        } else {
            mix_resampled(data, waves, left, right, settings);
        }
    }

    fn mix_direct(
        data: &mut [i16],
        waves: &mut WavePlayback,
        left: &[f32],
        right: &[f32],
        settings: MixSettings,
    ) {
        for (frame, out) in data.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let w = waves.sample(frame) as f32 * settings.wave_gain;
            out[0] = (left[frame] * settings.gain * 32767.0 + w).clamp(-32768.0, 32767.0) as i16;
            out[1] = (right[frame] * settings.gain * 32767.0 + w).clamp(-32768.0, 32767.0) as i16;
        }
        waves.advance(settings.output_frames);
    }

    fn mix_resampled(
        data: &mut [i16],
        waves: &mut WavePlayback,
        left: &[f32],
        right: &[f32],
        settings: MixSettings,
    ) {
        let MixSettings {
            gain,
            input_frames: in_frames,
            output_frames: out_frames,
            rates,
            wave_gain,
        } = settings;
        for (frame, out) in data.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let src_pos = frame as f32 * rates.source as f32 / rates.destination as f32;
            let source_index = src_pos as usize;
            let frac = src_pos - source_index as f32;
            let i1 = (source_index + 1).min(in_frames.saturating_sub(1));
            let i = source_index.min(in_frames.saturating_sub(1));
            let l = left[i] * (1.0 - frac) + left[i1] * frac;
            let r = right[i] * (1.0 - frac) + right[i1] * frac;
            let w = waves.sample(source_index) as f32 * wave_gain;
            out[0] = (l * gain * 32767.0 + w).clamp(-32768.0, 32767.0) as i16;
            out[1] = (r * gain * 32767.0 + w).clamp(-32768.0, 32767.0) as i16;
        }
        let source_frames =
            (out_frames as u64 * rates.source as u64 / rates.destination.max(1) as u64) as usize;
        waves.advance(source_frames);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        struct Tone {
            level: f32,
        }

        impl Midi for Tone {
            fn play(&mut self, _data: &[u8], _volume: i32, _fading: bool) -> bool {
                true
            }
            fn stop(&mut self) {}
            fn set_volume(&mut self, _volume: i32) {}
            fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
                for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                    *l = self.level;
                    *r = self.level;
                }
            }
        }

        #[test]
        fn mix_scales_render_by_fade_gain() {
            let fade = Mutex::new(Fade::new());
            fade.lock().unwrap().finish_fade(0); // gain 1.0
            let midi = Mutex::new(Tone { level: 0.5 });
            let waves = Mutex::new(WavePlayback::new());
            let mut data = vec![0i16; 4];
            let mut scratch = Vec::new();
            fill_buffer(
                &mut data,
                &mut scratch,
                &midi,
                &waves,
                &fade,
                BufferRates {
                    source: SAMPLE_RATE,
                    destination: SAMPLE_RATE,
                },
            );
            // Fade gain 1.0 (midivol 0) × 0.5 × 32767 — no extra mix scale.
            assert_eq!(data, vec![16383, 16383, 16383, 16383]);
        }

        #[test]
        fn mix_adds_waves_and_clips() {
            let fade = Mutex::new(Fade::new());
            fade.lock().unwrap().finish_fade(0);
            let midi = Mutex::new(Tone { level: 1.0 });
            let waves = Mutex::new(vec![500i16, -32768i16].into());
            let mut data = vec![0i16; 4];
            let mut scratch = Vec::new();
            fill_buffer(
                &mut data,
                &mut scratch,
                &midi,
                &waves,
                &fade,
                BufferRates {
                    source: SAMPLE_RATE,
                    destination: SAMPLE_RATE,
                },
            );
            // 32767 + 500 clips to 32767; 32767 + (-32768) = -1
            assert_eq!(data, vec![32767, 32767, -1, -1]);
            assert!(
                waves.lock().unwrap().is_empty(),
                "the device callback must advance the playback sample cursor"
            );

            waves.lock().unwrap().replay();
            let mut replayed = vec![0i16; 4];
            fill_buffer(
                &mut replayed,
                &mut scratch,
                &midi,
                &waves,
                &fade,
                BufferRates {
                    source: SAMPLE_RATE,
                    destination: SAMPLE_RATE,
                },
            );
            assert_eq!(replayed, data, "wavereplay must restart retained PCM");
        }

        #[test]
        fn mix_scales_waves_by_clientcode_volume() {
            let fade = Mutex::new(Fade::new());
            fade.lock().unwrap().finish_fade(0);
            let midi = Mutex::new(Tone { level: 0.0 });
            let mut playback: WavePlayback = vec![10_000i16, -10_000i16].into();
            playback.set_volume(-400);
            let waves = Mutex::new(playback);
            let mut data = vec![0i16; 4];
            let mut scratch = Vec::new();

            fill_buffer(
                &mut data,
                &mut scratch,
                &midi,
                &waves,
                &fade,
                BufferRates {
                    source: SAMPLE_RATE,
                    destination: SAMPLE_RATE,
                },
            );

            assert_eq!(data, vec![6309, 6309, -6309, -6309]);
        }

        #[test]
        fn stop_hard_zeroes_midi_output() {
            let fade = Mutex::new(Fade::new());
            fade.lock().unwrap().finish_fade(0);
            fade.lock().unwrap().stop_hard();
            let midi = Mutex::new(Tone { level: 1.0 });
            let waves = Mutex::new(vec![1000i16; 2].into());
            let mut data = vec![0i16; 4];
            let mut scratch = Vec::new();
            fill_buffer(
                &mut data,
                &mut scratch,
                &midi,
                &waves,
                &fade,
                BufferRates {
                    source: SAMPLE_RATE,
                    destination: SAMPLE_RATE,
                },
            );
            // waves still mix; the synth path is muted
            assert_eq!(data, vec![1000, 1000, 1000, 1000]);
        }
    }
}
