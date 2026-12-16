//! Snapshot decoding, rebuilds, varbit reads, and shared config/model caches
//! bridging `crates/client` into `api::snapshot::GameSnapshot`.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use api::obj_names::ItemDefView;
use api::snapshot::state::{
    InvIfaceGate, LocRows, LocRowsKey, ProjectionDefCache, ProjectionModelExtent,
    ProjectionModelKey,
};
use api::snapshot::*;
use api::{ClientGens, Skill};
use client::client::Client;
use client::client::ClientNpc;
use client::config::if_type::{ButtonType, ComponentType, IfType, IfTypeView};
use client::config::{Cache, ObjType};
use client::dash3d::client_entity::ClientEntity;
use client::dash3d::CollisionMap;

use crate::client_handle::Client as AdaptedClient;
use crate::convert::from_client_gens;
use crate::obj_names::item_def_from_obj;

const REPLAY_ZONE_WORDS: usize = 3;

mod client_adapter_cache;
mod config_models;
mod decode;
mod rebuild;
mod varbit;

#[cfg(feature = "test-support")]
pub use client_adapter_cache::{
    clear_client_adapter_cache_for_tests, isolate_client_adapter_cache_for_tests,
    set_client_adapter_cache_for_tests, ClientAdapterCacheTestIsolation,
};
#[doc(hidden)]
pub use client_adapter_cache::{client_adapter_cache, ClientAdapterCache, ItemIconPixels};
pub use config_models::{config_models, ConfigModels};
pub(crate) use decode::npc_menu_form;
pub use decode::{
    actor_observation, attacked_by_player, cache_held_ops, menu_entries, tab_inv_component,
    PLAYER_FACE_BASE,
};
pub use varbit::{varbit_value, VarbitObservation, VarbitUnavailable, VarbitValue};

use decode::{loc_dirty_bits, track};

/// Zero-copy backing wrapper exposing `client::dash3d::CollisionMap` as
/// `api::snapshot::CollisionBacking`.
pub(super) struct SharedCollisionMap(pub(super) Arc<CollisionMap>);

impl CollisionBacking for SharedCollisionMap {
    fn flat_flags(&self) -> &[i32] {
        self.0.flat_flags()
    }
}

/// Internal deref adapter so migrated `impl GameSnapshot` decoder blocks compile
/// inside `client-adapter` without touching method bodies.
pub(super) struct Snap<'a>(pub(super) &'a mut GameSnapshot);

impl Deref for Snap<'_> {
    type Target = GameSnapshot;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl DerefMut for Snap<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

/// Extension methods decoding live `Client` state into `api::snapshot::GameSnapshot`.
pub trait SnapshotExt {
    /// Refresh one snapshot family from `client`.
    fn rebuild_family(&mut self, client: &AdaptedClient, family: Family) -> bool;

    /// Refresh all families whose generation moved since the previous rebuild.
    fn rebuild(&mut self, client: &AdaptedClient) -> bool;

    /// Refresh all families using an explicit `PLAYER_INFO` packet delta.
    fn rebuild_from_drain(&mut self, client: &AdaptedClient, packet_delta: u64) -> bool;

    /// Refresh all families at a specific receive-observation instant.
    fn rebuild_from_drain_at(
        &mut self,
        client: &AdaptedClient,
        packet_delta: u64,
        received_at: Instant,
        host_service_delay: Option<Duration>,
    ) -> bool;
}

impl SnapshotExt for GameSnapshot {
    fn rebuild_family(&mut self, client: &AdaptedClient, family: Family) -> bool {
        Snap(self).rebuild_family(client.as_raw(), family)
    }

    fn rebuild(&mut self, client: &AdaptedClient) -> bool {
        Snap(self).rebuild(client.as_raw())
    }

    fn rebuild_from_drain(&mut self, client: &AdaptedClient, packet_delta: u64) -> bool {
        Snap(self).rebuild_from_drain(client.as_raw(), packet_delta)
    }

    fn rebuild_from_drain_at(
        &mut self,
        client: &AdaptedClient,
        packet_delta: u64,
        received_at: Instant,
        host_service_delay: Option<Duration>,
    ) -> bool {
        Snap(self).rebuild_from_drain_at(
            client.as_raw(),
            packet_delta,
            received_at,
            host_service_delay,
        )
    }
}
