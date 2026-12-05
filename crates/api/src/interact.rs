//! Kernel interaction: menu presses, walks, login/close/answer sends. The
//! kernel talks to the send-side through [`Driver`] so tests can record
//! calls; the real driver maps to `Client::doAction`/`tryMove`/`out` and
//! never injects a raw opcode that skips ISAAC. A `true` return means the
//! driver accepted the send, not that the server applied it.

use client::client::{Client, MiniMenuAction};
use client::io::ClientRevision;

use crate::prot::Send;
use crate::snapshot::GameSnapshot;

mod approach;
mod dispatch;
mod driver;
mod identity;
mod labels;
mod native_menu;
mod opcodes;
mod ops_core;
mod ops_misc;
mod ops_session;
mod ops_widgets;
mod rows;
mod wire;

pub use approach::*;
pub use driver::*;
pub use identity::still_present;
pub use labels::{offers_operation, operation_of};
pub use native_menu::NativeMenuTarget;
pub use opcodes::{BUTTON_TARGET, MAX_COUNT, MAX_OPERATIONS, SCENE_READY};
pub use ops_core::{create_interactions, Interactions};
pub use rows::{pack_row_by_id, pack_row_by_name, shop_row_by_name};
pub use wire::*;

pub(crate) use opcodes::button_opcode;

/// Selected, source-proven facts for named server-ordered content operations.
pub mod server_ordered;
