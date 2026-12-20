//! Revision-377 runtime for every decoded Java inbound operation.
//! Decode and resource validation finish before application. Unknown packets
//! fail closed; none can enter a 274/289 wire handler.
use super::*;
use crate::client::packet_377::{decode_packet_377, entity_377::*, Operation377 as O};
#[cfg(test)]
use crate::client::packet_377::{
    interface_packet_377::InterfaceOperation377 as I,
    player_info_377::{PlayerAppearance377, PlayerInfo377, PlayerUpdateBlock377 as P},
    rebuild_377::Rebuild377,
    PacketContext377, ReferenceKind377 as R,
};

#[path = "runtime_377/actors.rs"]
mod actors;
#[path = "runtime_377/appearance.rs"]
pub(super) mod appearance;
#[path = "runtime_377/dispatch.rs"]
mod dispatch;
#[path = "runtime_377/interface.rs"]
mod interface;
#[path = "runtime_377/inventory.rs"]
mod inventory;
#[path = "runtime_377/location.rs"]
mod location;
#[path = "runtime_377/misc.rs"]
mod misc;
#[path = "runtime_377/preflight.rs"]
mod preflight;
#[path = "runtime_377/rebuild.rs"]
mod rebuild;
#[cfg(test)]
#[path = "runtime_377/tests.rs"]
mod tests;
#[path = "runtime_377/zone.rs"]
mod zone;
