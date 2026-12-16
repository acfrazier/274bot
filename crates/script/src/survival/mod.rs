//! Pure condition derivation and survival arithmetic.
pub mod hazard;

pub use hazard::{HazardStat, StepHazard};

pub mod condition;
pub mod cure;
pub mod eat;
pub mod guard;
pub mod math;
pub mod step;

pub use step::{Decision, Owner, SurvivalReport, SurvivalStep};

pub use cure::CurePoison;
pub use guard::{edible_item, hitpoints};
