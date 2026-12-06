//! The status row the slot renders every tick and the publication fields
//! derived from the one active event.
use super::*;

/// The chrome contract both views bind (guardian spec `RandomStatus`):
/// published every tick on the slot status row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RandomStatus {
    /// The detected event; `None` when the snapshot shows nothing.
    pub kind: Option<RandomKind>,
    pub name: Option<String>,
    /// An owned event pending handling. Detect-only events still publish
    /// kind/name, but cannot freeze scripts through their pending signal.
    pub ours: bool,
    /// A dialog handle is in flight (the host is talking it through).
    pub handling: bool,
    /// The slot must skip script tick / follow (host-play enforces the
    /// freeze). A dialog handle in flight or a trapped kind holds, while
    /// the claim is Host and the toggle is on.
    pub hold: bool,
    pub toggle: bool,
    pub claim: RandomClaim,
    /// The shown NPC slot is in the 45 s wrong-talk bin.
    pub cooldown: bool,
    /// What the Guardian is doing about the event, in typed form: the one row
    /// both frontends render (design V11D 7.1). `None` while nothing is
    /// detected or the event has no response worth showing.
    pub response: Option<RandomResponse>,
    /// The fight the Guardian waits on, for the slot's dispatch gate: only
    /// gameplay carrying this token may pass the Guardian hold.
    pub fight: Option<FightToken>,
    /// Fight child outcome observed on this tick.
    #[cfg(feature = "live-probe")]
    pub fight_outcome: Option<FightOutcome>,
    /// Current no-progress count from the hostile actor track.
    #[cfg(feature = "live-probe")]
    pub no_progress_ticks: Option<u16>,
}

impl Default for RandomStatus {
    fn default() -> Self {
        Self {
            kind: None,
            name: None,
            ours: false,
            handling: false,
            hold: false,
            toggle: false,
            claim: RandomClaim::Host,
            cooldown: false,
            response: None,
            fight: None,
            #[cfg(feature = "live-probe")]
            fight_outcome: None,
            #[cfg(feature = "live-probe")]
            no_progress_ticks: None,
        }
    }
}

/// Per-frame inputs that change independently of a slot's static profile.
pub struct GuardianLiveContext<'a> {
    /// Live per-event choices; the profile arm updates this map.
    pub event_policies: &'a BTreeMap<String, RandomEventPolicy>,
    /// Stats from the bound client revision; missing data must not guess.
    pub game_data: Option<&'a SelectedGameData>,
}

/// The enablement and readiness inputs of one publication besides the active
/// event: the toggle and what the detector reports. Suppression history
/// (a parked lamp, a stalled tool) is already part of `detected_ours`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PublicationInputs {
    /// The random-event toggle.
    pub(crate) toggle: bool,
    /// The detector says the event is owned work (`DetectedRandom::ours`) and
    /// no suppression history says the host gave up on it.
    pub(crate) detected_ours: bool,
    /// The detected event is a trapped kind (Maze, Mime, Box).
    pub(crate) trapped: bool,
}

/// The ownership fields of the status row, and `acting`. They are computed
/// here and nowhere else, from the one active event and the inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Publication {
    pub(crate) claim: RandomClaim,
    pub(crate) handling: bool,
    pub(crate) acting: bool,
    pub(crate) ours: bool,
    pub(crate) hold: bool,
}

pub(crate) fn derive_publication(
    active: Option<&ActiveEvent>,
    inputs: PublicationInputs,
) -> Publication {
    let claim = match active.map(|active| active.owner) {
        Some(Owner::Script { .. }) => RandomClaim::Handle,
        Some(Owner::Host) | None => RandomClaim::Host,
    };
    let handling = active.is_some_and(|active| active.dialog.is_some());
    let acting = active.is_some_and(|active| active.solver.is_some());
    let guard = active.is_some_and(|active| active.guard);
    let released = active.is_some_and(|active| active.family.released());
    Publication {
        claim,
        handling,
        acting,
        ours: inputs.toggle && !released && inputs.detected_ours,
        hold: inputs.toggle
            && claim == RandomClaim::Host
            && !released
            && (handling || acting || guard || inputs.trapped),
    }
}

impl Guardian {
    /// The final status row of one pass: the suppression recomputed after the
    /// families ran, the cooldown bin and the derived ownership fields.
    pub(super) fn finish_pass(
        &mut self,
        tick: u64,
        ev: Option<&DetectedRandom>,
        gates: FamilyGates,
        settings: &ProfileSettings,
        now_ms: u64,
    ) -> RandomStatus {
        let inert_lamp = gates.inert_lamp
            || (self.lamp_inert() && ev.is_some_and(|e| e.kind == RandomKind::Lamp));
        let inert_tool = gates.inert_tool
            || (self.tool_stalled && ev.is_some_and(|event| event.kind == RandomKind::LostTool));
        let cooldown = ev
            .and_then(|e| e.npc_index)
            .is_some_and(|i| binned(i, now_ms, &self.cooldown));
        let inputs = PublicationInputs {
            toggle: settings.random_events,
            detected_ours: ev.is_some_and(|e| e.ours) && !inert_lamp && !inert_tool,
            trapped: ev.is_some_and(|e| is_trapped(e.kind)),
        };
        let published = derive_publication(self.active.as_ref(), inputs);
        self.last_tick = tick;
        RandomStatus {
            kind: ev.map(|e| e.kind),
            name: ev.map(|e| e.name.clone()),
            ours: published.ours,
            handling: published.handling,
            hold: published.hold,
            toggle: settings.random_events,
            claim: published.claim,
            cooldown,
            response: self.derive_response(ev, settings.random_events),
            fight: self.fight_token(),
            #[cfg(feature = "live-probe")]
            fight_outcome: None,
            #[cfg(feature = "live-probe")]
            no_progress_ticks: self.evade.as_ref().map(|state| state.no_progress_ticks),
        }
    }
}
