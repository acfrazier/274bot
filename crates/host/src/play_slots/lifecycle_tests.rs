//! Slot retirement and spawn identity on a Play with no reachable server and
//! no cache. No case starts a real slot worker; the late-nav cases attach a
//! stand-in thread that recreates its nav bot after Stop, before its join.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use vault::{Profile, ProfileSettings};

use crate::script_runtime::NavBot;
use crate::{FrameBuf, Play, PlayOptions, SlotArm};

fn offline_play() -> Play {
    Play::new(&PlayOptions {
        host: "127.0.0.1".to_string(),
        transport: client_adapter::Transport::Tcp,
        port: 1,
        cache_dir: "lifecycle-tests-missing-cache".to_string(),
        lowmem: true,
        mainland: false,
    })
}

fn profile(username: &str) -> Profile {
    Profile {
        username: username.to_string(),
        password: String::from("secret").into(),
        uid: 7,
        settings: ProfileSettings::default(),
    }
}

#[test]
fn explicit_stop_drops_the_stopped_slot_nav_bot_only() {
    let mut play = offline_play();
    play.attach_arm("alice", SlotArm::new(1, false));
    play.attach_arm("bob", SlotArm::new(2, false));
    {
        let mut navs = play.nav.navs.lock().expect("navs mutex poisoned");
        navs.insert("alice".to_string(), NavBot::default());
        navs.insert("bob".to_string(), NavBot::default());
    }

    play.stop_slot("alice");

    let navs = play.nav.navs.lock().expect("navs mutex poisoned");
    assert!(!navs.contains_key("alice"), "stopped slot kept its nav bot");
    assert!(
        navs.contains_key("bob"),
        "stop removed another slot's nav bot"
    );
}

fn attach_late_nav_worker(play: &mut Play, name: &str) -> (Sender<()>, Receiver<()>) {
    play.attach_arm(name, SlotArm::new(1, false));
    play.slots.spawned.insert(name.to_string());
    let navs = Arc::clone(&play.nav.navs);
    let owner = name.to_string();
    let (release, released) = channel::<()>();
    let (exited, observe_exit) = channel::<()>();
    play.slots.handles.insert(
        name.to_string(),
        thread::spawn(move || {
            let _ = released.recv();
            navs.lock()
                .expect("navs mutex poisoned")
                .entry(owner)
                .or_default();
            let _ = exited.send(());
        }),
    );
    (release, observe_exit)
}

fn stop_then_let_worker_recreate_nav_bot(play: &mut Play, name: &str) {
    let (release, observe_exit) = attach_late_nav_worker(play, name);
    play.begin_stop_slot(name);
    assert!(
        !play
            .nav
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .contains_key(name),
        "Stop left the nav bot before the worker exited"
    );
    release.send(()).expect("worker waits for release");
    observe_exit.recv().expect("worker signals its exit");
    while play.slot_stopping(name) {
        thread::yield_now();
    }
    assert!(
        play.nav
            .navs
            .lock()
            .expect("navs mutex poisoned")
            .contains_key(name),
        "the worker recreated its nav bot after Stop"
    );
}

#[test]
fn reaping_an_async_stop_drops_a_nav_bot_the_exiting_worker_recreated() {
    let mut play = offline_play();
    stop_then_let_worker_recreate_nav_bot(&mut play, "alice");

    play.reap_stopped_slots();

    assert!(!play.slot_stopping("alice"));
    let navs = play.nav.navs.lock().expect("navs mutex poisoned");
    assert!(
        !navs.contains_key("alice"),
        "reap kept the recreated nav bot"
    );
}

#[test]
fn sync_stop_of_a_retiring_slot_drops_a_nav_bot_the_exiting_worker_recreated() {
    let mut play = offline_play();
    stop_then_let_worker_recreate_nav_bot(&mut play, "alice");

    play.stop_slot("alice");

    let navs = play.nav.navs.lock().expect("navs mutex poisoned");
    assert!(
        !navs.contains_key("alice"),
        "stop kept the recreated nav bot"
    );
}

#[test]
fn render_head_carries_the_arm_slot_key() {
    let mut play = offline_play();
    let supplied = SlotArm::new(1, false);

    let state = play.prepare_spawn_state(
        &profile("alice"),
        Some(FrameBuf::new()),
        Some(Arc::clone(&supplied)),
    );
    let render = state.slot_render.expect("mailbox yields a render head");
    assert_eq!(render.slot(), supplied.slot());
    assert_eq!(
        render.slot().incarnation().get(),
        supplied.slot_incarnation()
    );

    let state = play.prepare_spawn_state(&profile("bob"), Some(FrameBuf::new()), None);
    let render = state.slot_render.expect("mailbox yields a render head");
    assert_eq!(render.slot(), state.arm.slot());
}
