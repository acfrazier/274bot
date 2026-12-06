use api::snapshot::WorldTile;

use super::{
    random_episode, CombatExpectation, FixtureFollowGate, InteractionSender, Proof, SnapshotReady,
    StepSender,
};

/// What a step sends through the client's driver.
pub enum StepKind {
    /// 377 `perform(step, { arms, budgetTicks })`: run the closure once,
    /// then wait for `wait.arm` within its observed game-tick budget.
    Perform { send: Box<StepSender> },
    /// Nav walk: arm `nav_planner::router::find` over the collision + transport
    /// graph derived from the baked pack and drive `Traveller::follow`
    /// one route step per client cycle until arrival. Identical to `Follow`;
    /// arm is `arrived(dest)`, the proof mirrors it, so a walk that ends
    /// anywhere but the destination fails the step with the terminal
    /// outcome's message.
    Walk { dest: WorldTile },
    /// Whole-world nav: arm `nav_planner::router::find` over the collision +
    /// transport graph derived from the baked pack and drive
    /// `Traveller::follow` one route step per client cycle until the route terminates.
    /// The wait arm is `arrived(dest)`; the proof mirrors it, so a follow
    /// that ends anywhere but the destination fails the step with the
    /// terminal outcome's message.
    Follow { dest: WorldTile },
    /// Follow with a fixture-controlled pause. A false result stops the
    /// traveller from polling or sending input without replacing its route
    /// or resetting its budget.
    FollowWhen {
        dest: WorldTile,
        may_poll: Box<FixtureFollowGate>,
    },
    /// Whole-world nav with the any-tile teleport layer on: like
    /// [`StepKind::Follow`], but the route arms with
    /// `FindOptions::allow_teleports`, so a destination only the packed
    /// spell/jewellery teleport edges reach routes (and the traveller
    /// executes the packed op — never the WalkTo `::tele` cheat).
    FollowTele { dest: WorldTile },
    /// Whole-window shot at the moment `wait.arm` holds: nothing is sent,
    /// then the runner fires the shot sink (headed: the panel captures
    /// the window; headless: a no-op) with the label + the terminal
    /// snapshot. The shot lands under `~/.274bot/smoke/<runId>/` as
    /// `<stamp>_<safeLabel>.png` + a `.json` sidecar.
    Shot { label: &'static str },
    /// Dialog janitor: drain the seed's dialogs **every client cycle** until
    /// `wait.arm` holds — continue a `BUTTON_CONTINUE` chat IF first
    /// (`advancestat` level-up), else answer the chat modal's `choice`-th
    /// button (1-based) when a `p_choiceN` dialog is up (the
    /// `~completequests` debugproc's Arrav-gang and Ikov-side prompts),
    /// else close the modal when one is up (the quest-completion quest
    /// scrolls, whose open main modal stalls the engine's script queue).
    /// A no-op send is harmless, so the re-send drains each dialog as it
    /// appears.
    DrainDialogs { choice: i32 },
    /// Clean IF_BUTTON logout (CC_LOGOUT), pressed once. The slot thread
    /// leaves `run_client` when `!ingame` and the host-play login FIFO
    /// handshakes again — do not call blocking `Client::login` from the
    /// runner (that freezes the panel on "logging in…"). Side icons and
    /// quest-list colour refresh from that login payload.
    /// An explicit [`Proof::LoggedOut`] arm completes on the observed
    /// off-world frame; every other arm also requires the new online session.
    Relog,
    /// Select the exact product's Make-X control from an already-open
    /// production panel through the normal interaction API.
    MakeProduct { product_id: i32 },
    /// Answer the currently observed Make-X quantity prompt.
    EnterAmount { value: i32 },
    /// Hold an admitted camera key through the normal native input owner.
    KeyGesture {
        key: api::native_input::GestureKey,
        duration_ms: u32,
    },
    /// Like [`StepKind::Perform`], but re-sends once per observed game
    /// tick (one `PLAYER_INFO`) until `wait.arm` holds (`getvar` polls,
    /// sticky `setvar tutorial`). Client cycles do not re-send it.
    Repeat { send: Box<StepSender> },
    /// Like [`StepKind::Repeat`], but retains the native refusal in the receipt.
    RepeatInteraction { send: Box<InteractionSender> },
    /// Native seed deposit through the open bank window. Pending bank-side
    /// data re-arms once per observed game tick. An accepted send waits for
    /// `wait.arm` without sending again, for at most two observed game ticks.
    /// The runner owns the attempt so missing rows, missing Deposit All
    /// operations and refused sends name their branch in the failure.
    NativeSeedDeposit {
        unnoted_id: i32,
        quantity: i32,
        note_id: Option<i32>,
    },
    /// Host-only fleet observation. Sends no game action and advances only
    /// when `ready` accepts the evolving driven-slot snapshot. Companion
    /// closures may feed the same shared witness. `evidence` is the named
    /// receipt emitted by headed and headless runners.
    Await {
        evidence: &'static str,
        ready: Box<SnapshotReady>,
        /// Read-only terminal summary of what this step is still
        /// waiting for, plus any observation values it reports.
        /// The runner appends the most recent reached summary to
        /// the failure message (a step tick budget, the whole-run
        /// deadline, or a later step), and records it as the pass
        /// receipt's message. A failure receipt therefore names
        /// the unmet witness terms instead of only the step, and a
        /// pass receipt still records observation values, such as
        /// a chance outcome that must never gate the run. It sends
        /// nothing and must not change witness or game state.
        /// `None` keeps the plain messages.
        summary: Option<Box<dyn Fn() -> String + Send + Sync>>,
    },
    /// Scenario-only native lamp witness. Sends no game action. The runner
    /// latches one post-entry episode from its existing host hold input plus
    /// snapshot facts: hold while `lamp_id` is present, `reward_stat` XP
    /// advance, consumption, the source-identified award continuation,
    /// drainage, and hold release. This is host observation, not snapshot
    /// ownership.
    ObserveLampRedemption { lamp_id: i32, reward_stat: i32 },
    /// Observe one authentic server-owned Maze episode. The runner captures
    /// the pre-event return tile/inventory before any optional one-shot
    /// `trigger` send, then requires a held canonical spawn, ordered tile
    /// progress, the shrine region, server return/reward, and native hold
    /// release. It never sends movement, doors, or Touch.
    ObserveMazeCompletion {
        spawns: &'static [WorldTile],
        shrine: WorldTile,
        shrine_radius: i32,
        min_progress: i32,
        entry_shot: &'static str,
        /// One authentic debugproc, sent after the pre-entry baseline is
        /// latched. `macro_maze` starts itself; do not wait on the transient
        /// Old Man NPC.
        trigger: Option<&'static str>,
    },
    /// Observe combat XP across at most two stall sessions. After a catch-less
    /// first bank visit, require a closed bank, return to `stand`, and renewed
    /// native `guard_ready` evidence. A second unqualified bank visit fails.
    /// Sends no actions and preserves the Start-anchored cumulative XP arm.
    ObserveStallCombat {
        stand: WorldTile,
        /// Client-observation proofs are refused at construction, at any depth.
        guard_ready: Proof,
    },
    /// Observe fresh XP after a bank return. A fresh bank visit starts a
    /// bounded return leg; its closed-bank arrival at `stand` restarts the
    /// XP baseline and the same game-tick budget. At most `max_restarts`
    /// further bank returns may restart the watch. Each bank/return phase
    /// has the same finite budget. Sends no actions.
    /// The scenario's whole-run wall-clock deadline remains the outer limit.
    ObserveCombatAcrossBankReturns {
        stand: WorldTile,
        radius: i32,
        max_restarts: u8,
    },
    /// Wait for the card's selected combat style (`wait.arm`, a varp proof)
    /// across the Loot-count bank trips that may come before it. A card that
    /// selects its style only out of combat, after its restock and its bank
    /// task, can first fight a catch or loot a public drop; each such item
    /// sends it on a whole bank trip. Two content progress signals restart
    /// the step's game-tick budget: a fresh open bank that shows more
    /// `deposit_id` than this step has seen (one completed trip), and an XP
    /// gain in `progress_stat` (one successful restock action). The budget so
    /// bounds one leg between progress signals, not the number of trips.
    /// Melee XP (Attack, Strength or Defence) that rises while the pack holds
    /// an item in `food` and the arm does not hold fails at once: the card
    /// fought without its selected style although it was free to select it.
    /// Sends no actions.
    ObserveStyleAcrossLootTrips {
        deposit_id: i32,
        food: &'static [i32],
        progress_stat: i32,
    },
    /// Summon one random event through the engine's own random-event
    /// machinery and judge the host Guardian's handling of it
    /// ([`random_episode`]). The runner sends only the cell's trigger (and
    /// re-sends it on a fresh busy reply); everything else is observed from
    /// the host hold and the snapshot. A trigger that needs a missing engine
    /// test patch ends the run as UNAVAILABLE, not FAIL.
    ObserveRandomEvent {
        cell: random_episode::RandomEventCell,
    },
    /// Read a cache-defined varbit against the current base-varp snapshot.
    /// The receive status is Unknown; a matching caller-supplied witness is
    /// required for the equality proof. This step sends no client action.
    ObserveVarbit { id: i32 },
    /// Read the current menu's typed operation and target entries while this
    /// step is armed. It accepts an immutable client view and sends nothing.
    ObserveMenu,
    /// Sample only the selected actor's immutable native view. Sends nothing.
    /// Pair the wait arm with a top-level actor proof for the same selector.
    ObserveActor { actor: api::snapshot::ActorSelector },
    /// Begin a named interval over existing read-only combat, HP and target views.
    /// Transit outside an interval is disclosed but does not invalidate the run.
    /// A death label exempts ALL combat only if HP zero is observed before End.
    /// Open it only around the deliberate death and keep it short: the observer
    /// cannot identify who dealt a hit. Unpaired boundaries fail at construction.
    BeginMeasuredWindow {
        name: &'static str,
        expectation: CombatExpectation,
    },
    /// End the matching interval. A labelled window without death gets no combat exemption.
    EndMeasuredWindow { name: &'static str },
    /// Host starts the catalog isolate (`script_start_load`) or compiled
    /// card (`start_compiled`) once when the live pump sees this step.
    /// No-op on the client. File cards wait a one-game-tick arm; compiled
    /// cards wait until Start is Running (or fail with the rejection).
    StartScript,
    /// Host stops the selected script and its walk. No-op on the client.
    StopScript,
}
