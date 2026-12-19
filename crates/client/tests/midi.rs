#[path = "common/isolation.rs"]
mod isolation;

use client::sound::{Midi, NullMidi};

#[test]
fn null_midi_swallows_play() {
    let mut m = NullMidi;
    m.play(&[0, 1, 2], 0, true);
    m.set_volume(-400);
    m.stop();
}

fn client() -> isolation::IsolatedClient {
    isolation::IsolatedClient::with_default_config(client::client::ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: String::new(),
        members: true,
        lowmem: false,
    })
}

#[test]
fn clientcode3_volume_ladder() {
    let mut c = client();
    c.apply_clientcode(3, 0);
    assert!(c.midi_active);
    assert_eq!(c.midi_volume, 0);
    c.apply_clientcode(3, 1);
    assert_eq!(c.midi_volume, -400);
    c.apply_clientcode(3, 2);
    assert_eq!(c.midi_volume, -800);
    c.apply_clientcode(3, 3);
    assert_eq!(c.midi_volume, -1200);
    c.apply_clientcode(3, 4);
    assert!(!c.midi_active);
}

#[test]
fn clientcode3_mute_stops_and_unmute_requests_next_song() {
    let mut c = client();
    c.next_midi_song = 42;

    // mute: stopMidi clears the fade flag
    c.apply_clientcode(3, 4);
    assert!(!c.midi_active);
    assert!(!c.midi_fading);

    // unmute: re-request nextMidiSong like Java/TS (onDemand is None here,
    // but the midiSong/fading state must be re-armed)
    c.apply_clientcode(3, 1);
    assert!(c.midi_active);
    assert_eq!(c.midi_song, 42);
    assert!(c.midi_fading);
    assert_eq!(c.midi_volume, -400);

    // same-value clientcode does not re-trigger (midiSong untouched)
    c.midi_song = 7;
    c.apply_clientcode(3, 1);
    assert_eq!(c.midi_song, 7);
}

#[test]
fn save_and_stop_midi_feed_the_backend() {
    let mut c = client();
    c.save_midi(&[0, 1, 2], true);
    assert!(c.midi_fading);
    c.stop_midi();
    assert!(!c.midi_fading);
    // midi_volume rides along with saveMidi like signlink midivol
    c.midi_volume = -800;
    c.save_midi(&[3, 4], false);
    assert_eq!(c.midi_volume, -800);
}

#[test]
fn logout_stops_midi_and_resets_song_state() {
    let mut c = client();
    c.midi_song = 5;
    c.next_midi_song = 6;
    c.next_music_delay = 100;
    c.midi_fading = true;
    c.logout();
    assert!(!c.midi_fading);
    assert_eq!(c.midi_song, -1);
    assert_eq!(c.next_midi_song, -1);
    assert_eq!(c.next_music_delay, 0);
}

/// Java `gameLoop` calls `soundsDoQueue` (9461 / TS 2193). Without that
/// call SYNTH_SOUND queues forever and teleports are silent.
/// `--cache` / maininit must unpack `sounds.dat` into JagFX (TS 1168-1171).
#[test]
fn client_new_unpacks_sounds_jag() {
    let cache = client::cache_dir().display().to_string();
    if !std::path::Path::new(&cache).join("sounds").is_file() {
        eprintln!("SKIP client_new_unpacks_sounds_jag: local engine sounds pack is missing");
        return;
    }
    let c = isolation::IsolatedClient::with_config_preserving_cache(
        client::client::ClientConfig {
            host: "127.0.0.1".into(),
            port: 43594,
            cache_dir: cache,
            members: true,
            lowmem: false,
        },
        client::client::ClientRevision::R274,
        None,
    );
    assert!(
        c.jagfx.synth.iter().any(|s| s.is_some()),
        "sounds.dat must populate JagFX"
    );
}

#[test]
fn game_loop_drains_synth_sound_queue() {
    let mut c = client();
    c.ingame = true;
    c.wave_ids[0] = 1;
    c.wave_loops[0] = 1;
    c.wave_delay[0] = 0;
    c.wave_count = 1;
    c.game_loop();
    assert_eq!(c.wave_count, 0);
}

#[test]
fn synth_sound_queue_drains_through_jagfx() {
    let mut c = client();
    c.wave_ids[0] = 1;
    c.wave_loops[0] = 1;
    c.wave_delay[0] = 0;
    c.wave_count = 1;
    c.sounds_do_queue();
    assert_eq!(c.wave_count, 0);
}

#[test]
fn synth_sound_queue_pushes_pcm_not_drops() {
    let mut c = client();
    let mut p = client::io::Packet::new(JAGFX_FIXTURE.to_vec());
    c.jagfx.init(&mut p);
    c.wave_ids[0] = 882;
    c.wave_loops[0] = 1;
    c.wave_delay[0] = 0;
    c.wave_count = 1;
    c.sounds_do_queue();
    assert_eq!(c.wave_count, 0);
    let queue = c.waves.lock().unwrap();
    // generate() leaves pos at 44 (header) + 771 PCM bytes
    assert_eq!(queue.len(), 771);
    assert!(
        queue.iter().any(|&s| s != 0),
        "fixture sound must be audible"
    );
}

#[test]
fn jagfx_init_and_generate_from_engine_sounds() {
    let pack = client::engine_dir().join("data/pack/client/sounds");
    if !pack.is_file() {
        eprintln!(
            "SKIP jagfx_init_and_generate_from_engine_sounds: local engine sounds pack is missing"
        );
        return;
    }
    let bytes = std::fs::read(pack).expect("present engine sounds pack must be readable");
    let jag = client::io::JagFile::new(bytes);
    let sounds_dat = jag
        .read("sounds.dat")
        .expect("present engine sounds pack must contain sounds.dat");

    let mut fx = client::sound::JagFX::default();
    let mut p = client::io::Packet::new(sounds_dat);
    fx.init(&mut p);

    let first_id = fx.synth.iter().position(|s| s.is_some()).unwrap_or(0) as i32;
    let wave = fx.generate(first_id, 1).expect("first sound in table");
    assert_eq!(&wave.data()[..4], b"RIFF");
    assert_eq!(&wave.data()[8..12], b"WAVE");
    assert_eq!(&wave.data()[36..40], b"data");
    // WAV data is 8-bit PCM at 22050 Hz (LE int32 at offset 24)
    assert_eq!(wave.data()[22], 1);
    assert_eq!(
        u32::from_le_bytes(wave.data()[24..28].try_into().unwrap()),
        22050
    );
    assert!(wave.pos > 44);

    // looped generation must not panic and stays a valid header
    let wave2 = fx.generate(first_id, 3).expect("loop-capable sound");
    assert_eq!(&wave2.data()[..4], b"RIFF");
}

/// A `sounds.dat` slice with one sound (id 882) plus the 65535 terminator,
/// cut from the 274 engine pack. Decoded output was cross-checked byte-for-
/// byte against the client-ts `JagFX.ts`/`Tone.ts` reference (with a seeded
/// `Math.random` noise table), so this pins the whole synth chain hermetically.
const JAGFX_FIXTURE: &[u8] = &[
    0x03, 0x72, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x17, 0x70, 0x04, 0x00, 0x00, 0xee,
    0x98, 0x5a, 0x79, 0xb6, 0x46, 0xbf, 0x79, 0xab, 0x03, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x64, 0x05, 0x00, 0x00, 0xef, 0x9e, 0x47, 0x89, 0xc1, 0x8a, 0x6a,
    0x9b, 0x54, 0xfe, 0xd3, 0xd0, 0x02, 0x0d, 0xff, 0xff, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x64, 0x05, 0x00, 0x00, 0x80, 0x00, 0x3f, 0xff, 0x80, 0x00, 0x7f, 0xfe,
    0x80, 0x00, 0xbf, 0xfd, 0x80, 0x00, 0xff, 0xff, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x64, 0x05, 0x00, 0x00, 0x80, 0x00, 0x3f, 0xff, 0x80, 0x00, 0x7f, 0xfe, 0x80, 0x00,
    0xbf, 0xfd, 0x80, 0x00, 0xff, 0xff, 0x80, 0x00, 0x00, 0x80, 0x96, 0xc0, 0x78, 0x00, 0x64, 0x40,
    0x00, 0x64, 0xc0, 0xf0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x23, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff,
];

fn wave_queue_client() -> isolation::IsolatedClient {
    let mut c = client();
    c.jagfx
        .init(&mut client::io::Packet::new(JAGFX_FIXTURE.to_vec()));
    let mut longer = c.jagfx.synth[882].clone().expect("sound 882 in fixture");
    for tone in longer.tones.iter_mut().flatten() {
        tone.length = tone.length.saturating_mul(2);
    }
    std::sync::Arc::make_mut(&mut c.jagfx.synth)[883] = Some(longer);
    c
}

fn generated_wave_samples(c: &mut client::client::Client, id: i32, loops: i32) -> usize {
    c.jagfx
        .generate(id, loops)
        .expect("fixture sound")
        .pos
        .saturating_sub(44)
}

fn enqueue_wave(c: &mut client::client::Client, id: i32, loops: i32, delay: i32) {
    let slot = c.wave_count as usize;
    c.wave_ids[slot] = id;
    c.wave_loops[slot] = loops;
    c.wave_delay[slot] = delay;
    c.wave_count += 1;
}

fn queued_wave_samples(c: &client::client::Client) -> usize {
    c.waves.lock().expect("mutex is not poisoned").len()
}

#[test]
fn due_wave_that_ends_later_replaces_current_wave() {
    let mut c = wave_queue_client();
    let short_len = generated_wave_samples(&mut c, 882, 1);
    let long_len = generated_wave_samples(&mut c, 883, 1);
    assert!(long_len > short_len);

    enqueue_wave(&mut c, 882, 1, 0);
    c.sounds_do_queue();
    assert_eq!(queued_wave_samples(&c), short_len);

    enqueue_wave(&mut c, 883, 1, 0);
    c.sounds_do_queue();
    assert_eq!(
        queued_wave_samples(&c),
        long_len,
        "the later-ending wave must cut off and replace the current wave"
    );
}

#[test]
fn due_wave_that_ends_earlier_is_dropped() {
    let mut c = wave_queue_client();
    let long_len = generated_wave_samples(&mut c, 883, 1);

    enqueue_wave(&mut c, 883, 1, 0);
    c.sounds_do_queue();
    enqueue_wave(&mut c, 882, 1, 0);
    c.sounds_do_queue();

    assert_eq!(
        queued_wave_samples(&c),
        long_len,
        "a wave ending before the current wave must not queue behind it"
    );
}

#[test]
fn same_wave_id_and_loops_replays_instead_of_appending() {
    let mut c = wave_queue_client();
    let wave_len = generated_wave_samples(&mut c, 882, 1);

    enqueue_wave(&mut c, 882, 1, 0);
    c.sounds_do_queue();
    enqueue_wave(&mut c, 882, 1, 0);
    c.sounds_do_queue();

    assert_eq!(
        queued_wave_samples(&c),
        wave_len,
        "replay must restart the current wave instead of queueing another copy"
    );
}

#[test]
fn delayed_wave_waits_for_every_delay_tick() {
    let mut c = wave_queue_client();
    let wave_len = generated_wave_samples(&mut c, 882, 1);
    enqueue_wave(&mut c, 882, 1, 2);

    for delay in [1, 0] {
        c.sounds_do_queue();
        assert_eq!(c.wave_count, 1);
        assert_eq!(c.wave_delay[0], delay);
        assert_eq!(queued_wave_samples(&c), 0);
    }

    c.sounds_do_queue();
    assert_eq!(c.wave_count, 0);
    assert_eq!(queued_wave_samples(&c), wave_len);
}

/// FNV-1a 64: golden checksum of the generated WAV bytes.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[test]
fn jagfx_fixture_matches_ts_reference() {
    let mut fx = client::sound::JagFX::default();
    let mut p = client::io::Packet::new(JAGFX_FIXTURE.to_vec());
    fx.init(&mut p);
    assert!(fx.synth[882].is_some());

    for loops in [1, 3] {
        let wave = fx.generate(882, loops).expect("sound 882 in fixture");
        assert_eq!(wave.pos, 815);
        // golden from client-ts (seeded noise table), byte-identical
        assert_eq!(fnv1a64(&wave.data()[..wave.pos]), 0x1750_1084_4d34_2967);
    }
}

#[cfg(feature = "audio")]
mod rusty {
    use client::sound::{Midi, RustyMidi};

    /// Fifty Clients construct a midi backend. Loading the SF2 + rustysynth
    /// sequencer at `new` is ~50–80 MB each and is why a headless 50-bot
    /// panel sat at 4 GB. Spawn must stay silent until `play`.
    #[test]
    fn new_does_not_load_soundfont() {
        let cache = client::engine_dir().join("data/pack/client");
        let m = RustyMidi::new(&cache.display().to_string());
        assert!(
            !m.has_sound_font(),
            "RustyMidi::new must not construct a synthesizer"
        );
    }

    #[test]
    fn no_font_stays_silent() {
        let mut m = RustyMidi::new("/nonexistent");
        // truncated midi: parse fails inside play and stays silent
        m.play(&[0x4d, 0x54, 0x68, 0x64], -400, true);
        assert!(!m.is_playing(), "a truncated song must not start");
        m.set_volume(-1200); // documented no-op; gain lives on the Fade

        // One second, like the mixer's zero-initialised scratch buffers.
        let (mut left, mut right) = (vec![0f32; 22050], vec![0f32; 22050]);
        m.render(&mut left, &mut right);
        assert!(
            left.iter().chain(&right).all(|s| *s == 0.0),
            "nothing playing must render silence"
        );
        m.stop();
        m.render(&mut left, &mut right);
        assert!(
            left.iter().chain(&right).all(|s| *s == 0.0),
            "a stopped backend must render silence"
        );
    }

    /// The off-lock path (`preparer` + `play_prepared`, what `save_midi`
    /// uses) keeps `play`'s contract: a rejected file returns false and
    /// leaves the running song alone, a good one starts and is the one
    /// rendered afterwards.
    #[test]
    fn prepared_play_rejects_garbage_and_keeps_the_running_song() {
        let engine = client::engine_dir();
        let font = engine.join("public/client/SCC1_Florestan.sf2");
        let song_path = client::content_dir().join("songs/scape main.mid");
        if !song_path.is_file() {
            eprintln!("SKIP prepared_play_rejects_garbage_and_keeps_the_running_song: local MIDI song is missing");
            return;
        }
        let song = std::fs::read(&song_path).expect("present local MIDI song must be readable");
        if !font.is_file() {
            eprintln!("SKIP prepared_play_rejects_garbage_and_keeps_the_running_song: engine soundfont is missing");
            return;
        }
        let mut m = RustyMidi::with_sound_font(&font.display().to_string())
            .expect("present engine soundfont must load");
        let prepare = m.preparer().expect("RustyMidi prepares off the lock");
        assert!(m.play_prepared(prepare(&song), 0, true));
        assert!(m.is_playing());

        let prepare = m.preparer().expect("RustyMidi prepares off the lock");
        assert!(
            !m.play_prepared(prepare(&[0x4d, 0x54, 0x68, 0x64]), 0, true),
            "a truncated file must be rejected"
        );
        assert!(
            m.is_playing(),
            "a rejected song must not stop the current one"
        );
        let (mut left, mut right) = (vec![0f32; 22050], vec![0f32; 22050]);
        m.render(&mut left, &mut right);
        assert!(left.iter().any(|s| s.abs() > 0.01));
    }

    /// Clip guard for the scape_main symptom: render the real title song
    /// through the engine soundfont at full volume (fade gain 1.0) and
    /// assert no sample reaches the i16 rail (`max(|i16|) < 32767`). It
    /// prints a skip reason when engine assets are absent, like
    /// `jagfx_init_and_generate_from_engine_sounds`. rustysynth's reverb/chorus
    /// are disabled in the backend (274 has no effects buses), so this pins
    /// the whole chain: regressions that push the mix toward the rail are caught.
    #[test]
    fn scape_main_render_stays_below_i16_rail() {
        let engine = client::engine_dir();
        let font = engine.join("public/client/SCC1_Florestan.sf2");
        let song = client::content_dir().join("songs/scape main.mid");
        if !font.is_file() {
            eprintln!("SKIP scape_main_render_stays_below_i16_rail: engine soundfont is missing");
            return;
        }
        let mut m = RustyMidi::with_sound_font(&font.display().to_string())
            .expect("present engine soundfont must load");
        if !song.is_file() {
            eprintln!("SKIP scape_main_render_stays_below_i16_rail: local MIDI song is missing");
            return;
        }
        let song = std::fs::read(&song).expect("present local MIDI song must be readable");
        m.play(&song, 0, true);
        let mut left = vec![0f32; 22050 * 10];
        let mut right = vec![0f32; 22050 * 10];
        m.render(&mut left, &mut right);
        let peak = left
            .iter()
            .chain(right.iter())
            .fold(0f32, |p, s| p.max(s.abs()));
        assert!(peak > 0.01, "scape_main must render audibly");
        let rail = (peak * 32767.0) as i32;
        assert!(rail < 32767, "scape_main hard-clips: peak {rail}/32767");
    }
}
