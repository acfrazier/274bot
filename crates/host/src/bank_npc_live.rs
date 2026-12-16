//! Live BankBudget fetch at real packed banks, from the street.
//!
//! Every leg runs a real planned session — Walk, Open, Withdraw, Wear (which
//! closes the bank on 289) — through the production pump: the script pump
//! ([`super::step_nav_bot`]) or the panel/TUI pump
//! ([`super::step_walk_arm_follow`]), once per player tick. Legs cover
//! Varrock West, Draynor, Falador East and Al Kharid, each with the booth
//! (a booth-only stand table, so Open can only click a booth) and banker
//! (the real table, whose Open tries the tellers first), through both owners.
//! A leg passes only when the bronze dagger seeded into the bank ends up worn,
//! the seeded bones remain carried, and Open used the expected access: the
//! booth next to the player, or a banker.
//!
//! Sets a throwaway `HOME` it removes on the way out, points cache at the
//! engine with `BOT_CACHE_DIR`, and defaults the game port to the
//! orchestrator tunnel `45594`.
//!
//! `LIVE=1 cargo test -p host-play --lib live_bankbudget_fetch_from_the_street -- --ignored --nocapture --test-threads=1`
//!
//! The Mage Arena ignored proof runs a real-Play native Select/Open/Deposit/
//! Withdraw/Close script at the cellar without manufacturing a packed stand.
//! It saves JSON and a CPU-rendered PNG below `LIVE_EVIDENCE_DIR`.
//!
//! `LIVE=1 GATHERER_NAV_PACK=<pack> GATHERER_ENGINE_DIR=<engine> GATHERER_CATALOG_ROOT=<catalog> GATHERER_GAME_PORT=<port> GATHERER_HTTP_PORT=<port> LIVE_EVIDENCE_DIR=<evidence-root> cargo test -p host-play --lib live_mage_teller_native_real_play_receipt -- --ignored --nocapture --test-threads=1`

mod burst_frame;
mod burst_observe;
mod burst_script;
mod burst_tests;
mod burst_types;
mod drive;
mod leg_types;
mod teller_live;
mod teller_script;
mod teller_types;
mod ten_guest;

pub use drive::live_bankbudget_fetch_from_the_street;
pub use teller_live::live_mage_teller_native_real_play_receipt;
#[cfg(test)]
pub(super) use teller_live::render_teller_frame;
pub use ten_guest::live_ten_guest_shared_bank_pick_full_retry_burst;
