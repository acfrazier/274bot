//! Selected content contracts for server-ordered input.
//!
//! These immutable facts authorize no input on their own. Ordinary checked
//! interactions do not use this catalog. Generation joins content aliases to
//! the selected cache and proves the synchronous paths before publication.

mod bank;
mod catalog;
mod contracts;
mod input;
mod npc_transforms;
mod props;
mod request;
mod wire;

pub use bank::*;
pub(crate) use catalog::CatalogWire;
pub use catalog::ServerOrderedCatalog;
pub use contracts::*;
pub use input::*;
pub use npc_transforms::*;
pub use props::ComponentProperties;
pub use request::*;
