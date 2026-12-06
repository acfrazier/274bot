//! Shared driver, snapshot, settle and host-log vocabulary for the
//! traveller tree.
//!
//! The sibling modules resolve this vocabulary through `use super::*` from
//! [`super`]; [`super`] imports it once through a glob so the traveller file
//! stays wiring and API instead of a 60-name import block.

pub(super) use api::hostlog::{Category, Level};
pub(super) use api::interact::{
    press, ActionSpec, Driver, Interactions, OpTarget, SendReason, SendResult,
};
pub(super) use api::query::{ChatQueryExt, Query, SceneQuery};
pub(super) use api::settle::{arrived, Evidence, Outcome, Settle, SettleOptions};
pub(super) use api::snapshot::{
    GameSnapshot, LocView, NpcView, ReadContext, WidgetView, WorldTile,
};
pub(super) use client::dash3d::CollisionFlag;
