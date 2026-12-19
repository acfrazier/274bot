#[expect(
    clippy::module_inception,
    reason = "public module path `client::client::Client` is used across the workspace"
)]
pub mod client;
#[cfg(feature = "scenario-observe")]
mod scenario_observe;
#[cfg(feature = "scenario-observe")]
pub use scenario_observe::{
    DecodedDomainDrain, DecodedDomainEvent, DecodedDomainFault, DecodedDomainSelection,
    DecodedDomainStamp, DecodedDomainVarpWitness, DecodedDomainWatermark, InventoryForm, VarpForm,
    MAX_DECODED_DOMAIN_EVENTS,
};
#[cfg(all(test, feature = "scenario-observe"))]
#[path = "scenario_observe_tests.rs"]
mod scenario_observe_tests;
pub use crate::core::build as client_build;
pub use crate::io::{ClientRevision, ServerProt289, SERVER_PROT_SIZES_289};
pub use crate::render::draw as client_draw;
pub use client::{
    CheatAdmission, CheatRefusal, CheatSend, Client, ClientAdoptionError, ClientGens, ClientNpc,
    ClientPlayer, DerivedSlot, GroundObjects, Scrollbar, APPLET_H, APPLET_W,
};
pub use client_build::ClientBuild;
pub mod config;
pub use config::ClientConfig;
pub mod game_shell;
mod ground_trace_289;
pub(crate) mod http_reply;
mod mouse_recorder_289;
mod outbound_289;
mod outbound_377;
pub mod packet_377;
#[cfg(test)]
pub(crate) mod reply_server;
pub use game_shell::GameShell;
pub mod key_codes;
pub use key_codes::lookup;
pub use key_codes::JavaKeyCode;
pub mod login_error;
pub use login_error::{LoginError, LoginStage, LoginTransportError};
pub mod mini_menu_action;
pub use mini_menu_action::MiniMenuAction;
pub mod present;
pub use present::{PresentTarget, TexturesTarget, WindowTarget};
pub mod skill;
pub use skill::Skill;
pub mod title_flames;
pub use title_flames::TitleFlames;
#[cfg(test)]
pub(crate) mod test_support;
