//! Legal outbound send table: every `ClientProt` from `client_prot.rs` has
//! a `LEGAL_SEND` row (opcode id + fixed length, `-1` variable). The typed
//! `Send` constructors are the builders the kernel and host use. The internal
//! sink writes an ISAAC-encrypted opcode and plaintext payload. Anticheat/event
//! packets are `pub` in the table but
//! unused by the kernel.

mod effects;
mod errors;
mod records;
mod registry;
mod send;
mod send_builders;
mod send_social;
mod sink;
mod wire;

#[doc(hidden)]
pub use sink::Out;

pub use effects::{effects, Effect, PacketEffects};
pub use errors::{AbuseReason, Base37Name, PacketError, PacketLength};
pub use records::{CycleLogic1, CycleLogic2, MinimapTrailer, MouseMoveRecord};
pub use registry::{
    legal_sends_for, packet_metadata, LegalSend, PacketCategory, PacketMetadata, LEGAL_SEND,
};
pub use send::Send;
pub use wire::{map_client_prot, ClientProt, ClientProt289, ClientProt377};
