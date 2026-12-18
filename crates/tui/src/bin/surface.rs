//! The TUI frame hook, mainland seeding and slot surface for the shared
//! operator core.

use super::*;

/// The mainland seed state a slot's frame hands to [`seed_mainland_on_ready`].
pub(super) struct MainlandSeed<'a> {
    pub(super) sent: &'a Mutex<HashSet<String>>,
    pub(super) name: &'a str,
    pub(super) enabled: bool,
    pub(super) ready: bool,
    pub(super) last_login_reconnect: Option<bool>,
}

/// Claim the one mainland seed for a slot's cold login. Reconnects retain
/// scenario-owned position, while an ordinary interactive boot stays opt-in.
fn take_mainland_seed(seed: &MainlandSeed<'_>) -> bool {
    seed.enabled
        && seed.last_login_reconnect != Some(true)
        && seed
            .sent
            .lock()
            .expect("mainland seed mutex")
            .insert(seed.name.to_string())
}

pub(super) fn seed_mainland_on_ready<D: api::interact::Driver>(
    driver: &mut D,
    seed: &MainlandSeed<'_>,
) -> bool {
    if seed.ready && take_mainland_seed(seed) {
        api::interact::mainland_hop(driver);
        true
    } else {
        false
    }
}

/// The TUI's per-frame client work on every slot: mainland seeding beyond
/// the core's shared frame publication, and the live harness's logout.
pub(super) struct TuiFrameHook {
    /// Hop a fresh slot to the mainland once in a loaded scene.
    pub(super) mainland: bool,
    pub(super) mainland_sent: Mutex<HashSet<String>>,
    #[cfg(feature = "live-harness")]
    pub(super) live_logout: Option<LiveLogoutAccounts>,
}

impl frontend_core::frames::FrameHook for TuiFrameHook {
    fn frame(
        &self,
        client: &mut dyn std::any::Any,
        name: &str,
        frame: &frontend_core::frames::FrameContext<'_>,
    ) {
        let c = client
            .downcast_mut::<Client>()
            .expect("tui slots run the client this TUI links");
        let Self {
            mainland,
            mainland_sent,
            #[cfg(feature = "live-harness")]
            live_logout,
        } = self;
        if frame.session_boundary() {
            frame.mark_walk_clear();
        }
        let seed = MainlandSeed {
            sent: mainland_sent,
            name,
            enabled: *mainland,
            ready: c.ingame() && c.scene_state() == 2 && c.local_player().is_some(),
            last_login_reconnect: c.last_login_reconnect(),
        };
        if seed_mainland_on_ready(c, &seed) {
            api::host_log!(
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Info,
                slot = name,
                "mainland hop queued"
            );
        }
        #[cfg(feature = "live-harness")]
        if let Some(logouts) = live_logout {
            frame_live_logout(logouts, c, name, frame);
        }
    }
}

#[cfg(feature = "live-harness")]
fn frame_live_logout(
    logouts: &LiveLogoutAccounts,
    c: &mut Client,
    name: &str,
    frame: &frontend_core::frames::FrameContext<'_>,
) {
    let mut logouts = logouts.lock().expect("live logout mutex");
    if let Some(account) = logouts
        .accounts
        .iter_mut()
        .find(|account| account.name == name)
    {
        match account.combat.send_escape(c, Instant::now()) {
            Ok(true) => {
                eprintln!("[tui-play] live logout account-only safe tele account={name}");
            }
            Ok(false) => {}
            Err(error) => account.error = Some(error),
        }
    }
    if let Some(duel) = logouts.duel.as_mut() {
        if duel.actor == name {
            duel.dispatch_frame(c, frame.session_boundary());
        }
    }
}

/// The headless slot surface: every spawn raster-off, no per-slot devices;
/// a lifetime reset that ended an armed walk flags its destination to clear.
pub(super) struct TuiSurface<'a> {
    pub(super) walk_cleared: &'a mut bool,
    pub(super) map_desk: &'a mut MapDesk,
    pub(super) models: frontend_core::Models<'a>,
    /// The TUI's per-frame client work, lent only to the vault rows that
    /// start the play.
    pub(super) frame_hook: Option<Arc<dyn frontend_core::frames::FrameHook>>,
}

impl frontend_core::SlotSurface for TuiSurface<'_> {
    type Io = ();

    fn attach(
        &mut self,
        _name: &str,
        profile: &mut frontend_core::SpawnProfile<'_>,
        _retained: Option<()>,
    ) -> frontend_core::SlotAttach<()> {
        profile.set_raster(frontend_core::command::RasterMode::Off);
        frontend_core::SlotAttach::new((), None, None)
    }

    fn lifetime_reset(&mut self, _name: &str, walk_was_armed: bool) {
        if walk_was_armed {
            self.map_desk.clear_walk_dest();
            *self.walk_cleared = true;
        }
    }

    fn released(&mut self, _name: &str) {}

    fn models(&mut self) -> frontend_core::Models<'_> {
        self.models.reborrow().with_map(&mut *self.map_desk)
    }

    /// The TUI draws no game image and captures no game input.
    fn draw_changed(&mut self, _switch: frontend_core::command::DrawSwitch, _on: bool) {}

    fn frame_hook(&mut self) -> Option<Arc<dyn frontend_core::frames::FrameHook>> {
        self.frame_hook.take()
    }
}
