#[path = "client_adapter_v8/dispatch.rs"]
mod dispatch;
#[path = "client_adapter_v8/interfaces.rs"]
mod interfaces;
#[path = "client_adapter_v8/modals.rs"]
mod modals;
#[path = "client_adapter_v8/objects.rs"]
mod objects;
#[path = "client_adapter_v8/projection.rs"]
mod projection;
#[path = "client_adapter_v8/rows.rs"]
mod rows;
#[path = "client_adapter_v8/trade.rs"]
mod trade;
#[path = "client_adapter_v8/values.rs"]
mod values;
#[path = "client_adapter_v8/world.rs"]
mod world;

pub(super) use dispatch::{action, read};
pub(super) use objects::install;
pub(crate) use objects::{new_object, ClientAdapterObjectShape};
pub(super) use world::posted_quest_rows;
