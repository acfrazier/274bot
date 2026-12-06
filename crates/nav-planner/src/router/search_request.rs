//! Split from the monolithic router; see [`super`] for the module docs.
//!
//! The cooperative request pipeline is split by domain: [`shape`] holds the
//! allocation shape and reservation metadata, [`run`] dispatches a request to
//! its cursor search, and [`quest_gates`] diagnoses quest gates on a finished
//! route.
mod quest_gates;
mod run;
mod shape;

pub(crate) use run::run_search_request;
pub use run::SearchRequest;
pub use shape::SearchPreflight;
pub use shape::SearchRequestShape;
pub use shape::SearchReservation;
