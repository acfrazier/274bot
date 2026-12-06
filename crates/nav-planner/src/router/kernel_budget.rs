//! Split from the monolithic router; see [`super`] for the module docs.
//!
//! The budgeted kernel search is split by domain: [`seed`] allocates and
//! seeds the run, [`expansion`] holds the expansion state and candidate
//! relaxation, [`footprint`] and [`teleports`] relax the transport layers,
//! and [`search_loop`] drives the loop.
mod expansion;
mod footprint;
mod search_loop;
mod seed;
mod teleports;

pub(crate) use search_loop::search_kernel_budget;
pub(crate) use search_loop::KernelRun;
