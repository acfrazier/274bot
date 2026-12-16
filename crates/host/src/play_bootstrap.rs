//! Bootstrap a Play: the launch options, the connection each slot uses, the
//! assembled Play, and the run entry points. The name minting, host checks
//! and shared client template live in `names`, `network` and `template`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::login_queue::LoginQueue;
use api::host_log;
use api::hostlog::{Category, Level};
use api::snapshot::WorldTile;
use client_adapter::client_types::ClientConfig;
use client_adapter::config::{Cache, IfType, IfTypeMut};
use client_adapter::Client;
use nav_planner::world::NavWorld;
use parking_lot::Mutex as QueueMutex;

use vault::Profile;

#[cfg(any(
    test,
    feature = "live-harness",
    feature = "test-support",
    feature = "memory-profile"
))]
use super::{catalog_core, paired_core};
use super::{
    quest_pair, FrameBuf, Play, PlayHarnesses, PlayNav, PlayScripting, PlaySlots, PlayWorldAssets,
    ServerProfile, SlotInput,
};

mod names;
mod network;
mod template;

#[cfg(feature = "scenario-luau")]
pub(crate) use names::mint_live_names_with;
pub use names::{
    live_vault_passphrase, mint_game_password, mint_live_entries, mint_live_names,
    mint_vault_passphrase, profile_password,
};
pub use network::{is_loopback_host, validate_play_host};
use template::load_template;
pub use template::{SharedClientTemplate, ValidatedTemplate};

/// The loaded pack's wilderness zones, read through the seam a script surface queries. Built once
/// per Play; a start and a query only clone or borrow its `Arc`.
#[derive(Debug)]
struct PackWilderness(Arc<nav_planner::transport::WildernessRules>);

impl script::surface::WildernessLevels for PackWilderness {
    fn level(&self, tile: WorldTile) -> i32 {
        self.0.level(tile)
    }
}

fn wilderness_levels_of(world: Option<&NavWorld>) -> Arc<dyn script::surface::WildernessLevels> {
    world.map_or_else(script::surface::no_wilderness, |world| {
        Arc::new(PackWilderness(world.wilderness_rules()))
    })
}

/// Connection settings shared by every spawned slot.
#[derive(Clone)]
pub struct PlayOptions {
    pub host: String,
    pub transport: client_adapter::Transport,
    pub port: u16,
    pub cache_dir: String,
    pub lowmem: bool,
    /// After scene 2, queue rs2b0t `mainlandAccount` tele+setvar (no relog).
    pub mainland: bool,
}

/// Production launch input. Connection fields come only from the immutable
/// profile; `PlayOptions` remains the legacy 274 caller interface.
#[derive(Clone)]
pub struct ProfilePlayOptions {
    pub profile: Arc<ServerProfile>,
    pub mainland: bool,
}

#[derive(Clone)]
pub(super) enum PlayConnection {
    Direct(PlayOptions),
    Bound {
        template: Arc<SharedClientTemplate>,
        mainland: bool,
    },
}

impl PlayConnection {
    pub(super) fn profile(&self) -> Option<&Arc<ServerProfile>> {
        match self {
            Self::Direct(_) => None,
            Self::Bound { template, .. } => Some(template.profile()),
        }
    }

    /// World type for scripts: the bound profile's, `Unknown` with no profile.
    pub(super) fn world_members(&self) -> api::selected::Truth {
        self.profile()
            .map_or(api::selected::Truth::Unknown, |profile| {
                profile.world_members_truth()
            })
    }

    pub(super) fn require_bot_operation(&self) -> Result<(), String> {
        self.profile()
            .map_or(Ok(()), |profile| profile.require_bot_operation())
    }

    pub(super) fn profile_class(&self) -> crate::ProfileClass {
        match self {
            Self::Direct(options) => crate::profile::profile_class(
                options.transport,
                std::iter::once(options.host.as_str()),
            ),
            Self::Bound { template, .. } => template.profile().profile_class(),
        }
    }

    pub(super) fn game_host(&self) -> &str {
        match self {
            Self::Direct(options) => options.host.as_str(),
            Self::Bound { template, .. } => template.profile().client().game_host(),
        }
    }

    pub(super) fn game_port(&self) -> u16 {
        match self {
            Self::Direct(options) => options.port,
            Self::Bound { template, .. } => template.profile().client().game_port(),
        }
    }
}

/// Nav pack path: `$NAV_PACK`, else `~/.274bot/274bot.navpack` (same rule
/// as the panel picker; host-play must not depend on panel).
pub fn default_pack_path() -> std::path::PathBuf {
    match std::env::var("NAV_PACK") {
        Ok(p) => std::path::PathBuf::from(p),
        Err(_) => match client_adapter::transport::operator_home() {
            Ok(home) => std::path::PathBuf::from(format!("{home}/.274bot/274bot.navpack")),
            Err(_) => std::path::PathBuf::from(".274bot/274bot.navpack"),
        },
    }
}

impl Play {
    /// Shared construction for the public `run*` entry points: one login
    /// FIFO, one shared cache/iface template, and the per-slot script/cheat
    /// maps. `per_frame` starts as a no-op — slots stay draw-off (headless)
    /// until a caller's own per-frame hook turns a slot's renderer on.
    pub(super) fn new(options: &PlayOptions) -> Play {
        assert_eq!(
            options.transport,
            client_adapter::Transport::Tcp,
            "direct PlayOptions supports only tcp"
        );
        let (cache, ifaces, ifaces_mut_template) = load_template(&options.cache_dir);
        let cache = Arc::new(cache);
        let world = NavWorld::load_pack(&default_pack_path()).ok().map(Arc::new);
        let wilderness_rules = wilderness_levels_of(world.as_deref());
        Self::assemble(
            PlayConnection::Direct(options.clone()),
            None,
            (cache, Arc::new(ifaces), Arc::new(ifaces_mut_template)),
            world,
            wilderness_rules,
            None,
        )
    }

    pub(super) fn from_template(
        template: Arc<SharedClientTemplate>,
        mainland: bool,
        state: Option<Arc<super::local_state::LocalStateService>>,
    ) -> Play {
        let wilderness_rules = template.wilderness_rules();
        Self::assemble(
            PlayConnection::Bound {
                template: Arc::clone(&template),
                mainland,
            },
            template.game_data.clone(),
            (
                Arc::clone(&template.tables.cache),
                Arc::clone(&template.tables.ifaces),
                Arc::clone(&template.tables.ifaces_mut),
            ),
            template.world.clone(),
            wilderness_rules,
            state,
        )
    }

    fn assemble(
        connection: PlayConnection,
        game_data: Option<Arc<api::game_data::SelectedGameData>>,
        (cache, ifaces, ifaces_mut_template): SharedTableHandles,
        world: Option<Arc<NavWorld>>,
        wilderness_rules: Arc<dyn script::surface::WildernessLevels>,
        state: Option<Arc<super::local_state::LocalStateService>>,
    ) -> Play {
        let obj_names = Arc::new(client_adapter::obj_names_from_objs(&cache.objs));
        let named_banks = named_banks_of(world.as_deref(), game_data.as_deref());
        let local_state = local_state_of(&connection, state);
        Play {
            statuses: Arc::new(Mutex::new(Vec::new())),
            assets: PlayWorldAssets {
                game_data,
                named_banks,
                cache,
                obj_names,
                ifaces,
                ifaces_mut_template,
            },
            slots: slots_state(),
            nav: nav_state(world, wilderness_rules),
            scripting: scripting_state(),
            harness: Box::new(harness_state()),
            auto_world: None,
            connection,
            queue: Arc::new(QueueMutex::new(LoginQueue::default())),
            per_frame: Arc::new(|_: &mut Client, _: &str, _: crate::SlotFrameInput| {}),
            #[cfg(any(test, feature = "test-support"))]
            post_native_player_info: None,
            #[cfg(feature = "test-support")]
            post_host_frame: None,
            capacity: Arc::new(crate::CapacityMonitor::new()),
            local_state,
        }
    }
}

/// Spawn one slot thread per profile. Each slot waits for a login-queue
/// permit, sends the handshake, then drives `mainloop` at the host cadence
/// while mirroring its state into the shared status list. Slots run with no
/// input and no frame mailbox; [`run_with_io`] adds per-slot channels.
pub fn run(options: &PlayOptions, profiles: Vec<Profile>) -> Play {
    run_with_io(options, profiles, |_| (None, None), |_, _, _| {})
}

/// Like [`run`], but each slot gets the `SlotInput`/`FrameBuf` mailbox
/// returned by `per_slot` (called synchronously, keyed by username), and
/// `per_frame` runs inside the observe hook on every 20 ms frame so callers
/// can mirror panel state (e.g. `client.set_draw`) into the slot thread.
/// The frame input carries pre-mainloop human movement intent and queued manual
/// step counts before the callback's follow pump; sending remains slot-owned.
/// The FIFO login queue and mainland hop are shared by every slot.
pub fn run_with_io<F, G>(
    options: &PlayOptions,
    profiles: Vec<Profile>,
    per_slot: F,
    per_frame: G,
) -> Play
where
    F: Fn(&str) -> (Option<Arc<SlotInput>>, Option<Arc<FrameBuf>>),
    G: Fn(&mut Client, &str, crate::SlotFrameInput) + Send + Sync + 'static,
{
    let mut play = Play::new(options);
    play.per_frame = Arc::new(per_frame);
    for profile in profiles {
        let (slot_input, slot_mailbox) = per_slot(&profile.username);
        play.spawn_slot(profile, slot_input, slot_mailbox, None);
    }
    play
}

/// Checked production path. Callers can load the template before opening a
/// vault, then hand the same shared resources to this function after unlock.
/// The `Play` keeps its own provisional local state; a caller with the
/// process's state service passes it through [`run_with_template_and_state`].
pub fn run_with_template<F, G>(
    template: Arc<SharedClientTemplate>,
    mainland: bool,
    profiles: Vec<Profile>,
    per_slot: F,
    per_frame: G,
) -> Result<Play, String>
where
    F: Fn(&str) -> (Option<Arc<SlotInput>>, Option<Arc<FrameBuf>>),
    G: Fn(&mut Client, &str, crate::SlotFrameInput) + Send + Sync + 'static,
{
    run_with_template_and_state(template, mainland, None, profiles, per_slot, per_frame)
}

/// [`run_with_template`] over the process's local-state service `state`: the
/// `Play` runs over that one writer and one connection and opens no
/// provisional service of its own. `None` is [`run_with_template`].
pub fn run_with_template_and_state<F, G>(
    template: Arc<SharedClientTemplate>,
    mainland: bool,
    state: Option<Arc<super::local_state::LocalStateService>>,
    profiles: Vec<Profile>,
    per_slot: F,
    per_frame: G,
) -> Result<Play, String>
where
    F: Fn(&str) -> (Option<Arc<SlotInput>>, Option<Arc<FrameBuf>>),
    G: Fn(&mut Client, &str, crate::SlotFrameInput) + Send + Sync + 'static,
{
    if !profiles.is_empty() {
        template.profile().require_bot_operation()?;
    }
    let validated = template.validate_for_play()?;
    run_prepared_template_and_state(validated, mainland, state, profiles, per_slot, per_frame)
}

/// Construct Play from a one-use template handoff. The public checked
/// convenience entry remains [`run_with_template`]; callers cannot construct
/// this function's ticket except through [`SharedClientTemplate::validate_for_play`].
pub fn run_prepared_template<F, G>(
    validated: ValidatedTemplate,
    mainland: bool,
    profiles: Vec<Profile>,
    per_slot: F,
    per_frame: G,
) -> Result<Play, String>
where
    F: Fn(&str) -> (Option<Arc<SlotInput>>, Option<Arc<FrameBuf>>),
    G: Fn(&mut Client, &str, crate::SlotFrameInput) + Send + Sync + 'static,
{
    run_prepared_template_and_state(validated, mainland, None, profiles, per_slot, per_frame)
}

/// [`run_prepared_template`] over the process's local-state service `state`
/// (see [`run_with_template_and_state`]).
pub fn run_prepared_template_and_state<F, G>(
    validated: ValidatedTemplate,
    mainland: bool,
    state: Option<Arc<super::local_state::LocalStateService>>,
    profiles: Vec<Profile>,
    per_slot: F,
    per_frame: G,
) -> Result<Play, String>
where
    F: Fn(&str) -> (Option<Arc<SlotInput>>, Option<Arc<FrameBuf>>),
    G: Fn(&mut Client, &str, crate::SlotFrameInput) + Send + Sync + 'static,
{
    let template = validated.template;
    if !profiles.is_empty() {
        template.profile().require_bot_operation()?;
    }
    let mut play = Play::from_template(template, mainland, state);
    play.per_frame = Arc::new(per_frame);
    for profile in profiles {
        let (input, mailbox) = per_slot(&profile.username);
        play.try_spawn_slot(profile, input, mailbox, None)?;
    }
    Ok(play)
}

pub fn run_with_profile(
    options: &ProfilePlayOptions,
    profiles: Vec<Profile>,
) -> Result<Play, String> {
    if !profiles.is_empty() {
        options.profile.require_bot_operation()?;
    }
    let template = SharedClientTemplate::load(Arc::clone(&options.profile))?;
    run_with_template(
        template,
        options.mainland,
        profiles,
        |_| (None, None),
        |_, _, _| {},
    )
}

/// Wall spawn for the e2e ladder: every profile spawns one full `Client`
/// slot (the old `1 fat + N lean` split is gone). `heads` only selects
/// whether the first profile gets the login-FIFO front.
pub fn run_channels(options: &PlayOptions, profiles: Vec<Profile>, heads: usize) -> Play {
    let mut play = Play::new(options);
    let tv_name = profiles.first().map(|p| p.username.clone());
    for profile in profiles {
        play.spawn_slot(profile, None, None, None);
    }
    if heads >= 1 {
        if let Some(name) = tv_name {
            play.prefer_login(&name);
        }
    }
    play
}

/// Slot client config: connection fields from `options`, memory profile
/// from the vault profile (`settings.lowmem` defaults true; panel/CLI may
/// set false for this run).
pub(super) fn bot_client_config(options: &PlayOptions, profile: &Profile) -> ClientConfig {
    ClientConfig {
        host: options.host.clone(),
        port: options.port,
        cache_dir: options.cache_dir.clone(),
        members: true,
        lowmem: profile.settings.lowmem,
    }
}

/// The shared cache and interface tables a `Play` holds.
type SharedTableHandles = (
    Arc<Cache>,
    Arc<Vec<Option<Box<IfType>>>>,
    Arc<Vec<Option<Arc<IfTypeMut>>>>,
);

/// The named-bank facts of the bound world, bound to the game data when there is one.
fn named_banks_of(
    world: Option<&NavWorld>,
    game_data: Option<&api::game_data::SelectedGameData>,
) -> Arc<api::named_banks::NamedBankFacts> {
    world
        .map(|world| {
            if let Some(data) = game_data {
                let _ = world.bind_named_bank_facts(data);
                let _ = world.bind_shop_keeper_facts(data);
            }
            world.named_bank_facts().cloned().unwrap_or_default()
        })
        .unwrap_or_default()
}

/// The local state of the bound profile's explicit state root: over the
/// process service the caller injected (one writer and one connection for the
/// process), or over a provisional service of this Play's own when there is
/// none. The legacy direct connection has no launch profile and opens none.
fn local_state_of(
    connection: &PlayConnection,
    state: Option<Arc<super::local_state::LocalStateService>>,
) -> Option<Arc<super::local_state::StateComposition>> {
    connection.profile().and_then(|profile| {
        let scope =
            match api::local_state::ContentScope::try_new(profile.revision(), profile.cache_id()) {
                Ok(scope) => scope,
                Err(error) => {
                    host_log!(
                        Category::Lifecycle,
                        Level::Warn,
                        "local state: content scope {error}; no state service for this Play"
                    );
                    return None;
                }
            };
        Some(super::local_state::StateComposition::for_play(
            profile.state_root(),
            profile.name(),
            scope,
            state,
        ))
    })
}

fn slots_state() -> PlaySlots {
    PlaySlots {
        handles: HashMap::new(),
        retiring: HashMap::new(),
        spawned: HashSet::new(),
        arms: HashMap::new(),
        profiles: HashMap::new(),
        focused: None,
        wakes: HashMap::new(),
    }
}

fn nav_state(
    world: Option<Arc<NavWorld>>,
    wilderness_rules: Arc<dyn script::surface::WildernessLevels>,
) -> PlayNav {
    #[cfg(not(feature = "js"))]
    let _ = wilderness_rules;
    PlayNav {
        navs: Arc::new(crate::SharedMutex::new(HashMap::new())),
        walk_globals: Arc::new(Mutex::new(super::WalkGlobals::default())),
        walk_globals_store: None,
        world,
        #[cfg(feature = "js")]
        wilderness_rules,
        pause_script_on_manual_walk_abort: Arc::new(std::sync::atomic::AtomicBool::new(true)),
    }
}

fn scripting_state() -> PlayScripting {
    PlayScripting {
        scripts: Arc::new(Mutex::new(HashMap::new())),
        teams: Arc::new(script::team::TeamHub::default()),
        friendly: Arc::new(crate::friendly::FriendlyRegistry::default()),
        #[cfg(feature = "neural-combat")]
        neural_combat: Arc::new(crate::neural_combat::NeuralCombatHub::default()),
        script_start_hold: Arc::new(Mutex::new(std::sync::Weak::new())),
        #[cfg(feature = "js")]
        channels: super::script_channels::ChannelBroker::default(),
        cheats: Arc::new(Mutex::new(HashMap::new())),
        wires: Arc::new(Mutex::new(HashMap::new())),
        wire_refusals: Arc::new(Mutex::new(HashMap::new())),
        bank_memories: HashMap::new(),
    }
}

fn harness_state() -> PlayHarnesses {
    PlayHarnesses {
        #[cfg(any(
            test,
            feature = "live-harness",
            feature = "test-support",
            feature = "memory-profile"
        ))]
        catalog_core: catalog_core::CoreWatch::default(),
        #[cfg(any(
            test,
            feature = "live-harness",
            feature = "test-support",
            feature = "memory-profile"
        ))]
        paired_core: paired_core::PairWatch::default(),
        quest_pairs: Arc::new(quest_pair::QuestPairCoordinator::default()),
        #[cfg(all(
            feature = "scenario-luau",
            any(feature = "live-harness", feature = "test-support")
        ))]
        file_scenario: Arc::new(std::sync::OnceLock::new()),
        #[cfg(feature = "render-test-hooks")]
        render_test_controls: HashMap::new(),
    }
}
