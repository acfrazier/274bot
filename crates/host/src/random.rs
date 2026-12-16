//! Random-event detection over one `GameSnapshot` (guardian spec
//! `2026-09-01-random-event-guardian-design.md`, the Detect / Ours / Kinds
//! locks). Detect is snapshot-only and stateless apart from the
//! caller-owned [`CooldownMap`]; act / hold / dialog, the wrong-talk
//! 45 s cooldown writes, the trapped-kind hold and the rising-edge
//! `on_random` knock live in [`Guardian`].

mod act;
mod detect;
mod ent;
mod guardian;
mod solvers;

pub mod maze;

pub use act::{
    binned, cheb, has_lost_tool, hazard_flee_candidates_in_scene, is_hazard_loc_name,
    is_tool_handle, is_trapped, item_named, outside_chase_range, pack_full, sacrificial_item,
    tool_part, GearLoss, PlantActor, LOST_GEAR_RADIUS,
};
pub use detect::{
    detect, detect_ignoring_plants, event_npc_targets_player, featureless_pickable_plant,
    is_evade_npc, owned_pickable_plant,
};
pub use guardian::{
    EscapeIntent, Guardian, GuardianLiveContext, LiveTick, RandomStatus, SentEscape,
};
pub use solvers::{
    is_lamp_skill, lamp_count, lamp_held, lamp_skill_button, mime_answer, on_mime_square,
    reward_landed, solve_cube, stat_by_name,
};

/// The detect/claim contracts live in `api::random` so `script` can answer
/// the `on_random` knock without depending on `host` (the same types are
/// `crate::RandomClaim` / `crate::DetectedRandom` / `crate::RandomKind` here).
pub use api::random::{DetectedRandom, RandomClaim, RandomKind};

pub use api::game_data::SelectedGameData;
pub use api::interact::{
    op_loc, press, walk, walk_nearest, ActionSpec, Driver, Interactions, OpTarget, SendResult,
    SCENE_READY,
};
pub use api::query::npc_by_index;
pub use api::snapshot::{GameSnapshot, ReadContext};
pub use std::collections::{BTreeMap, HashMap};
pub use vault::{ProfileSettings, RandomEventPolicy};

/// The identity of the script runtime that answers random-event claims. The
/// claim source mints it from its own runtime bookkeeping; the host only keeps
/// the identity a claim was made under and compares it with the current one.
/// A runtime that stopped, failed or was replaced no longer owns its claim
/// (design 3.3: "Script Pause, Stop, failure, replacement, or disappearance
/// returns an ordinary script claim within one observation tick").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimRuntime {
    slot: u64,
    run: u64,
}

impl ClaimRuntime {
    /// `slot` names the slot's script incarnation and `run` the runtime in
    /// it. Equal pairs are the same runtime.
    pub const fn new(slot: u64, run: u64) -> Self {
        Self { slot, run }
    }
}

/// Script claims have a rising-edge callback and optional live membership.
/// Refreshing membership must not invoke a compiled script's callback.
pub trait RandomClaimSource {
    fn on_random(&mut self, event: &DetectedRandom) -> RandomClaim;

    /// `None` preserves the rising-edge claim. Load supplies its cached
    /// `ignoredRandoms()` membership without executing script code.
    fn current_claim(&mut self, _event: &DetectedRandom) -> Option<RandomClaim> {
        None
    }

    /// The runtime that answers claims now; `None` when no runtime does (or
    /// the source has no runtime identity, like a fixed callback). A claim
    /// made under another runtime returns to the host without a callback.
    fn runtime(&mut self) -> Option<ClaimRuntime> {
        None
    }

    /// Offer one Fight to the script layer (design V11D 4.1): the native
    /// Combat core against the exact actor of `offer`. `Err` is a typed
    /// reason the Guardian flees instead. A source with no Fight service
    /// refuses, and the Guardian flees as it always did.
    fn fight_offer(
        &mut self,
        _offer: &api::random::FightOffer,
    ) -> Result<(), api::random::FightReason> {
        Err(api::random::FightReason::NoService)
    }

    /// Revoke the Fight of `token` before the next dispatch. The source
    /// records the cancellation for the next [`Self::fight_read`].
    fn fight_revoke(&mut self, _token: api::random::FightToken, _cancel: api::random::FightCancel) {
    }

    /// What the child of `token` reports now; `None` when the source holds no
    /// such child.
    fn fight_read(&mut self, _token: api::random::FightToken) -> Option<api::random::FightRead> {
        None
    }

    /// The Guardian folded the child's end: the source drops it.
    fn fight_release(&mut self, _token: api::random::FightToken) {}

    /// Stage one escape walk for the slot observation to send once no admitted
    /// lock blocks it (design V11D 6.2). Staging is not sending.
    fn fight_stage_escape(&mut self, _intent: EscapeIntent) {}

    /// The escape walk of `token` the observation sent, taken once.
    fn fight_take_sent(&mut self, _token: api::random::FightToken) -> Option<SentEscape> {
        None
    }
}

impl<F: FnMut(&DetectedRandom) -> RandomClaim> RandomClaimSource for F {
    fn on_random(&mut self, event: &DetectedRandom) -> RandomClaim {
        self(event)
    }
}

/// NPC slot index → cooldown expiry `now_ms`: the slot is skipped while
/// `now_ms < value`. Task 4 stores `now_ms + 45_000` on a wrong-talk.
pub type CooldownMap = HashMap<usize, u64>;

/// The growing plant (pick kind): acted on only with current ownership
/// evidence — see [`owned_pickable_plant`].
const PICK_NAME: &str = "strange plant";

/// `Strange box` obj id (verified against the Lost City pack).
const STRANGE_BOX_OBJ: i32 = 3062;
/// `Lamp` (the genie lamp) obj id (verified against the Lost City pack).
const LAMP_OBJ: i32 = 2528;

/// Mime emote-chat root (rs2b0t `MIME_IF.root`; Lost City
/// `macro_mime_emotes` — the 274 interface jag verifies 6543 with
/// children 6544..6553, `com_2..com_9` the emote buttons).
const MIME_IF_ROOT: i32 = 6543;
/// The eight emote buttons, answer index → child id (`com_2..com_9`).
const MIME_IF_BUTTONS: [i32; 8] = [6546, 6547, 6548, 6549, 6550, 6551, 6552, 6553];

/// Genie-lamp skill IF root (Lost City `xplamp.if`; rs2b0t `LAMP_IF.root`).
const LAMP_IF_ROOT: i32 = 2808;
/// Confirm button after the skill pick.
const LAMP_IF_CONFIRM: i32 = 2831;

/// Strange-box cube root (rs2b0t `CUBE_IF.root`; Lost City `macro_cube`,
/// the 274 interface jag verifies 6554 with three TYPE_MODEL children,
/// the question text and the answer buttons).
const CUBE_IF_ROOT: i32 = 6554;
/// The three spinning obj models, in answer-button order.
const CUBE_IF_MODELS: [i32; 3] = [6555, 6557, 6559];
/// The cube's question TYPE_TEXT child.
const CUBE_IF_QUESTION: i32 = 6561;
/// The three answer buttons (center/side/top, rs2b0t `CUBE_IF.buttons`).
const CUBE_IF_BUTTONS: [i32; 3] = [6562, 6563, 6564];

/// The dialog-continue ceiling (rs2b0t `MAX_DIALOGUE_STEPS`).
const MAX_CONTINUES: u32 = 25;

/// Lamp: ticks one phase of the redemption may stall before the guardian
/// gives up (the Rub→IF wait, then the Confirm→reward wait). The server
/// settles the whole flow within a tick or two.
const MAX_LAMP_WAIT: u32 = 8;

/// Lamp: Rub attempts per episode (the first plus bounded re-Rubs). A Rub
/// built from a snapshot that a resolving script burial invalidates hits a
/// stale slot and the server opens no IF. The lamp is paused between Rubs
/// (the script runs and settles the pack), so re-resolving and re-Rubbing
/// recovers a transient miss. Confirm is never replayed.
const MAX_LAMP_RUBS: u32 = 3;

/// Lamp: fresh ticks the guardian leaves a lamp alone after a Rub whose
/// skill IF never opened, before it Rubs again. The `opheld1` handler opens
/// the IF on the Rub's own server tick, so an unopened IF means the Rub
/// missed (a resolving script burial moved the lamp's pack slot). The pause
/// lets the script finish settling the pack; Confirm is never replayed.
const LAMP_RETRY_COOLDOWN: u32 = 20;

/// Lamp: fresh ticks the guardian leaves a lamp alone once a whole episode
/// of [`MAX_LAMP_RUBS`] Rubs missed (one minute of 600 ms game ticks). A
/// burial script that keeps the lamp's slot moving settles inside this
/// window; after it the episode starts over with a fresh Rub.
const LAMP_STALL_COOLDOWN: u32 = 100;

/// Lamp: award-dialogue continues before the redemption is given up
/// (`xplamp_confirm`'s `mesbox` award is a single page).
const MAX_LAMP_DIALOGUE: u32 = 4;

/// Wrong-talk cooldown for an NPC slot (rs2b0t 45 s).
const WRONG_TALK_COOLDOWN_MS: u64 = 45_000;

/// Chat markers of a failed Talk-to: the NPC is not the event's owner.
const WRONG_TALK_MARKERS: &[&str] = &["trying to talk to", "It's not here for you."];

/// Canonical server response proving that this particular plant is foreign.
const PLANT_REJECTION_MARKER: &str = "It's not here for you.";
/// Canonical server response proving that the probed plant belongs to us.
const PLANT_GROWING_MARKER: &str = "The fruit isn't ready to be picked yet";
/// A featureless plant gets one bounded probe, never a speculative retry.
const PLANT_PROBE_TIMEOUT_MS: u64 = 5_000;
/// Authenticated retries are slow enough to avoid click spam.
const PLANT_RETRY_INTERVAL_MS: u64 = 3_000;
/// Authentication is temporary and belongs only to this actor instance.
const PLANT_AUTH_TIMEOUT_MS: u64 = 90_000;
/// Defensive cap for repeated growing-plant message pages.
const MAX_PLANT_CONTINUES: u32 = 25;
