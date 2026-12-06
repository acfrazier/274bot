//! Host-owned input to the slot pump. Compiled cards receive `native::NativeTick`,
//! never this raw driver. Walk options are shared with Load and host navigation.

use api::interact::Driver;
use api::lifecycle::SessionGate;
pub use api::random::{DetectedRandom, RandomClaim};

use crate::interact::InteractReq;

/// Walk opt-ins a script may pass to [`ScriptCtx::walk_with`]. All default
/// off, mirroring the three booleans of the host's router options; the nav
/// type also carries essence and zone-exemption state the host owns, so the
/// host converts between the two at the hook boundary. `allow_bank_fetch` latches a host
/// BankBudget session when true; JS `Banking.walk` still uses defaults
/// (flag off).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FindOptions {
    pub allow_teleports: bool,
    pub allow_wilderness: bool,
    pub allow_bank_fetch: bool,
}

/// The facts a compiled script reads and only the host can supply: its
/// selected-revision pin, cooperative interrupt, owner-held session gate,
/// and enqueue sink. One struct lets a context with no compiled facts use
/// [`CompiledTick::default`]; the isolate path reads none of these facts.
#[derive(Default)]
pub struct CompiledTick<'a> {
    /// The selected-revision generated facts `Play` pinned when this
    /// compiled script was started — the same pin a Load isolate is spawned
    /// with. `None` when this build/`Play` has no pin: an identify that
    /// needs it then fails closed (`missing-selected-data`), never a guess.
    pub selected: Option<&'a api::game_data::SelectedGameData>,
    /// The host's cached reach flood, borrowed without copying its tiles.
    /// Rust-native clue machines use it only to project exact bank stands;
    /// it is not part of the Load/FlatBuffer observation.
    pub reach_flood: Option<&'a api::query::ReachFlood>,
    /// The host's cached reach observation, borrowed without copying its planes.
    pub reach: Option<&'a api::query::ReachQueryView>,
    /// The account's bank memory, borrowed from the slot's read guard for
    /// this tick (design-bank-snapshot §1.2): `None` in a bare ctx or when
    /// the host has no memory for the slot.
    pub bank_memory: Option<&'a api::bank_memory::BankMemory>,
    /// The same account conditions that gate the catalog's bank choices.
    pub bank_preferences: api::named_banks::BankPreferences,
    /// This frame's complete, live condition. Never posted into an isolate.
    pub condition: Option<api::condition::BotCondition>,
    /// Strongest selected NPC poison pulse. `None` fails closed at the reader.
    pub poison_unknown_pulse: Option<u8>,
    /// The profile's Cure poison setting for this frame, read from the
    /// slot's mirror once per frame. The default cures when needed; a
    /// bare ctx carries the default. Never posted into an isolate.
    pub cure_poison: crate::survival::CurePoison,
    /// Packed world collision for off-scene Area arrival (resource return
    /// stands). `None` in a bare ctx or when the host has no nav pack.
    pub collision: Option<nav_planner::contract::CollisionView<'a>>,
    /// This frame borrows the pack lease. Off-pump Path compilation clones it.
    pub nav: Option<&'a nav_planner::contract::NavLease>,
    /// Lazy, read-only danger admission for compiled target selection.
    /// Missing navigation data is not permission to start a new walk.
    pub walk_danger: Option<&'a dyn crate::native::WalkDangerQuery>,
    /// Revision-bound keeper placements and validated access, borrowed from
    /// the shared navigation world. Only an active vendor pick clones its Arc.
    pub shop_keepers: Option<&'a std::sync::Arc<api::service_pick::ShopKeeperFacts>>,
    /// The Wilderness levels of the selected pack, borrowed from the host's
    /// nav world. `None` in a bare ctx or when the host has no nav pack; the
    /// combat zone gate then reads every tile as outside.
    pub wilderness: Option<&'a dyn crate::native::WildernessLevels>,
    /// The operator's global PvP setting, read from the host's cached
    /// preferences. `None` when the host has no ready preferences.
    pub pvp_globals: Option<crate::native::PvpGlobals>,
    /// The actual owner-held session gate. The host borrows it from
    /// `SlotArm.lifecycle` for a live compiled callback; bare contexts use
    /// `None`, and the isolate path does not read it.
    pub service_gate: Option<&'a SessionGate>,
    /// The frame's cooperative interrupt: the guardian's `hold` or the
    /// detected-`ours` flag — the same pair `EventSignal.pending()` reads.
    /// `false` on a frame neither gate fired.
    pub hold: bool,
    /// The bound server profile's world type. `Unknown` when the host has no
    /// profile for this slot, such as a Direct connection.
    pub world_members: api::selected::Truth,
    /// The compiled interact queue for the tick in flight. [`crate::slot::SlotScript`]
    /// parks its own queue here around the compiled tick and takes it back
    /// when the tick returns; the isolate path forwards a queue of its own
    /// instead, and `None` in a bare ctx — a script that enqueues with
    /// nothing parked sends nothing.
    pub interacts: Option<Vec<InteractReq>>,
}

/// What one observed game-tick gives a script: the send-side driver, the
/// tick number from the pump's PLAYER_INFO edge, the local player's tile,
/// the walk hooks, and the thin inventory view. `here`, `walk`,
/// `walk_with`, `inv`, `snapshot` and `obj_names` are filled by the host's
/// observe; the walk hooks are `None` until the slot wires a traveller and
/// `inv`/`obj_names` are `None` until a body decodes an inventory.
pub struct ScriptCtx<'a> {
    pub driver: &'a mut dyn Driver,
    pub tick: u64,
    /// The local player's absolute world tile `(x, z, level)` on this
    /// observed tick, when the body has decoded one.
    pub here: Option<(i32, i32, i32)>,
    /// Queue one walk toward an absolute world tile `(x, z, level)` through
    /// the slot's traveller with default options (no teleports, no
    /// wilderness, no bank fetch). Returns true iff the walk was queued:
    /// the route is found and armed off-pump on a short-lived worker, so
    /// "true" does not mean a path exists yet. False when no player tile
    /// is known, the host grid is missing, or the uid already has a route
    /// queued.
    pub walk: Option<&'a mut dyn FnMut(i32, i32, i32) -> bool>,
    /// Queue one walk with explicit [`FindOptions`] (teleports/wilderness
    /// opt-in; `allow_bank_fetch` latches a host BankBudget session when
    /// true). Same contract
    /// and return value as `walk`; the host shares one arm between the two
    /// hooks and converts the options.
    pub walk_with: Option<&'a mut dyn FnMut(i32, i32, i32, FindOptions) -> bool>,
    /// The observed inventory `(obj_id, count)` slots, when the body has
    /// decoded one. `None` until an inventory lands (see `has_item`).
    pub inv: Option<&'a [(i32, i32)]>,
    /// The observed tick's [`api::snapshot::GameSnapshot`], filled by the
    /// host's observe; `None` until one is built. Every getter reads it
    /// fail-closed: a missing snapshot (or a missing row) yields `None`,
    /// `false`, or an empty list — never a fake value.
    pub snapshot: Option<&'a api::snapshot::GameSnapshot>,
    /// The shared obj-id → name table (one per `Play`), resolved by
    /// [`ScriptCtx::has_item`].
    pub obj_names: Option<&'a api::obj_names::ObjNames>,
    /// The compiled-path facts: the `Start` pin, this frame's cooperative
    /// interrupt, the slot's enqueue sink, and its owner-held session gate.
    /// The host supplies available frame facts and borrows the real gate for
    /// live compiled callbacks. [`crate::slot::SlotScript`] installs the sink.
    /// The isolate path ignores these facts.
    pub compiled: CompiledTick<'a>,
}

impl ScriptCtx<'_> {
    /// Whether the observed inventory holds an object whose resolved name
    /// equals `name` (case-insensitive). `false` when the body has not
    /// decoded an inventory (`inv` or `obj_names` is `None`) — never a
    /// panic on an unwired observe.
    pub fn has_item(&self, name: &str) -> bool {
        let (Some(inv), Some(names)) = (self.inv, self.obj_names) else {
            return false;
        };
        for (id, _count) in inv.iter() {
            if names
                .name(*id)
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
            {
                return true;
            }
        }
        false
    }

    /// The transmitted value of varp `id`; `None` when the observe
    /// snapshot is absent or the varp was never transmitted (the snapshot
    /// lists only definitions the server sent — an absent id fails
    /// closed, never a fake 0).
    pub fn varp(&self, id: i32) -> Option<i32> {
        let snap = self.snapshot?;
        snap.varps().iter().find(|v| v.index == id).map(|v| v.value)
    }

    /// The effective level of stat `id`: id 16 is the run energy value,
    /// every other id reads the stats table's effective level. `None`
    /// when the observe snapshot is absent or the id is outside the
    /// table (fail-closed).
    pub fn stat_level(&self, id: i32) -> Option<i32> {
        let snap = self.snapshot?;
        match id {
            16 => Some(snap.runenergy()),
            id => snap
                .stats()
                .iter()
                .find(|s| s.index == id)
                .map(|s| s.effective),
        }
    }

    /// The quest journal's colour for the quest named `name`
    /// (case-insensitive); `None` when the observe snapshot is absent or
    /// no journal row matches. The colour is the client-stored value
    /// (`0xF800` green = done, `0xF80000` red = not started, yellow =
    /// started).
    pub fn quest_status(&self, name: &str) -> Option<i32> {
        let snap = self.snapshot?;
        snap.quest_statuses()
            .iter()
            .find(|q| q.name.eq_ignore_ascii_case(name))
            .map(|q| q.colour)
    }

    /// Whether a chat modal is open (the chat modal root is present).
    /// `false` when the observe snapshot is absent.
    pub fn chat_open(&self) -> bool {
        self.snapshot.is_some_and(|s| s.modals().chat != -1)
    }

    /// The chat modal's BUTTON_OK choices, empty when the observe
    /// snapshot is absent or the modal has no choice buttons.
    pub fn chat_options(&self) -> &[api::snapshot::ChatOptionView] {
        match self.snapshot {
            Some(snap) => snap.chat_options(),
            None => &[],
        }
    }

    /// Whether a bank interface is open: the open main modal's withdraw
    /// component is present. `false` when the observe snapshot is absent.
    pub fn bank_open(&self) -> bool {
        self.snapshot.is_some_and(|s| s.bank_component_id() != -1)
    }

    /// Whether the selected bank component has a current full inventory
    /// packet for this modal session and is still transmitting.
    pub fn bank_loaded(&self) -> bool {
        self.snapshot
            .is_some_and(api::snapshot::GameSnapshot::bank_loaded)
    }
}

/// Test-only drivers for this crate and dependent fixtures.
#[cfg(any(test, feature = "test-hooks"))]
pub mod test_support {
    use api::interact::Driver;
    use api::prot::Out;

    /// Test-only packet sink for the accept-everything driver.
    #[derive(Default)]
    pub struct OutSink;

    impl Out for OutSink {
        fn p1_enc(&mut self, _opcode: i32) {}
        fn p1(&mut self, _value: i32) {}
        fn p2(&mut self, _value: i32) {}
        fn p4(&mut self, _value: i32) {}
        fn pjstr(&mut self, _s: &str) {}
    }

    /// Test-only accept-everything driver for moved script fixtures.
    #[derive(Default)]
    pub struct NullDriver {
        pub out: OutSink,
    }

    impl Driver for NullDriver {
        fn set_menu(&mut self, _slot: i32, _action: i32, _a: i32, _b: i32, _c: i32) {}
        fn do_action(&mut self, _slot: i32) -> bool {
            true
        }
        fn dispatch_native_menu(
            &mut self,
            _snapshot: &api::snapshot::GameSnapshot,
            _target: api::interact::NativeMenuTarget<'_>,
        ) -> Result<(), api::interact::SendReason> {
            self.do_action(0)
                .then_some(())
                .ok_or(api::interact::SendReason::DriverRejected)
        }
        fn try_move(
            &mut self,
            _src_x: i32,
            _src_z: i32,
            _dx: i32,
            _dz: i32,
            _try_nearest: bool,
            _loc_width: i32,
            _loc_length: i32,
            _loc_angle: i32,
            _loc_shape: i32,
            _forceapproach: i32,
            _type: i32,
        ) -> bool {
            true
        }
        fn local_route(&self) -> Option<(i32, i32)> {
            None
        }
        fn build_base(&self) -> (i32, i32) {
            (0, 0)
        }
        fn loc_typecode(&self, _scene_x: i32, _scene_z: i32) -> Option<i32> {
            None
        }
        fn send_packet(&mut self, packet: &api::prot::Send) -> Result<(), api::prot::PacketError> {
            packet.write_for_revision(self.revision(), &mut self.out)
        }
        fn login(&mut self, _username: &str, _password: &str, _reconnect: bool) -> bool {
            true
        }
    }
}
