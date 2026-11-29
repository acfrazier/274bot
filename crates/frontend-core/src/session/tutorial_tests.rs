//! The tutorial skip is one command with one enablement, and the probe that
//! feeds it runs in the core for both front ends.
//!
//! Ways it could fail, each pinned below: the enablement checks its
//! preconditions in another order or with other words than the refusal; a
//! refused skip logs nothing, or logs twice; a skip whose cheat cannot be
//! queued still saves the profile as skipped; a skip that went out leaves the
//! control offered; the probe reads a state already known, or reads it on a
//! remote profile or in a File scenario; a reply is not adopted; the reply box
//! of our own skip is never clicked away, or is clicked with no capture
//! channel (the TUI).

use host_play::{InstancePermit, Play, PlayOptions, SlotArm};

use super::*;
use crate::surface::InputSender;
use crate::test_support::session::{install_vault, with_tutorial_skipped};
use crate::test_support::{empty_play, FixtureProfile, IsolatedStores, VaultFixture};
use crate::{OperatorCommand, Targets};

const LOCAL: ProfileClass = ProfileClass::Local;

/// A local (loopback) play. Its port has no listener, so a slot spawned on
/// it never reaches a game server.
fn local_play() -> Play {
    empty_play(&PlayOptions {
        host: "127.0.0.1".into(),
        transport: host_play::Transport::Tcp,
        port: 9,
        cache_dir: "/tmp".into(),
        lowmem: true,
        mainland: false,
    })
}

/// A session over a vault holding `alice` with this cached tutorial state,
/// with `alice` focused and no play session.
fn focused_alice(iso: &IsolatedStores, label: &str, state: Option<bool>) -> OperatorSession<()> {
    let mut vault = VaultFixture::create(
        &iso.dir().join(format!("{label}.vault")),
        "test-passphrase-01",
    );
    vault.put(with_tutorial_skipped(
        FixtureProfile::new("alice", "pw").uid(42),
        state,
    ));
    let mut s = OperatorSession::<()>::new(InstancePermit::SkipLock);
    s.set_spawn_workers(false);
    install_vault(&mut s, vault);
    s.submit_detached(OperatorCommand::Select, Targets::Profile("alice"))
        .unwrap();
    s
}

/// Set `alice`'s one status row (in a loaded scene) and poll it in.
fn alice_row(s: &mut OperatorSession<()>, chat_head: &str, pending: bool) {
    {
        let mut rows = s.play_for_test().unwrap().statuses.lock().unwrap();
        if !rows.iter().any(|row| row.username == "alice") {
            rows.push(host_play::SlotStatus {
                username: "alice".into(),
                ..host_play::SlotStatus::default()
            });
        }
        let row = rows.iter_mut().find(|row| row.username == "alice").unwrap();
        row.connected = true;
        row.ingame = true;
        row.scene_state = 2;
        row.chat_head = chat_head.into();
        row.tutorial_pending = pending;
    }
    s.poll_host();
}

/// A local play whose `alice` slot has a cheat queue.
fn play_with_alice_slot() -> Play {
    let mut play = local_play();
    FixtureProfile::new("alice", "pw")
        .uid(42)
        .spawn_on(&mut play, Some(SlotArm::new(42, false)));
    play
}

fn capture_desk() -> (MapDesk, crate::surface::InputProbe) {
    let mut desk = MapDesk::default();
    let (tx, rx) = InputSender::probe();
    desk.set_input_sender(Some(tx));
    (desk, rx)
}

fn ack_click() -> Vec<GameInputEvent> {
    let (x, y) = BOX_ACK_POINT;
    vec![
        GameInputEvent::Captured(InputEv::Move { x, y }),
        GameInputEvent::Captured(InputEv::Down { button: 1, x, y }),
        GameInputEvent::Captured(InputEv::Up),
    ]
}

fn staged(desk: &MapDesk) -> Vec<GameInputEvent> {
    desk.staged_game_input_for_test()
        .into_iter()
        .map(|(event, _)| event)
        .collect()
}

/// A front end's TutSkip / Skip tutorial: ask the enablement, refuse in its
/// words at the command boundary, or submit the one row and read its
/// outcome (`panel::Session::skip_tutorial`, `TuiSession::skip_tutorial`).
fn skip(s: &mut OperatorSession<()>) -> Result<(), String> {
    let name = match s.tutorial_skip(LOCAL) {
        Ok(name) => name.to_owned(),
        Err(refusal) => {
            let bot = s.selected().map(str::to_owned);
            s.refuse_unsubmitted(
                OperatorCommand::SkipTutorial,
                bot.as_deref().as_slice(),
                refusal.line(),
            );
            return Err(refusal.line().to_owned());
        }
    };
    let submitted = s.submit_detached(OperatorCommand::SkipTutorial, Targets::Profile(&name));
    s.tutorial_skip_outcome(&submitted)
}

#[test]
fn getvar_replies_parse_as_name_and_value() {
    assert_eq!(
        parse_getvar_line("get tutorial: 1000"),
        Some(("tutorial", 1000))
    );
    assert_eq!(parse_getvar_line("get tutorial: 0"), Some(("tutorial", 0)));
    assert_eq!(parse_getvar_line("set tutorial: to 1000"), None);
    assert_eq!(parse_getvar_line("hello"), None);
}

#[test]
fn the_skip_names_its_first_missing_precondition_in_one_order() {
    let iso = IsolatedStores::enter("tutorial-skip-order");
    let mut s = OperatorSession::<()>::new(InstancePermit::SkipLock);
    assert_eq!(
        s.tutorial_skip(ProfileClass::Remote),
        Err(TutorialSkipRefusal::NotLocal)
    );
    assert_eq!(
        s.tutorial_skip(LOCAL),
        Err(TutorialSkipRefusal::NoFocusedBot)
    );

    s = focused_alice(&iso, "v1", None);
    assert_eq!(
        s.tutorial_skip(LOCAL),
        Err(TutorialSkipRefusal::StateUnknown)
    );
    s = focused_alice(&iso, "v2", Some(true));
    assert_eq!(
        s.tutorial_skip(LOCAL),
        Err(TutorialSkipRefusal::NotInTutorial)
    );
    s = focused_alice(&iso, "v3", Some(false));
    assert_eq!(
        s.tutorial_skip(LOCAL),
        Err(TutorialSkipRefusal::NoPlaySession)
    );
    // A Local class is checked before anything the session holds.
    assert_eq!(
        s.tutorial_skip(ProfileClass::Remote),
        Err(TutorialSkipRefusal::NotLocal)
    );
    s.set_play(Some(local_play()));
    assert_eq!(s.tutorial_skip(LOCAL), Ok("alice"));

    // Only a bot known to be in the tutorial is offered the control, and
    // every refusal line is the label and the reason.
    let all = [
        TutorialSkipRefusal::NotLocal,
        TutorialSkipRefusal::NoFocusedBot,
        TutorialSkipRefusal::StateUnknown,
        TutorialSkipRefusal::NotInTutorial,
        TutorialSkipRefusal::NoPlaySession,
    ];
    let shown: Vec<_> = all
        .into_iter()
        .filter(|refusal| refusal.shows_control())
        .collect();
    assert_eq!(shown, [TutorialSkipRefusal::NoPlaySession]);
    for refusal in all {
        assert_eq!(
            refusal.line(),
            format!("{TUTORIAL_SKIP_LABEL}: {}", refusal.text())
        );
    }
}

#[test]
fn a_refused_skip_logs_one_line_and_saves_nothing() {
    let iso = IsolatedStores::enter("tutorial-skip-refused");
    let mut s = focused_alice(&iso, "v4", Some(false));
    let before = s.refusals();
    assert_eq!(
        skip(&mut s),
        Err("Skip tutorial: no active play session".to_string())
    );
    assert_eq!(s.refusals(), before + 1, "one refusal line");
    assert_eq!(s.tutorial_state("alice"), Some(false));
}

#[test]
fn a_skip_whose_cheat_cannot_be_queued_saves_nothing() {
    let iso = IsolatedStores::enter("tutorial-skip-unqueued");
    let mut s = focused_alice(&iso, "v5", Some(false));
    // A play session with no slot for alice: the enablement holds, the
    // owner refuses the cheat.
    s.set_play(Some(local_play()));
    assert_eq!(s.tutorial_skip(LOCAL), Ok("alice"));
    let before = s.refusals();
    assert_eq!(
        skip(&mut s),
        Err("Skip tutorial: bot is not running".to_string())
    );
    assert_eq!(s.refusals(), before + 1, "one refusal line");
    assert_eq!(
        s.tutorial_state("alice"),
        Some(false),
        "no cheat, no saved skip"
    );
    assert_eq!(s.tutorial_skip(LOCAL), Ok("alice"), "still offered");
}

#[test]
fn a_skip_queues_its_cheat_saves_the_profile_and_clicks_its_reply_away() {
    let iso = IsolatedStores::enter("tutorial-skip-done");
    let mut s = focused_alice(&iso, "v6", Some(false));
    s.set_play(Some(play_with_alice_slot()));
    alice_row(&mut s, "", false);
    let before = s.refusals();
    assert_eq!(skip(&mut s), Ok(()));
    assert_eq!(s.refusals(), before);
    assert_eq!(s.tutorial_state("alice"), Some(true));
    assert_eq!(
        s.tutorial_skip(LOCAL),
        Err(TutorialSkipRefusal::NotInTutorial),
        "the control leaves"
    );

    // The `setvar` reply lands in the tutorial box: no probe ever went out
    // (the state was known), yet the box is ours and drains exactly once.
    let (mut desk, _rx) = capture_desk();
    alice_row(&mut s, "set tutorial: to 1000", true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(staged(&desk), ack_click());
    desk.begin_game_input_frame();
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert!(staged(&desk).is_empty(), "the box drains exactly once");
}

#[test]
fn the_probe_reads_an_unknown_state_and_the_reply_enables_the_skip() {
    let iso = IsolatedStores::enter("tutorial-probe-reply");
    let mut s = focused_alice(&iso, "v7", None);
    s.set_play(Some(local_play()));
    let (mut desk, _rx) = capture_desk();
    alice_row(&mut s, "", false);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert!(staged(&desk).is_empty(), "no box, no click");

    // The reply fills the box: the core adopts the reading and clicks the
    // box away through the capture channel.
    alice_row(&mut s, "get tutorial: 3", true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(s.tutorial_state("alice"), Some(false));
    assert_eq!(s.tutorial_skip(LOCAL), Ok("alice"));
    assert_eq!(staged(&desk), ack_click());

    // A later reading of the finished tutorial is adopted too.
    alice_row(&mut s, "get tutorial: 1000", false);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(s.tutorial_state("alice"), Some(true));
}

#[test]
fn without_a_capture_channel_the_reply_box_is_never_clicked() {
    // The TUI: the probe goes out and its reply is adopted, and nothing is
    // ever staged for the box.
    let iso = IsolatedStores::enter("tutorial-probe-headless");
    let mut s = focused_alice(&iso, "v8", None);
    s.set_play(Some(local_play()));
    let mut desk = MapDesk::default();
    alice_row(&mut s, "", false);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    for _ in 0..3 {
        alice_row(&mut s, "get tutorial: 0", true);
        s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    }
    assert_eq!(s.tutorial_state("alice"), Some(false));
    assert!(staged(&desk).is_empty());
}

#[test]
fn remote_profiles_and_file_scenarios_send_no_probe_and_click_nothing() {
    let iso = IsolatedStores::enter("tutorial-probe-gated");
    for (label, class, owned) in [
        ("remote", ProfileClass::Remote, false),
        ("owned", LOCAL, true),
    ] {
        let mut s = focused_alice(&iso, label, None);
        s.set_play(Some(local_play()));
        let (mut desk, _rx) = capture_desk();
        alice_row(&mut s, "", false);
        s.pump_tutorial(class, owned, &mut desk).unwrap();
        // A box with no probe of ours behind it is another actor's.
        alice_row(&mut s, "Welcome to RuneScape", true);
        s.pump_tutorial(class, owned, &mut desk).unwrap();
        assert!(staged(&desk).is_empty(), "{class:?} owned={owned}");
        // Replies are still adopted: the reading is the engine's.
        alice_row(&mut s, "get tutorial: 7", false);
        s.pump_tutorial(class, owned, &mut desk).unwrap();
        assert_eq!(s.tutorial_state("alice"), Some(false));
    }
}
