//! Unit tests for lockstep pacing against a fake control-socket engine.

use std::os::unix::net::UnixStream;

use client_adapter::client_types::ClientConfig;

use super::*;

/// An engine that answers every `step` line with an empty world until the link drops.
fn spawn_fake_engine(socket: UnixStream) {
    thread::spawn(move || {
        let mut writer = socket.try_clone().expect("clone engine socket");
        let mut tick = 0u64;
        let mut line = String::new();
        let mut reader = BufReader::new(socket);
        while reader.read_line(&mut line).is_ok_and(|read| read > 0) {
            line.clear();
            tick += 1;
            let reply = format!("{{\"ok\":true,\"tick\":{tick},\"outBytes\":{{}}}}\n");
            if writer.write_all(reply.as_bytes()).is_err() {
                return;
            }
        }
    });
}

/// With a pacing floor, `frames_per_tick` is still the exact client frame count per world
/// tick: the floor is slept out inside the pacer, never spent as extra client frames.
#[test]
fn tick_floor_does_not_add_client_frames() {
    const FRAMES_PER_TICK: u32 = 3;
    const TICKS: u32 = 3;
    let floor = Duration::from_millis(20);
    let (control, engine) = UnixStream::pair().expect("socket pair");
    spawn_fake_engine(engine);
    let reader = control.try_clone().expect("clone control socket");
    let link = Arc::new(Link::new(control, reader, FRAMES_PER_TICK, floor));
    let mut pacer = Pacer::with_link(link);
    let mut client = Client::new(ClientConfig {
        host: "127.0.0.1".into(),
        port: 0,
        cache_dir: String::new(),
        members: false,
        lowmem: true,
    });
    client.as_raw_mut().scene_state = 2;

    let started = Instant::now();
    let mut frames = 0u32;
    while pacer.ticks < u64::from(TICKS) {
        pacer.after_frame(&mut client, false);
        frames += 1;
    }
    assert_eq!(frames, FRAMES_PER_TICK * TICKS);
    assert!(
        started.elapsed() >= floor * (TICKS - 1),
        "the floor spaces consecutive steps"
    );
}
