//! Opening a bot that already has a live worker keeps its arm and mints no
//! slot key, so the next spawned slot's arm and script stay in step.

use std::sync::Arc;

use host_play::{PlayOptions, SlotArm, Transport};

use crate::pref_test_session::BareSurface;
use crate::test_support::{empty_play, FixtureProfile, IsolatedStores, VaultFixture};
use crate::OperatorSession;

fn session_with_alice(stores: &IsolatedStores) -> OperatorSession<()> {
    let directory = stores.dir().join("fixture");
    std::fs::create_dir_all(&directory).expect("create fixture root");
    let vault_path = directory.join("vault");
    let mut vault = VaultFixture::create(&vault_path, "test-passphrase-01");
    vault.put(FixtureProfile::new("alice", "pw").uid(1));
    let play = empty_play(&PlayOptions {
        host: "127.0.0.1".into(),
        transport: Transport::Tcp,
        port: 43594,
        cache_dir: directory.join("cache").to_string_lossy().into_owned(),
        lowmem: true,
        mainland: false,
    });
    let mut core = OperatorSession::<()>::new();
    core.set_spawn_workers(false);
    core.bind_local_state(host_play::profile_vault::fixture_service(&vault_path));
    vault.start_session(&mut core, play);
    core
}

fn live_arm(core: &OperatorSession<()>) -> Arc<SlotArm> {
    core.play
        .as_ref()
        .and_then(|play| play.arm("alice"))
        .expect("alice has a live arm")
}

#[test]
fn opening_a_live_bot_keeps_its_arm_and_mints_no_slot_key() {
    let stores = IsolatedStores::enter("open-live-slot-no-key");
    let mut core = session_with_alice(&stores);

    let before_spawn = SlotArm::minted_on_thread_for_test();
    core.open_slot("alice", &mut BareSurface)
        .expect("first open");
    assert_eq!(SlotArm::minted_on_thread_for_test(), before_spawn + 1);
    let arm = live_arm(&core);

    for _ in 0..3 {
        core.open_slot("alice", &mut BareSurface).expect("reopen");
    }

    assert_eq!(
        SlotArm::minted_on_thread_for_test(),
        before_spawn + 1,
        "reopening a live bot minted a slot key"
    );
    assert!(Arc::ptr_eq(&arm, &live_arm(&core)));
}
