use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::identity::Settlement;
use host_play::local_state::{LocalStateService, StateRoot};
use host_play::InstancePermit;

use super::*;
use crate::command::{Completion, DrawSwitch, OperatorCommand, RasterMode};
use crate::surface::{SlotAttach, SlotSurface, SpawnProfile};
use crate::{Models, OperatorSession, Setting, SettingStatus, Targets};

struct BareSurface;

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

fn scratch_root(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "274bot-friendly-prefs-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch root");
    dir
}

fn open_ready_session(root_dir: &std::path::Path) -> OperatorSession<()> {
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

#[test]
fn serde_default_and_absent_friendly_targets_key_preserve_backward_compatibility() {
    let empty_cfg: FriendlyTargetConfig =
        serde_json::from_str("{}").expect("deserialize empty JSON object");
    assert!(empty_cfg.treat_vault_profiles_as_friendly());
    assert!(empty_cfg.extra_friendly_names().is_empty());

    let dirty_cfg: FriendlyTargetConfig =
        serde_json::from_str(r#"{"extra_friendly_names":["  Alice_1 ","ALICE 1","  Bob  "]}"#)
            .expect("deserialize partial friendly_targets");
    assert!(dirty_cfg.treat_vault_profiles_as_friendly());
    assert_eq!(dirty_cfg.extra_friendly_names(), &["alice_1", "bob"]);

    let root_dir = scratch_root("fresh-store");
    let session = open_ready_session(&root_dir);
    let loaded = session.friendly_target_config();
    assert!(loaded.treat_vault_profiles_as_friendly());
    assert!(loaded.extra_friendly_names().is_empty());
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[test]
fn operator_commands_toggle_vault_lockout_and_add_remove_normalized_extra_friendlies() {
    let root_dir = scratch_root("commands");
    let mut session = open_ready_session(&root_dir);

    submit_and_wait_friendly(
        &mut session,
        OperatorCommand::SetTreatVaultProfilesAsFriendly(false),
    );
    assert!(!session
        .friendly_target_config()
        .treat_vault_profiles_as_friendly());

    session.stage_extra_friendly_name("  Wildy_Ally  ");
    submit_and_wait_friendly(&mut session, OperatorCommand::AddExtraFriendlyName);
    session.stage_extra_friendly_name("wildy ally");
    submit_and_wait_friendly(&mut session, OperatorCommand::AddExtraFriendlyName);
    session.stage_extra_friendly_name("Second Friend");
    submit_and_wait_friendly(&mut session, OperatorCommand::AddExtraFriendlyName);
    assert_eq!(
        session.friendly_target_config().extra_friendly_names(),
        &["wildy_ally", "second friend"]
    );

    session.stage_extra_friendly_name("WILDY ALLY");
    submit_and_wait_friendly(&mut session, OperatorCommand::RemoveExtraFriendlyName);
    assert_eq!(
        session.friendly_target_config().extra_friendly_names(),
        &["second friend"]
    );
    let _ = std::fs::remove_dir_all(&root_dir);
}

fn submit_and_wait_friendly(session: &mut OperatorSession<()>, cmd: OperatorCommand) {
    let req = session
        .submit(cmd, Targets::Application, &mut BareSurface)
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
        assert!(Instant::now() < deadline, "friendly command settle timeout");
        std::thread::sleep(Duration::from_millis(2));
    }
    session.poll_preferences(&mut BareSurface);
    let rep = session.commands().report(req).expect("command report");
    assert!(rep
        .members()
        .iter()
        .all(|m| matches!(m.terminal(), Some(Settlement::Completed(Completion::Done)))));
    assert!(matches!(
        session.setting_status(Setting::FriendlyTargets),
        SettingStatus::Saved
    ));
}
