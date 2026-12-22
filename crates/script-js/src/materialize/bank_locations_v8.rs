//! Bounded catalog/air queries. Foreign predicates are called only by the
//! Rust loop; no route search or selection policy runs in JavaScript.
mod cook;
mod cook_lookup;
mod queries;
mod routes;
mod tiles;
mod values;

use crate::runtime::v8_runtime::Runtime;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    queries::install(runtime)?;
    routes::install(runtime)?;
    cook::install(runtime)
}
