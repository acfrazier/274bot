//! The random-event guardian: one owner per event, the bounded family state
//! machines, and the per-tick pass that detects, claims, acts and publishes.

use super::*;

use api::hostlog::{Category, Level};
use api::random::{
    FightActor, FightCancel, FightEscape, FightEvent, FightOffer, FightOutcome, FightPhase,
    FightReason, FightToken, RandomResponse, ResponseReason, ResponseState,
};

mod act;
mod dialog;
mod evade;
mod fight;
mod lamp;
mod lost_tool;
mod maze_solve;
mod mime;
mod pass;
mod plant;
mod status;
mod strange_box;

pub use fight::{EscapeIntent, SentEscape};
pub use status::{GuardianLiveContext, RandomStatus};

use dialog::DialogHandle;
use evade::{EvadeSighting, EvadeTrack};
use fight::Response;
use lamp::{LampFlow, LampHistory};
use lost_tool::{LostToolBaseline, LostToolOnset, LostToolRun};
use maze_solve::MazeVisit;
use mime::MimeStage;
use plant::PlantProbe;
use strange_box::{BoxPhase, BoxSolve};

/// The content event can run before or after player movement. Keep the last
/// pre-event tile and the tile from the first event observation as origins.
/// Content adds the head after `p_delay(calc($delay/60))` (up to E+2 for the
/// 1-7-tile projectile range), and `OBJ_ADD` can trail `PLAYER_INFO` across
/// packet-budget and RTT boundaries. Six ticks (3.6s) covers worst-case flight
/// plus delivery without holding indefinitely when no head spawns.
const LOST_TOOL_SPAWN_GRACE_TICKS: u32 = 6;

/// Who handles the current event. A claim is held by exactly one owner: the
/// host Guardian, or the running script. The native Guardian solver and its
/// children are host work, never a third owner. A script claim names the
/// runtime that made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Host,
    Script { runtime: Option<ClaimRuntime> },
}

/// The identity of one observed episode: the slot session, the detected
/// family and a generation that every new signature advances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EpisodeKey {
    pub(crate) session: u32,
    pub(crate) kind: Option<RandomKind>,
    pub(crate) generation: u32,
}

/// The flee in flight. It lives in the active event and ends with it; the next
/// hostile actor inherits it with the act.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct EvadeRun {
    /// The tracked actor (client NPC slot, cache type) the walks flee from.
    actor: Option<(usize, Option<usize>)>,
    /// The tile the flee started from: the walk-back target once the threat
    /// despawns.
    flee_from: Option<(i32, i32)>,
    flee_target: Option<(i32, i32)>,
    fallback_distance: Option<i32>,
    fallback_exhausted: bool,
    /// How the Guardian answers the event: the escape solver, or the fight a
    /// child runs.
    response: Response,
    /// The escape follows a fight that handed over.
    from_fight: bool,
    /// The child whose upkeep guard serves the walk out.
    escape: Option<FightToken>,
    /// An escape walk is staged and has not come back from the observation.
    staged: bool,
    /// An admitted input lock blocks every click before this tick.
    lock_until: Option<u16>,
    /// Why the fight handed over, for the status row.
    why: Option<ResponseReason>,
}

/// The tracked hostile actor's facts one flee decision reads.
#[derive(Debug, Clone, Copy)]
struct FleeFacts {
    index: usize,
    maxrange: Option<i32>,
    flee_distance: i32,
    start_tile: (i32, i32),
    outside_ticks: u8,
}

/// The bounded phase, pending work and outcome evidence of the family that
/// works the event. It lives and dies with the active event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Family {
    #[default]
    None,
    Box(BoxSolve),
    Maze(MazeVisit),
    Mime(MimeStage),
    Lamp(LampFlow),
    Evade(EvadeRun),
    LostTool(LostToolRun),
    Pick(PlantProbe),
}

impl Family {
    /// The family gave up this episode: detect-only, no pending operation, no
    /// `ours` and no hold until the episode ends.
    fn released(&self) -> bool {
        match self {
            Self::Box(solve) => solve.phase == BoxPhase::Stalled,
            Self::Maze(visit) => visit.stalled,
            Self::None
            | Self::Mime(_)
            | Self::Lamp(_)
            | Self::Evade(_)
            | Self::LostTool(_)
            | Self::Pick(_) => false,
        }
    }

    /// Nothing worth keeping: the state of a family that has not started.
    fn is_idle(&self) -> bool {
        match self {
            Self::None => true,
            Self::Box(solve) => *solve == BoxSolve::default(),
            Self::Maze(visit) => *visit == MazeVisit::default(),
            Self::Mime(stage) => *stage == MimeStage::default(),
            Self::Lamp(flow) => *flow == LampFlow::default(),
            Self::Evade(run) => *run == EvadeRun::default(),
            Self::LostTool(run) => *run == LostToolRun::default(),
            Self::Pick(probe) => *probe == PlantProbe::Idle,
        }
    }
}

/// The suppression gates the status pass recomputes after the families ran:
/// the lamp and tool suppression decided earlier in the same pass.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FamilyGates {
    pub(crate) inert_lamp: bool,
    pub(crate) inert_tool: bool,
}

/// The one Guardian event owner. It carries the episode, the owner, the host
/// work that owner has in flight and the family's bounded phase; `claim`,
/// `handling`, `acting`, `ours` and `hold` are derived from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveEvent {
    /// The episode the event was opened for.
    pub(crate) key: EpisodeKey,
    pub(crate) owner: Owner,
    /// A dialog handle is in flight.
    pub(crate) dialog: Option<DialogHandle>,
    /// A non-dialog act is in flight; the value is the kind that act belongs
    /// to.
    pub(crate) solver: Option<RandomKind>,
    /// The Ent guard holds the slot this pass.
    pub(crate) guard: bool,
    /// The live Ent guard (latched slot, held ticks, stop sent).
    pub(crate) ent: Option<ent::EntLatch>,
    /// The family's bounded phase, progress and outcome evidence.
    pub(crate) family: Family,
}

impl ActiveEvent {
    /// A Host-owned shell with nothing in flight.
    fn new(key: EpisodeKey) -> Self {
        Self {
            key,
            owner: Owner::Host,
            dialog: None,
            solver: None,
            guard: false,
            ent: None,
            family: Family::None,
        }
    }

    /// The Host owns the event and has nothing to keep.
    fn is_spent(&self) -> bool {
        self.owner == Owner::Host
            && self.dialog.is_none()
            && self.solver.is_none()
            && !self.guard
            && self.ent.is_none()
            && self.family.is_idle()
    }
}

/// Per-slot random-event guardian state.
pub struct Guardian {
    /// The snapshot tick the last act ran on.
    pub last_tick: u64,
    /// NPC slot to wrong-talk cooldown expiry `now_ms`.
    pub cooldown: CooldownMap,
    /// Signature (kind+name) of the last detected event.
    pub sig: Option<String>,
    /// The one owner of the current event and the host work in flight.
    active: Option<ActiveEvent>,
    /// The episode of the last signature edge.
    episode: EpisodeKey,
    /// Newest chat sequence already scanned for wrong-talk lines.
    chat_seen: i32,
    /// Detector history of the current hostile event NPC.
    evade: Option<EvadeTrack>,
    /// First scene positions survive the spawn's delayed targeting.
    evade_starts: Vec<EvadeSighting>,
    /// The Ent guard's expired-slot exclusion.
    ent: ent::EntGuard,
    /// Last pre-event tool inventory, ground heads, and player tile.
    tool_baseline: LostToolBaseline,
    /// First loss evidence from a removed tool or a handle update.
    tool_onset: Option<LostToolOnset>,
    /// One bounded recovery per handle observation.
    tool_stalled: bool,
    /// The lamp's attempt history (outlives the episode).
    lamp: LampHistory,
    /// Exact foreign/refused/timed-out plant identities still present.
    plant_ignored: Vec<PlantActor>,
    /// Per-slot fishing-gear held/lost history used to prove `LostGear`.
    gear_loss: GearLoss,
    /// Fight tokens minted this session.
    fight_serial: u32,
    /// The actor whose Fight is spent in this episode.
    fight_spent: Option<(usize, Option<usize>)>,
    /// The current episode began under a saved Fight for a hostile event.
    episode_fight: bool,
    /// The actor of the Fight child the claim source holds.
    fight_open: Option<(usize, Option<usize>)>,
    clean_pass: Option<CleanPassKey>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CleanPassKey {
    tick: u32,
    npc_gen: u64,
    inv_gen: u64,
    scene_gen: u64,
    player_gen: u64,
    chat_gen: u64,
    iface_gen: u64,
    varp_gen: u64,
    loc_key: api::snapshot::state::LocRowsKey,
    tile: Option<(i32, i32, i32)>,
    ingame: bool,
    scene_state: i32,
    npc_len: usize,
    loc_len: usize,
    ground_len: usize,
    inv_len: usize,
    chat_len: usize,
    random_events: bool,
    lamp_auto: bool,
}

impl CleanPassKey {
    fn from_frame(snap: &GameSnapshot, settings: &ProfileSettings) -> Option<Self> {
        let loc_key = snap.loc.key?;
        let gens = snap.gens();
        Some(Self {
            tick: snap.tick(),
            npc_gen: gens.npc,
            inv_gen: gens.inv,
            scene_gen: gens.scene,
            player_gen: gens.player,
            chat_gen: gens.chat,
            iface_gen: gens.iface,
            varp_gen: gens.varp,
            loc_key,
            tile: snap.tile(),
            ingame: snap.ingame(),
            scene_state: snap.scene_state(),
            npc_len: snap.npcs().len(),
            loc_len: snap.locs().len(),
            ground_len: snap.ground_items().len(),
            inv_len: snap.inv().len(),
            chat_len: snap.chat_lines().len(),
            random_events: settings.random_events,
            lamp_auto: settings.lamp_auto,
        })
    }
}

impl Default for Guardian {
    fn default() -> Self {
        Self::new()
    }
}
/// The per-frame inputs of [`Guardian::tick_with_live_policies`]. The two
/// mutable references carry independent lifetimes: `&mut` is invariant over
/// its target, so one shared lifetime would force the driver and the knock
/// arm to outlive each other.
pub struct LiveTick<'d, 's, 'c, 'k, D> {
    /// The send-side driver the pass acts through.
    pub driver: &'d mut D,
    /// This frame's snapshot.
    pub snap: &'s GameSnapshot,
    /// The slot's static profile settings.
    pub settings: &'s ProfileSettings,
    /// The live policy map and selected content.
    pub context: &'c GuardianLiveContext<'c>,
    /// Wall-clock milliseconds for this frame.
    pub now_ms: u64,
    /// The script's rising-edge `on_random` arm.
    pub knock: Option<&'k mut dyn RandomClaimSource>,
}

impl Guardian {
    pub fn new() -> Self {
        Self::in_session(0)
    }

    /// A Guardian for slot session `session` (the host numbers them).
    pub fn in_session(session: u32) -> Self {
        Self {
            last_tick: 0,
            cooldown: HashMap::new(),
            sig: None,
            active: None,
            episode: EpisodeKey {
                session,
                kind: None,
                generation: 0,
            },
            chat_seen: 0,
            evade: None,
            evade_starts: Vec::new(),
            ent: ent::EntGuard::new(),
            tool_baseline: LostToolBaseline::default(),
            tool_onset: None,
            tool_stalled: false,
            lamp: LampHistory::default(),
            plant_ignored: Vec::new(),
            gear_loss: GearLoss::new(),
            fight_serial: 0,
            fight_spent: None,
            episode_fight: false,
            fight_open: None,
            clean_pass: None,
        }
    }

    /// Who handles the current event: derived from the one active event.
    pub fn claim(&self) -> RandomClaim {
        match self.active.as_ref().map(|active| active.owner) {
            Some(Owner::Script { .. }) => RandomClaim::Handle,
            Some(Owner::Host) | None => RandomClaim::Host,
        }
    }

    /// A dialog handle is in flight.
    pub fn in_flight(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.dialog.is_some())
    }

    /// A non-dialog act is in flight.
    pub fn acting(&self) -> bool {
        self.acting_kind().is_some()
    }

    /// The kind of the non-dialog act in flight.
    fn acting_kind(&self) -> Option<RandomKind> {
        self.active.as_ref().and_then(|active| active.solver)
    }

    /// The key of the episode being observed.
    fn key(&self) -> EpisodeKey {
        self.episode
    }

    /// The act of `kind` in flight continues for the current episode.
    fn adopt_episode(&mut self, kind: RandomKind) {
        let episode = self.episode;
        if let Some(active) = self
            .active
            .as_mut()
            .filter(|active| active.solver == Some(kind))
        {
            active.key = episode;
        }
    }

    /// Hand the current event to `claim`, made under script runtime
    /// `runtime`. Host work already in flight survives a change of owner.
    fn set_claim(&mut self, claim: RandomClaim, runtime: Option<ClaimRuntime>) {
        match claim {
            RandomClaim::Host => {
                if let Some(active) = self.active.as_mut() {
                    active.owner = Owner::Host;
                }
            }
            RandomClaim::Handle => self.active_mut().owner = Owner::Script { runtime },
        }
        self.settle();
    }

    /// The script runtime that made the current claim, if a script owns it.
    fn claim_runtime(&self) -> Option<Option<ClaimRuntime>> {
        match self.active.as_ref()?.owner {
            Owner::Script { runtime } => Some(runtime),
            Owner::Host => None,
        }
    }

    /// The Host has nothing to keep and owns the event: no active event.
    fn settle(&mut self) {
        if self.active.as_ref().is_some_and(ActiveEvent::is_spent) {
            self.active = None;
        }
    }

    fn active_mut(&mut self) -> &mut ActiveEvent {
        let key = self.key();
        self.active.get_or_insert_with(|| ActiveEvent::new(key))
    }

    /// A non-dialog act starts for `kind`.
    fn begin_solver(&mut self, kind: RandomKind) {
        self.active_mut().solver = Some(kind);
    }

    /// The non-dialog act ended or released.
    fn end_solver(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.solver = None;
        }
        self.settle();
    }

    /// Store the live Ent latch the guard left, and whether it holds the slot
    /// this pass.
    fn set_ent(&mut self, latch: Option<ent::EntLatch>, hold: bool) {
        if latch.is_some() || hold {
            let active = self.active_mut();
            active.ent = latch;
            active.guard = hold;
        } else if let Some(active) = self.active.as_mut() {
            active.ent = None;
            active.guard = false;
        }
        self.settle();
    }

    /// The family state, or the idle one while nothing is active.
    fn family(&self) -> &Family {
        self.active
            .as_ref()
            .map_or(&Family::None, |active| &active.family)
    }

    /// End the family state that belongs to `kind`, if it is the one active.
    fn end_family(&mut self, kind: RandomKind) {
        if let Some(active) = self.active.as_mut() {
            let matches = matches!(
                (&active.family, kind),
                (Family::Box(_), RandomKind::Box)
                    | (Family::Maze(_), RandomKind::Maze)
                    | (Family::Mime(_), RandomKind::Mime)
                    | (Family::Lamp(_), RandomKind::Lamp)
                    | (Family::Evade(_), RandomKind::Evade)
                    | (Family::LostTool(_), RandomKind::LostTool)
                    | (Family::Pick(_), RandomKind::Pick)
            );
            if matches {
                active.family = Family::None;
            }
        }
        self.settle();
    }

    /// End whatever family state is active (the event resolved).
    fn end_any_family(&mut self) {
        if let Some(active) = self.active.as_mut() {
            active.family = Family::None;
        }
        self.settle();
    }

    /// One guardian pass per caller frame: detect + publish the status every
    /// frame, but act at most once per snapshot `tick`.
    pub fn tick<D: Driver>(
        &mut self,
        driver: &mut D,
        snap: &GameSnapshot,
        settings: &ProfileSettings,
        now_ms: u64,
        knock: Option<&mut dyn RandomClaimSource>,
    ) -> RandomStatus {
        self.tick_with_live_policies(LiveTick {
            driver,
            snap,
            settings,
            context: &GuardianLiveContext {
                event_policies: &settings.random_event_policies,
                game_data: None,
            },
            now_ms,
            knock,
        })
    }

    fn is_idle_clean(&self) -> bool {
        self.active.is_none()
            && self.sig.is_none()
            && self.evade.is_none()
            && self.cooldown.is_empty()
            && self.plant_ignored.is_empty()
            && self.fight_spent.is_none()
            && self.fight_open.is_none()
            && self.tool_onset.is_none()
    }

    /// Host-play supplies the live policy map and selected content through
    /// this context, without copying either into the static profile.
    pub fn tick_with_live_policies<D: Driver>(
        &mut self,
        tick: LiveTick<'_, '_, '_, '_, D>,
    ) -> RandomStatus {
        let LiveTick { driver, knock, .. } = tick;
        let game_tick = tick.snap.tick() as u64;
        let fresh = self.last_tick != game_tick;
        let pass_key = CleanPassKey::from_frame(tick.snap, tick.settings);
        #[cfg(not(feature = "live-probe"))]
        if !fresh && pass_key.is_some() && self.is_idle_clean() && self.clean_pass == pass_key {
            return RandomStatus::default();
        }
        let active = tick.snap.ingame() && tick.snap.scene_state() == SCENE_READY;
        let ctx = pass::Ctx {
            snap: tick.snap,
            settings: tick.settings,
            context: tick.context,
            now_ms: tick.now_ms,
            fresh,
            active,
        };
        let mut port = knock;
        pass::open_phase(self, &ctx);
        #[cfg(feature = "live-probe")]
        let fight_outcome = self.fight_fold(
            tick.snap,
            &mut port,
            tick.settings,
            tick.context,
            fresh && active,
        );
        #[cfg(not(feature = "live-probe"))]
        let _ = self.fight_fold(
            tick.snap,
            &mut port,
            tick.settings,
            tick.context,
            fresh && active,
        );
        let mut ev = pass::detect_phase(self, &ctx);
        if fresh && active {
            pass::fresh_chat_all(self, &ctx, &mut port, &mut ev);
        }
        pass::episode_fight_enforce(self, ev.as_ref());
        let gates = pass::family_gates(self, &ctx, ev.as_ref(), game_tick);
        let ent_hold = pass::ent_phase(self, &ctx, driver);
        pass::act_phase(
            self,
            &ctx,
            driver,
            pass::Act {
                port: &mut port,
                ev: &mut ev,
                gates,
                ent_hold,
            },
        );
        self.pin_plant_event(tick.snap, &mut ev);
        self.fight_close_orphan(&mut port);
        let status = self.finish_pass(
            game_tick,
            ev.as_ref(),
            gates.family_gates(),
            tick.settings,
            tick.now_ms,
        );
        self.clean_pass =
            if ev.is_none() && self.is_idle_clean() && status == RandomStatus::default() {
                pass_key
            } else {
                None
            };
        #[cfg(feature = "live-probe")]
        let status = {
            let mut status = status;
            status.fight_outcome = fight_outcome;
            status
        };
        status
    }
}

/// Whether a server game message newer than `after_sequence` matches
/// `matches`. Every caller matches server text, never player text.
fn server_chat_has_after(
    snap: &GameSnapshot,
    after_sequence: i32,
    matches: impl Fn(&str) -> bool,
) -> bool {
    snap.chat_lines()
        .iter()
        .take_while(|l| l.sequence > after_sequence)
        .filter(|l| l.type_ == 0 && l.username.is_none())
        .any(|l| matches(&l.text))
}

/// Whether a fresh server game message contains one of `markers`.
fn fresh_chat_has(chat_seen: i32, snap: &GameSnapshot, markers: &[&str]) -> bool {
    server_chat_has_after(snap, chat_seen, |text| marker_in(text, markers))
}

/// Whether `text` contains any of `markers`.
fn marker_in(text: &str, markers: &[&str]) -> bool {
    markers.iter().any(|marker| text.contains(marker))
}

/// Whether the NPC chat modal is up.
fn chat_is_open(snap: &GameSnapshot) -> bool {
    snap.chat_continue_component_id() != -1
        || !snap.chat_options().is_empty()
        || snap.modals().chat != -1
}
