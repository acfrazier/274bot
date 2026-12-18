//! Quester v2: thin Questionable-style quest choreography sitting on top of
//! shared Rust host capabilities (`acquire`, `prep::{gear, food, juggle, preflight}`,
//! `bank`, `nav`, and Neural PvE combat by default).

mod bank_scan;
mod card;
pub mod combat;
mod combat_helpers;
mod custom;
mod custom_ball;
mod custom_death;
mod custom_digsite;
mod custom_hauntedmine;
mod custom_hauntedmine_boss;
mod custom_horror;
mod custom_ikov;
mod custom_lock;
mod custom_misc;
mod custom_mm;
mod custom_mm_temple;
mod custom_mortton;
mod custom_regicide;
mod custom_sheep;
mod custom_upass;
mod custom_viking;
pub mod dialogue;
mod emit;
pub mod exec;
mod exec_approach;
mod exec_equip;
mod exec_interact;
mod exec_lookup;
mod exec_repeat;
mod exec_skip;
#[cfg(test)]
mod exec_tests;
mod exec_use;
mod exec_widget;
mod passive_eat;
pub mod registry;
pub mod runner;
mod runner_progress;
pub mod schema;
mod schema_validate;
pub mod ui_state;

pub use card::CARD;
pub use runner::QuesterV2;
pub use schema::{QuestDoc, QuestSequence, QuestStep};
pub use ui_state::{clear_ui_state, publish_ui_state, read_ui_state, QuesterUiSnapshot};
