//! The operator's loadout list as the panel and TUI editors change it, the
//! form over it that the loadout rows of the command seam act on, and the
//! worn-slot layout and labels those editors share.

mod form;
mod store;
mod worn;

pub use form::LoadoutForm;
pub(crate) use store::Refused;
pub use store::{Loadouts, LoadoutsError, LoadoutsErrorKind};
pub use worn::{worn_slot_label, WORN_LAYOUT};
