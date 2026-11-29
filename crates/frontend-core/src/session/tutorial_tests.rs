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
//! channel (the TUI); the probe reply the skip followed, still the chat head,
//! or an older reading that arrives before the skip's own reply, undoes the
//! skip; a new account's character design sets the tutorial back to 1 after
//! the skip and the core believes the skip held, or sets it again more than
//! once; a probe the host refused counts as sent; a new game session or a new
//! play never probes again, or drops a skip's read-back.

use host_play::{InstancePermit, Play, PlayOptions, SlotArm};

use super::*;
use crate::surface::InputSender;
use crate::test_support::session::{install_vault, with_tutorial_skipped};
use crate::test_support::{empty_play, FixtureProfile, IsolatedStores, VaultFixture};
use crate::GameInputEvent;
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
    s.set_play(Some(play_with_alice_slot()));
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
    s.set_play(Some(play_with_alice_slot()));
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

/// The cheats queued on `alice`'s slot so far. Its slot never reaches a
/// game server, so nothing drains them.
fn queued(s: &OperatorSession<()>) -> Vec<String> {
    s.play_for_test().unwrap().queued_cheats_for_test("alice")
}

/// `alice`'s session ends and a new one starts (the host bumps the row's
/// `stream_epoch` at every boundary, `play_status.rs:674`), in a loaded
/// scene with an empty chat.
fn new_alice_session(s: &mut OperatorSession<()>) {
    {
        let mut rows = s.play_for_test().unwrap().statuses.lock().unwrap();
        let row = rows.iter_mut().find(|row| row.username == "alice").unwrap();
        row.stream_epoch = row.stream_epoch.wrapping_add(1);
    }
    alice_row(s, "", false);
}

/// A fresh account (`%tutorial = 0`): the probe went out and read 0, and
/// the operator skipped. Its queue holds the probe and the skip's setvar.
fn fresh_account_skipped(iso: &IsolatedStores, label: &str) -> (OperatorSession<()>, MapDesk) {
    let mut s = focused_alice(iso, label, None);
    s.set_play(Some(play_with_alice_slot()));
    let mut desk = MapDesk::default();
    alice_row(&mut s, "", false);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    alice_row(&mut s, "get tutorial: 0", true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(s.tutorial_state("alice"), Some(false));
    assert_eq!(skip(&mut s), Ok(()));
    assert_eq!(queued(&s), [TUTORIAL_PROBE, TUTORIAL_SKIP_CHEAT]);
    (s, desk)
}

#[test]
fn the_probe_reply_the_skip_followed_never_undoes_it() {
    let iso = IsolatedStores::enter("tutorial-skip-stale-head");
    let (mut s, mut desk) = fresh_account_skipped(&iso, "v9");
    // The pre-skip reply is still the chat head on every pump until the
    // engine answers the setvar.
    for _ in 0..3 {
        alice_row(&mut s, "get tutorial: 0", true);
        s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    }
    // An older reading turns up before the setvar's own reply: it was asked
    // before the skip (the engine answers one client's cheats in order).
    alice_row(&mut s, "Welcome to RuneScape.", true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    alice_row(&mut s, "get tutorial: 0", true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(s.tutorial_state("alice"), Some(true));
    assert_eq!(
        s.tutorial_skip(LOCAL),
        Err(TutorialSkipRefusal::NotInTutorial),
        "the control stays gone"
    );
    s.flush_writes();
    assert_eq!(
        s.durable_profile("alice")
            .and_then(|row| row.settings.tutorial_skipped),
        Some(true),
        "the durable row keeps the skip"
    );
    assert_eq!(
        queued(&s),
        [TUTORIAL_PROBE, TUTORIAL_SKIP_CHEAT],
        "no read-back before the setvar's reply"
    );
}

#[test]
fn a_fresh_accounts_skip_is_set_once_more_after_its_character_design_closes() {
    let iso = IsolatedStores::enter("tutorial-skip-kit-close");
    let (mut s, mut desk) = fresh_account_skipped(&iso, "v10");
    // The setvar's reply: the queued design-close script already ran in
    // that tick, so the read-back goes out now, once.
    alice_row(&mut s, TUTORIAL_SET_REPLY, true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    alice_row(&mut s, TUTORIAL_SET_REPLY, true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(
        queued(&s),
        [TUTORIAL_PROBE, TUTORIAL_SKIP_CHEAT, TUTORIAL_PROBE]
    );
    // The engine reads 1 (`tutorial_designed_character`): one more setvar,
    // and the skip stays saved meanwhile.
    alice_row(&mut s, "get tutorial: 1", true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(s.tutorial_state("alice"), Some(true));
    assert_eq!(
        queued(&s),
        [
            TUTORIAL_PROBE,
            TUTORIAL_SKIP_CHEAT,
            TUTORIAL_PROBE,
            TUTORIAL_SKIP_CHEAT
        ]
    );
    // Its reply, its own read-back, and 1000 stays: nothing more goes out.
    alice_row(&mut s, TUTORIAL_SET_REPLY, true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    alice_row(&mut s, "get tutorial: 1000", true);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    for head in ["Welcome to RuneScape.", "get tutorial: 1000"] {
        alice_row(&mut s, head, true);
        s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    }
    assert_eq!(
        queued(&s),
        [
            TUTORIAL_PROBE,
            TUTORIAL_SKIP_CHEAT,
            TUTORIAL_PROBE,
            TUTORIAL_SKIP_CHEAT,
            TUTORIAL_PROBE
        ]
    );
    assert_eq!(s.tutorial_state("alice"), Some(true));
    s.flush_writes();
    assert_eq!(
        s.durable_profile("alice")
            .and_then(|row| row.settings.tutorial_skipped),
        Some(true)
    );
}

#[test]
fn a_skip_still_below_1000_after_its_one_follow_up_is_offered_again() {
    let iso = IsolatedStores::enter("tutorial-skip-no-hold");
    let (mut s, mut desk) = fresh_account_skipped(&iso, "v11");
    for head in [
        TUTORIAL_SET_REPLY,
        "get tutorial: 1",
        TUTORIAL_SET_REPLY,
        "get tutorial: 1",
    ] {
        alice_row(&mut s, head, true);
        s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    }
    let sent = queued(&s);
    assert_eq!(
        sent.iter()
            .filter(|cheat| *cheat == TUTORIAL_SKIP_CHEAT)
            .count(),
        2,
        "the skip and exactly one follow-up: {sent:?}"
    );
    assert_eq!(s.tutorial_state("alice"), Some(false));
    assert_eq!(s.tutorial_skip(LOCAL), Ok("alice"), "offered again");
    // Later readings are adopted; no further cheat goes out on its own.
    for head in ["Welcome to RuneScape.", "get tutorial: 1"] {
        alice_row(&mut s, head, true);
        s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    }
    assert_eq!(queued(&s), sent);
}

#[test]
fn the_skips_read_back_resumes_in_the_next_game_session() {
    let iso = IsolatedStores::enter("tutorial-skip-new-session");
    let (mut s, mut desk) = fresh_account_skipped(&iso, "v12");
    // The session ends before the setvar's reply arrives: the host drops
    // queued cheats at the boundary, so the new session reads the engine.
    new_alice_session(&mut s);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(
        queued(&s),
        [TUTORIAL_PROBE, TUTORIAL_SKIP_CHEAT, TUTORIAL_PROBE]
    );
    alice_row(&mut s, "get tutorial: 1", false);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(
        queued(&s).last().map(String::as_str),
        Some(TUTORIAL_SKIP_CHEAT)
    );
}

#[test]
fn a_refused_probe_is_asked_again_and_a_new_session_or_play_probes_again() {
    let iso = IsolatedStores::enter("tutorial-probe-rearm");
    let mut s = focused_alice(&iso, "v13", None);
    s.set_play(Some(play_with_alice_slot()));
    let mut desk = MapDesk::default();
    alice_row(&mut s, "", false);
    // The slot leaves the game between the poll and the probe: the host
    // refuses it, so it was not sent.
    s.play_for_test()
        .unwrap()
        .statuses
        .lock()
        .unwrap()
        .iter_mut()
        .for_each(|row| row.ingame = false);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert!(queued(&s).is_empty());
    alice_row(&mut s, "", false);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(queued(&s), [TUTORIAL_PROBE]);
    // Accepted: once per session, however many pumps the reply takes.
    for _ in 0..3 {
        s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    }
    assert_eq!(queued(&s), [TUTORIAL_PROBE]);

    // The reply was lost with the session: the next session probes again.
    new_alice_session(&mut s);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(queued(&s), [TUTORIAL_PROBE, TUTORIAL_PROBE]);

    // A replacement play probes on its own slot.
    s.set_play(Some(play_with_alice_slot()));
    alice_row(&mut s, "", false);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(queued(&s), [TUTORIAL_PROBE]);
    assert_eq!(s.tutorial_state("alice"), None);
}

#[test]
fn an_identical_busy_refusal_after_an_earlier_busy_head_still_verifies_and_reverts() {
    let iso = IsolatedStores::enter("tutorial-identical-busy-refusal");
    let mut s = focused_alice(&iso, "v14", Some(false));
    s.set_play(Some(play_with_alice_slot()));
    let mut desk = MapDesk::default();
    let set_row = |s: &mut OperatorSession<()>, chat_head: &str, chat_seq: u64| {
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
            row.chat_seq = chat_seq;
            row.tutorial_pending = false;
        }
        s.poll_host();
    };

    // An earlier action (e.g. Map Teleport) left the busy refusal at the head.
    set_row(&mut s, "Please finish what you are doing first.", 10);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();

    s.submit_detached(OperatorCommand::SkipTutorial, Targets::Profile("alice"))
        .unwrap();
    assert_eq!(s.tutorial_state("alice"), Some(true));
    assert_eq!(queued(&s), [TUTORIAL_SKIP_CHEAT]);

    // Unchanged seq: still waiting for the skip's own reply.
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(queued(&s), [TUTORIAL_SKIP_CHEAT]);

    // Engine refuses the skip with a new occurrence of the exact same line.
    set_row(&mut s, "Please finish what you are doing first.", 11);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(queued(&s), [TUTORIAL_SKIP_CHEAT, TUTORIAL_PROBE]);

    // Read-back shows tutorial is still 0 -> queues one bounded retry.
    set_row(&mut s, "get tutorial: 0", 12);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(
        queued(&s),
        [TUTORIAL_SKIP_CHEAT, TUTORIAL_PROBE, TUTORIAL_SKIP_CHEAT]
    );

    // Engine refuses the retry with another identical busy line -> final read-back.
    set_row(&mut s, "Please finish what you are doing first.", 13);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(
        queued(&s),
        [
            TUTORIAL_SKIP_CHEAT,
            TUTORIAL_PROBE,
            TUTORIAL_SKIP_CHEAT,
            TUTORIAL_PROBE,
        ]
    );

    // Still 0 after the one retry -> reverts saved state and re-offers Skip.
    set_row(&mut s, "get tutorial: 0", 14);
    s.pump_tutorial(LOCAL, false, &mut desk).unwrap();
    assert_eq!(s.tutorial_state("alice"), Some(false));
    assert_eq!(s.tutorial_skip(LOCAL), Ok("alice"));
}
