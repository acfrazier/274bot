//! Fixture seams of the operator session: the spawn, asset-startup and resource
//! probe overrides, the direct vault and write-gate access and the Play and
//! slot IO replacement the lifecycle tests use.

#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;
#[cfg(any(test, feature = "test-support"))]
use host_play::Play;
#[cfg(any(test, feature = "test-support"))]
use vault::Vault;

#[cfg(any(test, feature = "test-support"))]
use super::tutorial;
#[cfg(any(test, feature = "test-support"))]
use super::OperatorSession;
#[cfg(any(test, feature = "test-support"))]
use crate::fleet::Fleet;
#[cfg(any(test, feature = "test-support"))]
use crate::resources::Resources;

#[cfg(any(test, feature = "test-support"))]
impl<Io> OperatorSession<Io> {
    /// Fixture seam: spawn attaches the arm to the play without a worker
    /// thread, so lifecycle tests never contact a server.
    pub fn set_spawn_workers(&mut self, on: bool) {
        self.spawn_workers = on;
    }

    /// Fixture seam: spawned workers skip client asset startup and go
    /// straight to the login queue (a fake login server needs no cache).
    pub fn set_bypass_asset_startup(&mut self, on: bool) {
        self.bypass_asset_startup = on;
    }

    /// Fixture seam: the meter reads its process counters from `probe`
    /// (a failing, unsupported or counting probe) instead of the OS.
    pub fn set_resource_probe(&mut self, probe: fn() -> crate::resources::ProcessProbe) {
        self.resources = Resources::with_probe(probe);
    }
    /// Number of process probes published by the resource-meter worker.
    pub fn resource_probe_generation(&self) -> u64 {
        self.resources.probe_generation()
    }

    /// Whether the resource meter is still waiting for its worker's result.
    pub fn resource_probe_in_flight(&self) -> bool {
        self.resources.probe_in_flight()
    }

    /// Direct vault access for fixture setup. Settles queued writes first
    /// and lets the next write snapshot whatever the fixture persisted. A
    /// joined vault's fixture writes go through both stores.
    #[cfg(any(test, feature = "test-support"))]
    pub fn vault_mut(&mut self) -> Option<&mut Vault> {
        self.flush_writes();
        self.writer = None;
        let service = self.vault_state.clone();
        let vault = self.vault_for_write()?;
        vault.set_fixture_writer(Arc::new(move |store, changes| {
            host_play::profile_vault::ProfileStore::for_vault(store, service.clone())?
                .commit(changes)
        }));
        Some(vault)
    }

    /// Held by the writer while it gathers and commits a batch; holding it
    /// queues several writes into one batch.
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_gate(&self) -> Arc<std::sync::Mutex<()>> {
        Arc::clone(&self.write_gate)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_vault(&mut self, vault: Option<Vault>) {
        self.flush_writes();
        self.vault = vault;
        self.adopt_fixture_state();
        self.profiles_generation = self.profiles_generation.wrapping_add(1);
        self.writer = None;
    }

    pub fn set_play(&mut self, play: Option<Play>) {
        if let Some(play) = play.as_ref() {
            self.frames.bind_world(play.world(), play.map_members());
        }
        self.play = play;
        self.tutorial = tutorial::TutorialProbe::default();
    }

    pub fn insert_slot_io(&mut self, name: &str, io: Io) {
        self.slots.insert(name.to_string(), io);
    }

    pub fn fleet_mut(&mut self) -> &mut Fleet {
        &mut self.fleet
    }
}
