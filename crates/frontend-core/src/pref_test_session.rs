//! Test fixture shared by the preference round-trip tests: a bare-surface session bound to a
//! scratch local-state root, and a submit-and-settle helper for one saved setting.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::identity::Settlement;
use host_play::local_state::{LocalStateService, StateRoot};
use host_play::InstancePermit;

use crate::command::{Completion, DrawSwitch, OperatorCommand, RasterMode};
use crate::surface::{SlotAttach, SlotSurface, SpawnProfile};
use crate::{Models, OperatorSession, Setting, SettingStatus, Targets};

pub(crate) struct BareSurface;

impl SlotSurface for BareSurface {
    type Io = ();

    fn attach(
        &mut self,
        _name: &str,
        profile: &mut SpawnProfile<'_>,
        _retained: Option<()>,
    ) -> SlotAttach<()> {
        profile.set_raster(RasterMode::Off);
        SlotAttach::new((), None, None)
    }

    fn lifetime_reset(&mut self, _name: &str, _walk_was_armed: bool) {}

    fn released(&mut self, _name: &str) {}

    fn models(&mut self) -> Models<'_> {
        Models::none()
    }

    fn draw_changed(&mut self, _switch: DrawSwitch, _on: bool) {}
}

/// A fresh empty scratch state root for `label`.
pub(crate) fn scratch_root(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("274bot-prefs-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch root");
    dir
}

/// A session bound to the state under `root_dir`, with its preferences store ready.
pub(crate) fn open_ready_session(root_dir: &Path) -> OperatorSession<()> {
    let service = LocalStateService::open_process(StateRoot::new(root_dir.to_path_buf()));
    let mut session: OperatorSession<()> = OperatorSession::new(InstancePermit::SkipLock);
    session.set_spawn_workers(false);
    session.bind_local_state(Arc::clone(&service));
    let _ = session.adopt_operator_preferences();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !session.preferences().expect("bound").ready() {
        let _ = session.preferences().expect("bound").reload();
        session.poll_preferences(&mut BareSurface);
        assert!(Instant::now() < deadline, "preferences store ready timeout");
        std::thread::sleep(Duration::from_millis(2));
    }
    session.poll_preferences(&mut BareSurface);
    session
}

/// Submit `command`, wait until it settles `Done`, and assert `setting` reads as saved.
pub(crate) fn submit_and_wait(
    session: &mut OperatorSession<()>,
    command: OperatorCommand,
    setting: Setting,
) {
    let req = session
        .submit(command, Targets::Application, &mut BareSurface)
        .expect("admitted")
        .request();
    assert!(session.wait_preference_writes_for_test(Duration::from_secs(10)));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !session
        .commands()
        .report(req)
        .is_some_and(|rep| rep.is_settled())
    {
        let _ = session.preferences().expect("bound").reload();
        session.poll_preferences(&mut BareSurface);
        assert!(Instant::now() < deadline, "command settle timeout");
        std::thread::sleep(Duration::from_millis(2));
    }
    session.poll_preferences(&mut BareSurface);
    let rep = session.commands().report(req).expect("command report");
    assert!(rep
        .members()
        .iter()
        .all(|m| matches!(m.terminal(), Some(Settlement::Completed(Completion::Done)))));
    assert!(matches!(
        session.setting_status(setting),
        SettingStatus::Saved
    ));
}
