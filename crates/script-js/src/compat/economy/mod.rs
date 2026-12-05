//! The economy and skilling families on the step-machine host: the thin
//! rows, one module per core.
//!
//! The gameplay policy — `Shop` with its 10/5/1 batching, the clue Duel
//! Arena protocol, `lightFire` and the burn lanes, `Trade` and
//! `driveActivePartnerTrade`, `ChatDialog` and the dialogue drive — lives
//! in [`script::economy`], surface-neutral. These modules run each core as
//! a [`crate::machine`] family: they decode the start arguments, fail the
//! row with a callback's throw, lend the row's `Cx` to the core as its
//! [`script::economy::Host`] ([`crate::compat::economy_host`]), and map
//! each core poll onto the row's step. JavaScript starts a family and
//! awaits one completion.

pub(crate) mod dialog;
pub(crate) mod duel;
pub(crate) mod fire;
pub(crate) mod production;
pub(crate) mod shop;
pub(crate) mod trade;
