// Client unit tests.
use super::*;

mod zone_post_build {
    use super::*;

    #[test]
    fn loc_change_post_build_keeps_permanent_and_drops_timed() {
        let (mut c, _environment) = crate::client::test_support::isolated_client(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            ClientRevision::R274,
        );
        c.loc_changes.push(LocChange {
            end_time: -1,
            x: 2,
            z: 2,
            ..LocChange::default()
        });
        c.loc_changes.push(LocChange {
            end_time: 5,
            x: 3,
            z: 3,
            ..LocChange::default()
        });
        c.loc_change_post_build();
        let mut n = 0;
        if c.loc_changes.head().is_some() {
            n += 1;
        }
        while c.loc_changes.next_node().is_some() {
            n += 1;
        }
        assert_eq!(n, 1);
        assert_eq!(c.loc_changes.head().unwrap().start_time, 0);
    }
}

mod try_move_path {
    use super::*;

    #[test]
    fn try_move_tiles_records_every_step_src_to_dest() {
        // src (0,0) → dest (3,0) walking east: reverse dir on dest cells is WEST.
        let mut dir_map = vec![0; (BUILD_AREA_SIZE * BUILD_AREA_SIZE) as usize];
        for x in 1..=3 {
            dir_map[(x * BUILD_AREA_SIZE) as usize] = DirectionFlag::WEST;
        }
        dir_map[0] = 99;
        let path = Client::try_move_tiles(&dir_map, 3, 0, 0, 0);
        assert_eq!(path, vec![(0, 0), (1, 0), (2, 0), (3, 0)]);
    }

    #[test]
    fn try_move_tiles_records_a_long_bfs_not_nine() {
        // Entity walk buffer is 9; MOVE waypoints cap at 25. The paint
        // trail is every BFS tile (a 20-step click is 21 tiles).
        let mut dir_map = vec![0; (BUILD_AREA_SIZE * BUILD_AREA_SIZE) as usize];
        let dest = 20;
        for x in 1..=dest {
            dir_map[(x * BUILD_AREA_SIZE) as usize] = DirectionFlag::WEST;
        }
        dir_map[0] = 99;
        let path = Client::try_move_tiles(&dir_map, dest, 0, 0, 0);
        assert_eq!(path.len(), dest as usize + 1);
        assert_eq!(path.first(), Some(&(0, 0)));
        assert_eq!(path.last(), Some(&(dest, 0)));
    }

    fn empty_client() -> (Client, crate::test_support::IsolatedEnvironment) {
        crate::client::test_support::isolated_client(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            ClientRevision::R274,
        )
    }

    #[test]
    fn run_enabled_reads_varp_173() {
        let (mut c, _environment) = empty_client();
        assert!(!c.run_enabled());
        if c.var.len() <= Client::RUN_VARP {
            c.var.resize(Client::RUN_VARP + 1, 0);
        }
        c.var[Client::RUN_VARP] = 1;
        assert!(c.run_enabled());
    }

    #[test]
    fn run_enabled_reads_visible_run_off_orb() {
        // 274 controls overlay: visible off-orb (152) + hidden on-orb (153)
        // means run is on (host `run_echo`). hide is per-client mut, so it
        // seeds the overlay (`set_iface` puts a default overlay beside the
        // decode slot).
        let (mut c, _environment) = empty_client();
        c.set_iface(152, IfType::default());
        c.set_iface(153, IfType::default());
        c.iface_mut(152).unwrap().hide = false;
        c.iface_mut(153).unwrap().hide = true;
        assert!(c.run_enabled());
        c.iface_mut(152).unwrap().hide = true;
        c.iface_mut(153).unwrap().hide = false;
        assert!(!c.run_enabled());
    }

    #[test]
    fn unset_map_flag_retires_try_move_path() {
        let (mut c, _environment) = empty_client();
        c.try_move_path = vec![(1, 2), (3, 4)];
        c.minimap_flag_x = 5;
        c.minimap_flag_z = 6;
        let mut p = Packet::alloc(0);
        c.handle_packet(ServerProt::UNSET_MAP_FLAG, &mut p);
        assert!(
            c.try_move_path.is_empty(),
            "UNSET_MAP_FLAG must retire the debug trail, not only the minimap flag"
        );
        assert_eq!(c.minimap_flag_x, 0);
        assert_eq!(c.minimap_flag_z, 6);
    }

    #[test]
    fn logout_retires_try_move_path() {
        let (mut c, _environment) = empty_client();
        c.try_move_path = vec![(8, 9)];
        c.logout();
        assert!(
            c.try_move_path.is_empty(),
            "logout must drop the previous session's debug trail"
        );
    }

    #[test]
    fn rebuild_shifts_try_move_path_with_scene_origin() {
        let (mut c, _environment) = empty_client();
        c.map_build_centre_zone_x = 50;
        c.map_build_centre_zone_z = 50;
        c.map_build_base_x = (50 - 6) * 8;
        c.map_build_base_z = (50 - 6) * 8;
        c.map_build_prev_base_x = c.map_build_base_x;
        c.map_build_prev_base_z = c.map_build_base_z;
        c.scene_state = 2;
        c.try_move_path = vec![(10, 5), (11, 5)];
        c.apply_rebuild_zones(51, 50);
        assert_eq!(
            c.try_move_path,
            vec![(2, 5), (3, 5)],
            "scene rebuild must keep world-stable trail tiles"
        );
    }
}

mod recent_frames {
    use super::*;

    #[test]
    fn keeps_the_last_eight_frames_oldest_first() {
        let mut frames = RecentFrames::default();
        assert_eq!(frames.to_string(), "[]");
        frames.push(81, 112);
        frames.push(254, 0);
        assert_eq!(frames.to_string(), "[81/112 254/0]");
        for i in 0..RecentFrames::CAPACITY as i32 {
            frames.push(i, i * 10);
        }
        assert_eq!(
            frames.to_string(),
            "[0/0 1/10 2/20 3/30 4/40 5/50 6/60 7/70]"
        );
        frames.push(300, 70_000);
        assert_eq!(
            frames.iter().last(),
            Some(InboundFrame {
                opcode: 44,
                size: u16::MAX
            })
        );
        assert_eq!(frames.iter().count(), RecentFrames::CAPACITY);
        assert_eq!(frames.iter().next().map(|f| f.opcode), Some(1));
    }
}

mod dead_server_watchdog {
    use super::*;

    /// The test-owned loopback origin accepts and immediately closes game and
    /// `/crc` requests, so watchdog re-login returns promptly without a real
    /// server.
    fn client_at_dead_port() -> (Client, crate::test_support::IsolatedEnvironment) {
        crate::client::test_support::isolated_client(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: true,
            },
            ClientRevision::R274,
        )
    }

    #[test]
    fn stale_last_response_fires_lost_con_in_one_game_loop_pass() {
        let (mut c, _environment) = client_at_dead_port();
        c.ingame = true;
        c.last_response = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(16))
                .expect("monotonic clock is past sixteen seconds"),
        );
        // One pass (the cadence of a parked host slot) must fire the
        // watchdog — the wall-clock fix: 750 pass-counted frames at one
        // pass per ~600 ms would have taken ~450 s instead.
        c.game_loop();
        assert!(
            !c.ingame,
            "a dead server must drop the connection in one pass"
        );
    }

    #[test]
    fn fresh_last_response_does_not_trip_the_watchdog() {
        let (mut c, _environment) = client_at_dead_port();
        c.ingame = true;
        c.last_response = Some(Instant::now());
        c.game_loop();
        assert!(c.ingame, "a live server must not trip the watchdog");
    }

    #[test]
    fn watchdog_stays_quiet_until_the_bound_elapses() {
        let (mut c, _environment) = client_at_dead_port();
        c.ingame = true;
        c.last_response = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(14))
                .expect("monotonic clock is past fourteen seconds"),
        );
        c.game_loop();
        assert!(c.ingame, "14 s (< 15 s bound) must not trip the watchdog");
    }

    #[test]
    fn reading_a_full_packet_restamps_the_watchdog() {
        use std::io::Write;
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (mut c, _environment) = client_at_dead_port();
        let stream = ClientStream::connect(&addr.ip().to_string(), addr.port()).unwrap();
        c.stream = Some(stream);
        c.ptype = -1;
        c.ingame = true;
        c.last_response = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(30))
                .expect("monotonic clock is past thirty seconds"),
        );
        let (mut server, _) = listener.accept().unwrap();
        // UPDATE_REBOOT_TIMER: one header byte + two payload bytes.
        server.write_all(&[89, 0, 10]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            c.tcp_in();
            if c.last_response
                .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "a full packet never restamped the watchdog"
            );
        }
    }
}

mod wave_arbitration {
    use super::*;

    const JAGFX_FIXTURE: &[u8] = &[
        0x03, 0x72, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x17, 0x70, 0x04, 0x00, 0x00,
        0xee, 0x98, 0x5a, 0x79, 0xb6, 0x46, 0xbf, 0x79, 0xab, 0x03, 0xff, 0xff, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x64, 0x05, 0x00, 0x00, 0xef, 0x9e, 0x47, 0x89,
        0xc1, 0x8a, 0x6a, 0x9b, 0x54, 0xfe, 0xd3, 0xd0, 0x02, 0x0d, 0xff, 0xff, 0x00, 0x00, 0x00,
        0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x64, 0x05, 0x00, 0x00, 0x80, 0x00, 0x3f,
        0xff, 0x80, 0x00, 0x7f, 0xfe, 0x80, 0x00, 0xbf, 0xfd, 0x80, 0x00, 0xff, 0xff, 0x80, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x64, 0x05, 0x00, 0x00, 0x80, 0x00, 0x3f,
        0xff, 0x80, 0x00, 0x7f, 0xfe, 0x80, 0x00, 0xbf, 0xfd, 0x80, 0x00, 0xff, 0xff, 0x80, 0x00,
        0x00, 0x80, 0x96, 0xc0, 0x78, 0x00, 0x64, 0x40, 0x00, 0x64, 0xc0, 0xf0, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x23, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0xff, 0xff,
    ];

    fn client() -> (Client, crate::test_support::IsolatedEnvironment) {
        let (mut client, environment) = crate::client::test_support::isolated_client(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            ClientRevision::R274,
        );
        client.jagfx.init(&mut Packet::new(JAGFX_FIXTURE.to_vec()));
        let mut longer = client.jagfx.synth[882].clone().expect("fixture sound");
        for tone in longer.tones.iter_mut().flatten() {
            tone.length = tone.length.saturating_mul(2);
        }
        Arc::make_mut(&mut client.jagfx.synth)[883] = Some(longer);
        (client, environment)
    }

    fn generated_samples(client: &mut Client, id: i32) -> usize {
        client
            .jagfx
            .generate(id, 1)
            .expect("fixture sound")
            .pos
            .saturating_sub(44)
    }

    fn duration(samples: usize) -> Duration {
        Duration::from_secs_f64(samples as f64 / 22_050.0)
    }

    fn queue_at(client: &mut Client, id: i32, now: Instant) {
        let slot = client.wave_count as usize;
        client.wave_ids[slot] = id;
        client.wave_loops[slot] = 1;
        client.wave_delay[slot] = 0;
        client.wave_count += 1;
        client.sounds_do_queue_at(now);
    }

    #[test]
    fn unresolved_377_wave_emits_java_synth_error_packet() {
        for report_wave_id in [true, false] {
            let (mut client, _environment) = crate::client::test_support::isolated_client(
                ClientConfig {
                    host: String::new(),
                    port: 0,
                    cache_dir: String::new(),
                    members: true,
                    lowmem: true,
                },
                ClientRevision::R377,
            );
            if !report_wave_id {
                assert!(client.set_synth_error_reporting_377(false));
            }
            queue_at(&mut client, 0x9234, Instant::now());

            assert_eq!(client.wave_count, 0);
            let expected = if report_wave_id {
                [ClientProt377::EVENT_SYNTH_ERROR.id as u8, 0x12, 0x34]
            } else {
                [ClientProt377::EVENT_SYNTH_ERROR.id as u8, 0xff, 0xff]
            };
            assert_eq!(&client.out.data()[..client.out.pos], &expected);
        }
    }

    fn remaining(client: &Client) -> usize {
        client.waves.lock().unwrap().len()
    }

    #[test]
    fn shorter_wave_replaces_when_its_wall_clock_end_is_later() {
        let (mut client, _environment) = client();
        let short = generated_samples(&mut client, 882);
        let long = generated_samples(&mut client, 883);
        let start = Instant::now();

        queue_at(&mut client, 883, start);
        queue_at(
            &mut client,
            882,
            start + duration(long - short) + Duration::from_millis(1),
        );

        assert_eq!(remaining(&client), short);
    }

    #[test]
    fn headless_wave_expires_without_an_output_callback() {
        let (mut client, _environment) = client();
        let short = generated_samples(&mut client, 882);
        let long = generated_samples(&mut client, 883);
        let start = Instant::now();

        queue_at(&mut client, 883, start);
        queue_at(
            &mut client,
            882,
            start + duration(long) + Duration::from_millis(1),
        );

        assert_eq!(remaining(&client), short);
    }

    #[test]
    fn replay_restarts_pcm_without_extending_the_arbitration_end() {
        let (mut client, _environment) = client();
        let short = generated_samples(&mut client, 882);
        let long = generated_samples(&mut client, 883);
        let start = Instant::now();

        queue_at(&mut client, 883, start);
        client.waves.lock().unwrap().stop();
        assert_eq!(remaining(&client), 0);

        let after_original_end = start + duration(long) + Duration::from_millis(1);
        queue_at(&mut client, 883, after_original_end);
        assert_eq!(remaining(&client), long, "replay must restart retained PCM");

        queue_at(&mut client, 882, after_original_end);
        assert_eq!(
            remaining(&client),
            short,
            "replay must not move Java's accepted-wave end time"
        );
    }
}

mod audio_toggle {
    use super::*;
    use std::io::Write;

    /// A `sounds` jag with one `sounds.dat` entry (sound id 0, ten empty
    /// tones), so `unpack_jagfx` yields a non-empty table. Stored in a
    /// per-process temp dir; no `versionlist`, so `load_on_demand` stays
    /// `None` and nothing touches the network.
    fn sounds_cache_dir() -> std::path::PathBuf {
        let mut dat = Vec::new();
        dat.extend_from_slice(&0u16.to_be_bytes()); // sound id 0
        dat.extend_from_slice(&[0u8; 10]); // ten empty tones
        dat.extend_from_slice(&0u16.to_be_bytes()); // loop_begin
        dat.extend_from_slice(&0u16.to_be_bytes()); // loop_end
        dat.extend_from_slice(&0xffffu16.to_be_bytes()); // end of table
        let dir =
            std::env::temp_dir().join(format!("274bot-client-audio-toggle-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("sounds"), jag(&[("sounds.dat", &dat)])).unwrap();
        dir
    }

    fn lowmem_client_with_sounds() -> Client {
        let dir = sounds_cache_dir();
        Client::from_shared(
            ClientConfig {
                host: "127.0.0.1".into(),
                port: 43594,
                cache_dir: dir.to_str().unwrap().into(),
                members: true,
                lowmem: true,
            },
            Arc::new(Cache::default()),
            Arc::new(Vec::new()),
            Vec::new(),
        )
    }

    fn synth_sound(client: &mut Client, sound_id: i32) {
        let mut payload = Packet::alloc(0);
        payload.p2(sound_id);
        payload.p1(1);
        payload.p2(0);
        payload.pos = 0;
        client.handle_packet(ServerProt::SYNTH_SOUND, &mut payload);
    }

    fn midi_song(client: &mut Client, song_id: i32) {
        let mut payload = Packet::alloc(0);
        payload.p2(song_id);
        payload.pos = 0;
        client.handle_packet(ServerProt::MIDI_SONG, &mut payload);
    }

    #[test]
    fn configure_login_memory_updates_audio_gates() {
        let mut c = lowmem_client_with_sounds();
        // A lowmem client starts with sounds unloaded and both gates closed.
        assert!(c.jagfx.synth.iter().all(|s| s.is_none()));
        synth_sound(&mut c, 0);
        assert_eq!(c.wave_count, 0, "lowmem must gate SYNTH_SOUND");
        midi_song(&mut c, 7);
        assert_eq!(c.midi_song, -1, "lowmem must gate MIDI_SONG");
        assert!(c.config.lowmem);

        // Prepare highmem while disconnected; subsequent audio packets pass.
        assert!(c.configure_login_memory(false));
        assert!(!c.config.lowmem);
        assert!(
            c.configure_login_memory(false),
            "an unchanged valid configuration is accepted"
        );
        assert!(
            c.jagfx.synth.iter().any(|s| s.is_some()),
            "highmem configuration must load the JagFX table"
        );

        synth_sound(&mut c, 0);
        assert_eq!(c.wave_count, 1, "highmem must accept SYNTH_SOUND");
        midi_song(&mut c, 8);
        assert_eq!(c.midi_song, 8, "highmem must accept MIDI_SONG");

        // Preparing lowmem discards existing queued and current SFX.
        drop(c.waves.lock().unwrap().replace(vec![1, 2, 3]));
        assert!(c.configure_login_memory(true));
        assert!(c.config.lowmem);
        assert_eq!(c.wave_count, 0, "lowmem must clear queued SYNTH_SOUND");
        assert!(
            c.waves.lock().unwrap().is_empty(),
            "lowmem must stop current SFX"
        );
        synth_sound(&mut c, 0);
        assert_eq!(c.wave_count, 0, "lowmem must gate SYNTH_SOUND again");
        midi_song(&mut c, 9);
        assert_eq!(c.midi_song, -1, "lowmem must gate MIDI_SONG again");
    }

    #[test]
    fn configure_login_memory_rejects_active_sessions_without_mutation() {
        let mut c = lowmem_client_with_sounds();
        let averages = c.tex_average;
        c.redraw_frame = false;
        c.ingame = true;
        let rejected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            c.configure_login_memory(false)
        }));
        if cfg!(debug_assertions) {
            assert!(
                rejected.is_err(),
                "debug builds should trigger the precondition assertion"
            );
        } else {
            assert!(
                !rejected.unwrap_or_else(|_| panic!("release builds should return false")),
                "release builds should refuse an active session"
            );
        }
        assert!(c.config.lowmem);
        assert_eq!(c.tex_average, averages);
        assert!(c.jagfx.synth.iter().all(|s| s.is_none()));
        assert!(!c.redraw_frame);

        // Even the idempotent-mode fast path must refuse an adopted socket.
        c.ingame = false;
        c.baton = true;
        let rejected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            c.configure_login_memory(true)
        }));
        if cfg!(debug_assertions) {
            assert!(
                rejected.is_err(),
                "debug builds should trigger the precondition assertion"
            );
        } else {
            assert!(
                !rejected.unwrap_or_else(|_| panic!("release builds should return false")),
                "release builds should refuse a pending adopted socket"
            );
        }
        assert!(c.config.lowmem);
        assert_eq!(c.tex_average, averages);
        assert!(c.jagfx.synth.iter().all(|s| s.is_none()));
        assert!(!c.redraw_frame);
    }

    /// Pack a JAG container with bz2-compressed payloads (the shape the
    /// real `/crc`-fetched pack files take on disk).
    fn jag(files: &[(&str, &[u8])]) -> Vec<u8> {
        let packed: Vec<Vec<u8>> = files.iter().map(|(_, d)| bz2(d)).collect();
        let data_len: usize = packed.iter().map(|d| d.len()).sum();
        let total = (8 + 10 * files.len() + data_len) as i32;
        let mut out = Vec::new();
        g3(&mut out, total);
        g3(&mut out, total);
        out.push((files.len() >> 8) as u8);
        out.push(files.len() as u8);
        for ((name, data), packed_data) in files.iter().zip(packed.iter()) {
            out.extend_from_slice(&JagFile::gen_hash(name).to_be_bytes());
            g3(&mut out, data.len() as i32);
            g3(&mut out, packed_data.len() as i32);
        }
        for d in &packed {
            out.extend_from_slice(d);
        }
        out
    }

    fn bz2(data: &[u8]) -> Vec<u8> {
        let mut enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        enc.write_all(data).unwrap();
        let out = enc.finish().unwrap();
        assert!(out.starts_with(b"BZh"));
        out[4..].to_vec()
    }

    fn g3(out: &mut Vec<u8>, value: i32) {
        out.push((value >> 16) as u8);
        out.push((value >> 8) as u8);
        out.push(value as u8);
    }
}

mod public_login_key_tests {
    use super::Client;
    use crate::{JagFileSpec, Transport};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn extracts_first_long_decimal_run_and_fetches_from_client_js() {
        let modulus = format!("{}123456789", "1234567890".repeat(30));
        let body = format!(
            "const short=12345; const key=\"{modulus}\"; const later=\"{}\";",
            "9".repeat(260)
        );
        assert_eq!(
            Client::login_modulus_from_client_js(body.as_bytes()),
            Some(modulus.clone())
        );
        assert_eq!(
            Client::login_modulus_from_client_js(b"const key='123';"),
            None
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let request = read_request_head(&socket);
            assert_eq!(request, "GET /client/client.js HTTP/1.0");
            write!(
                socket,
                "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        assert_eq!(
            Client::fetch_login_modulus_for(Transport::Tcp, "127.0.0.1", port),
            Some(modulus)
        );
        server.join().unwrap();
    }
    #[test]
    fn public_key_fetch_times_out_when_tls_peer_never_answers() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (release, keep_open) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (_socket, _) = listener.accept().unwrap();
            keep_open.recv().unwrap();
        });
        let started = Instant::now();
        assert_eq!(
            Client::fetch_login_modulus_for(Transport::Wss, "127.0.0.1", port),
            None
        );
        release.send(()).unwrap();
        server.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn asset_fetch_distinguishes_unreachable_endpoint_from_invalid_crc() {
        use super::AssetFetchError;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let request = read_request_head(&socket);
            assert_eq!(request, "GET /crc HTTP/1.0");
            write!(
                socket,
                "HTTP/1.0 200 OK\r\nConnection: close\r\n\r\ninvalid"
            )
            .unwrap();
        });
        assert_eq!(
            Client::get_jag_checksums_checked(Transport::Tcp, "127.0.0.1", port),
            Err(AssetFetchError::Checksum)
        );
        server.join().unwrap();
        assert_eq!(
            Client::get_jag_checksums_checked(Transport::Tcp, "127.0.0.1", port),
            Err(AssetFetchError::Connection)
        );
    }

    /// How the login key fetch reads a response that ends in each way
    /// (`reply_server::end_cases`): a complete body behind an abrupt end
    /// is the key, and a truncated key is never returned.
    #[test]
    fn login_key_fetch_reads_every_end_of_a_response() {
        use crate::client::reply_server::{check_reader, end_cases};

        let good = format!("const key=\"{}\";", crate::PROD_LOGIN_RSAN);
        let cut = &good.as_bytes()[..good.len() - 30];
        let cases = end_cases(good.as_bytes(), cut, crate::PROD_LOGIN_RSAN.to_string());
        check_reader(&cases, |transport, port| {
            Client::fetch_login_modulus_checked(transport, "localhost", port)
        });
    }

    /// The login key is exactly the expected length however the response
    /// ended: a shorter key is `Incomplete` and never returned, also from a
    /// complete body that ends in order; a longer one is `Checksum`.
    #[test]
    fn login_key_fetch_wants_the_exact_modulus_length_at_every_end() {
        use super::AssetFetchError;
        use crate::client::reply_server::{framed, unframed, End, ReplyServer};

        let key = |digits: usize| {
            let digits = crate::PROD_LOGIN_RSAN.repeat(2)[..digits].to_string();
            format!("const key=\"{digits}\";")
        };
        for transport in [Transport::Tcp, Transport::Wss] {
            for (name, bytes, expect) in [
                (
                    "short key, no length, orderly close",
                    unframed(key(280).as_bytes()),
                    Err(AssetFetchError::Incomplete),
                ),
                (
                    "short key, complete by its length",
                    framed(key(280).as_bytes(), key(280).len()),
                    Err(AssetFetchError::Incomplete),
                ),
                (
                    "long key, complete by its length",
                    framed(key(310).as_bytes(), key(310).len()),
                    Err(AssetFetchError::Checksum),
                ),
                (
                    "exact key, no length, orderly close",
                    unframed(key(309).as_bytes()),
                    Ok(crate::PROD_LOGIN_RSAN.to_string()),
                ),
            ] {
                let server = ReplyServer::start(transport, bytes, End::Clean);
                let got =
                    Client::fetch_login_modulus_checked(transport, "localhost", server.port());
                server.finish();
                assert_eq!(got, expect, "{transport:?}: {name}");
            }
        }
    }

    /// The same for `/crc`.
    #[test]
    fn checksum_fetch_reads_every_end_of_a_response() {
        use crate::client::reply_server::{check_reader, end_cases};

        let checksums = [3, 1, 4, 1, 5, 9, 2, 6, 5];
        let mut good: Vec<u8> = checksums
            .iter()
            .flat_map(|c: &i32| c.to_be_bytes())
            .collect();
        let hash = checksums
            .iter()
            .fold(1234i32, |hash, c| hash.wrapping_shl(1).wrapping_add(*c));
        good.extend_from_slice(&hash.to_be_bytes());
        let cases = end_cases(&good, &good[..36], checksums);
        check_reader(&cases, |transport, port| {
            Client::get_jag_checksums_at(transport, "localhost", ("127.0.0.1", port))
        });
    }

    /// The same for a JAG file: a body that is not accepted is not cached.
    #[test]
    fn jag_file_fetch_reads_every_end_of_a_response() {
        use crate::client::reply_server::{check_reader, end_cases};
        use crate::io::Packet;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static DIRS: AtomicUsize = AtomicUsize::new(0);
        let good: Vec<u8> = (0..4096u32).map(|n| (n * 7 % 251) as u8).collect();
        let mut checksums = [0i32; 9];
        checksums[1] = Packet::getcrc(&good, 0, good.len());
        let root = std::env::temp_dir().join(format!("274bot-jag-ends-{}", std::process::id()));
        let cases = end_cases(&good, &good[..2048], good.clone());
        check_reader(&cases, |transport, port| {
            let dir = root.join(DIRS.fetch_add(1, Ordering::SeqCst).to_string());
            let fetched = Client::get_jag_file_checked(JagFileSpec {
                transport,
                cache_dir: dir.to_str().unwrap(),
                host: "localhost",
                port,
                filename: "title",
                index: 1,
                checksums: &checksums,
            });
            assert_eq!(
                dir.join("title").is_file(),
                fetched.is_ok(),
                "a file is cached exactly when the fetch succeeded"
            );
            fetched
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Read the whole request head and return its request line. A mock that
    /// stops after the first line closes with unread headers, and Linux then
    /// answers with RST, which can discard the response before the client
    /// reads it.
    fn read_request_head(socket: &std::net::TcpStream) -> String {
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut header = String::new();
        while reader.read_line(&mut header).unwrap() > 0 && !header.trim_end().is_empty() {
            header.clear();
        }
        request.trim_end().to_string()
    }

    #[test]
    fn selected_world_changes_login_endpoint_and_node_id_without_moving_assets() {
        use crate::io::ClientRevision;
        use crate::session::{ClientSessionConfig, ClientSessionProfile};
        use std::sync::Arc;

        let cache =
            std::env::temp_dir().join(format!("274bot-public-world-{}", std::process::id()));
        std::fs::create_dir_all(&cache).unwrap();
        let profile = Arc::new(
            ClientSessionProfile::new(ClientSessionConfig {
                revision: ClientRevision::R289,
                transport: Transport::Wss,
                game_host: "w1.rs2b2t.com".into(),
                game_port: 443,
                asset_host: "w1.rs2b2t.com".into(),
                asset_port: 443,
                cache_dir: cache.clone(),
                unpack_dir: cache.clone(),
                rsa_modulus: crate::PROD_LOGIN_RSAN.into(),
                rsa_exponent: crate::PROD_LOGIN_RSAE.into(),
                expected_crc: Some([0; 9]),
                content_id: "public-fixture".into(),
                file_store_dir: None,
                ondemand_persist_dir: None,
                map_archive: None,
            })
            .unwrap(),
        );
        let mut client = Client::from_shared_with_profile(
            profile.client_config(crate::session::ClientConfigFlags {
                members: false,
                lowmem: true,
            }),
            Arc::new(crate::config::Cache::default()),
            Arc::new(Vec::new()),
            Vec::new(),
            profile,
        )
        .unwrap();
        let changed_key = "8".repeat(260);
        client
            .set_public_world("w2.rs2b2t.com", 443, 11, &changed_key)
            .unwrap();
        assert_eq!(client.node_id, 11);
        assert_eq!(client.config.host, "w2.rs2b2t.com");
        assert_eq!(client.config.port, 443);
        let bound = client.session_profile().unwrap();
        assert_eq!(bound.game_host(), "w2.rs2b2t.com");
        assert_eq!(bound.asset_host(), "w1.rs2b2t.com");
        assert_eq!(bound.rsa_modulus(), changed_key);
        std::fs::remove_dir_all(cache).unwrap();
    }
}

mod main_modal_packet_tests {
    use super::{Client, ClientConfig, MainModalPacketState};
    use crate::config::Cache;
    use crate::io::{ClientRevision, Packet, ServerProt289};
    use std::sync::Arc;

    fn r289_client() -> Client {
        Client::from_shared_with_revision(
            ClientConfig {
                host: "127.0.0.1".into(),
                port: 43594,
                cache_dir: String::new(),
                members: true,
                lowmem: true,
            },
            Arc::new(Cache::default()),
            Arc::new(Vec::new()),
            Vec::new(),
            ClientRevision::R289,
        )
    }

    fn handle_r289_packet(client: &mut Client, ptype: i32, bytes: Vec<u8>) {
        client.psize = bytes.len() as i32;
        let mut packet = Packet::new(bytes);
        client.handle_packet(ptype, &mut packet);
        assert_eq!(packet.pos, packet.length());
    }

    fn close_main_modal(client: &mut Client) {
        handle_r289_packet(client, ServerProt289::IF_CLOSE, Vec::new());
    }

    #[test]
    fn absent_main_modal_close_counts_without_changing_modal_observations() {
        let mut client = r289_client();
        let before = client.main_modal_packet_state();
        close_main_modal(&mut client);
        let after = client.main_modal_packet_state();

        assert_eq!(after.close_packets, before.close_packets.wrapping_add(1));
        assert_eq!(after.generation, before.generation);
        assert_eq!(after.opened_observation, before.opened_observation);
        assert_eq!(after.closed_observation, before.closed_observation);
    }

    #[test]
    fn open_main_modal_close_counts_packet_and_generation() {
        let mut client = r289_client();
        handle_r289_packet(&mut client, ServerProt289::IF_OPENMAIN, vec![0, 42]);
        let before = client.main_modal_packet_state();
        close_main_modal(&mut client);
        let after = client.main_modal_packet_state();

        assert_eq!(after.close_packets, before.close_packets.wrapping_add(1));
        assert_eq!(after.generation, before.generation.wrapping_add(1));
    }

    #[test]
    fn local_close_is_not_counted_before_the_server_close() {
        let mut client = r289_client();
        handle_r289_packet(&mut client, ServerProt289::IF_OPENMAIN, vec![0, 42]);
        let opened = client.main_modal_packet_state();

        client.close_modal();
        let locally_closed = client.main_modal_packet_state();
        assert_eq!(client.main_modal_id, -1);
        assert_eq!(locally_closed.close_packets, opened.close_packets);

        close_main_modal(&mut client);
        let server_closed = client.main_modal_packet_state();
        assert_eq!(
            server_closed.close_packets,
            opened.close_packets.wrapping_add(1)
        );
        assert_eq!(server_closed.generation, locally_closed.generation);
    }

    #[test]
    fn two_close_packets_in_one_frame_count_twice() {
        let mut client = r289_client();
        close_main_modal(&mut client);
        close_main_modal(&mut client);

        let state = client.main_modal_packet_state();
        assert_eq!(state.close_packets, 2);
        assert_eq!(state.generation, 0);
    }

    #[test]
    fn packet_observation_reset_clears_close_counter() {
        let mut client = r289_client();
        handle_r289_packet(&mut client, ServerProt289::IF_OPENMAIN, vec![0, 42]);
        close_main_modal(&mut client);
        assert_eq!(client.main_modal_packet_state().close_packets, 1);

        client.reset_packet_observations();

        assert_eq!(
            client.main_modal_packet_state(),
            MainModalPacketState::default()
        );
    }

    #[test]
    fn close_counter_uses_wrapping_increment() {
        let mut client = r289_client();
        client.main_modal_packet_state.close_packets = u64::MAX;
        close_main_modal(&mut client);

        assert_eq!(client.main_modal_packet_state().close_packets, 0);
    }

    #[test]
    fn close_counter_stays_inline() {
        // Design 4.8 R4-1 adds one u64 (+8 B); exact inline layout, 0 B headroom.
        assert_eq!(std::mem::size_of::<MainModalPacketState>(), 32);
    }
    #[test]
    fn client_npc_info_counts_applied_npc_info_only() {
        let mut client = r289_client();
        let npc_info = client.gens.npc_info;
        let player_info = client.gens.player_info;

        // An empty actor frame reaches the real decoder and publication path.
        handle_r289_packet(&mut client, ServerProt289::NPC_INFO, vec![0]);
        assert_eq!(client.gens.npc_info, npc_info + 1);
        assert_eq!(client.gens.player_info, player_info);

        handle_r289_packet(&mut client, ServerProt289::PLAYER_INFO, vec![0, 0]);
        handle_r289_packet(&mut client, ServerProt289::RESET_ANIMS, Vec::new());
        handle_r289_packet(&mut client, ServerProt289::REBUILD_NORMAL, vec![0, 0, 0, 0]);
        assert_eq!(client.gens.npc_info, npc_info + 1);
        assert_eq!(client.gens.player_info, player_info + 1);
    }
}

mod r377_unsupported_outbound_tests {
    use super::{ClientConfig, ClientRevision};
    use crate::io::{ClientProt, ClientProt377, ClientStream};
    use std::io::{ErrorKind, Read};
    use std::net::TcpListener;
    use std::time::Duration;

    #[test]
    fn unmapped_legacy_report_abuse_discards_batch_before_socket_write() {
        let (mut client, _environment) = crate::client::test_support::isolated_client(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            ClientRevision::R377,
        );
        client.ingame = true;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        client.stream = Some(ClientStream::connect("127.0.0.1", address.port()).unwrap());
        let (mut server, _) = listener.accept().unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        client.out.p1_enc(ClientProt377::NO_TIMEOUT.id);
        // Legacy REPORT_ABUSE remains unmapped; Java 377 report actions use
        // the dedicated SEND_SNAPSHOT writer instead.
        assert_eq!(client.client_opcode(ClientProt::REPORT_ABUSE), -1);
        client.game_loop();

        assert!(!client.ingame);
        assert_eq!(client.out.pos, 0);
        let reason = client.take_session_exit_reason().unwrap().to_string();
        assert!(reason.contains("unsupported_outbound_377"), "{reason}");
        let mut byte = [0; 1];
        match server.read(&mut byte) {
            Ok(0) => {}
            Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
            result => panic!("rejected batch reached socket: {result:?} {byte:?}"),
        }
    }
}

mod zone_replay_layout_tests {
    use super::{Client, ClientConfig, ClientRevision, ZoneReplayMarks};

    #[test]
    fn zone_replay_marks_are_two_fixed_13_by_13_bitsets() {
        assert_eq!(std::mem::size_of::<ZoneReplayMarks>(), 48);
    }

    #[test]
    fn successful_session_start_clears_replay_marks() {
        use crate::config::{Cache, IfType, IfTypeMut};
        use std::sync::Arc;

        let mut client = Client::from_shared_with_revision(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            Arc::new(Cache::default()),
            Arc::new(Vec::<Option<Box<IfType>>>::new()),
            Arc::new(Vec::<Option<Arc<IfTypeMut>>>::new()),
            ClientRevision::R289,
        );
        client
            .revision_state
            .r289_mut()
            .unwrap()
            .zone_replay_marks
            .pending[0] = 1;
        client
            .revision_state
            .r289_mut()
            .unwrap()
            .zone_replay_marks
            .complete[1] = 2;
        client.begin_session_frames();
        assert_eq!(
            client.revision_state.r289().unwrap().zone_replay_marks,
            ZoneReplayMarks::default()
        );
    }

    #[test]
    fn legacy_revision_switch_preserves_shared_telemetry_and_resets_r289_marks() {
        use super::RevisionState;

        let mut state = RevisionState::new(ClientRevision::R274);
        state.legacy_outbound_mut().unwrap().cyclelogic4 = 192;
        state.legacy_mut().unwrap().cyclelogic7 = 41;

        state.ensure_revision(ClientRevision::R289);
        assert_eq!(state.legacy_outbound_mut().unwrap().cyclelogic4, 192);
        assert_eq!(state.legacy_mut().unwrap().cyclelogic7, 41);
        assert_eq!(
            state.r289().unwrap().zone_replay_marks,
            ZoneReplayMarks::default()
        );

        state.r289_mut().unwrap().zone_replay_marks.pending[0] = 7;
        state.ensure_revision(ClientRevision::R274);
        assert_eq!(state.legacy_outbound_mut().unwrap().cyclelogic4, 192);
        assert_eq!(state.legacy_mut().unwrap().cyclelogic7, 41);
        assert!(state.r289().is_none());

        state.ensure_revision(ClientRevision::R377);
        assert!(state.legacy_mut().is_none());
        assert!(state.r377().is_some());
    }
}
