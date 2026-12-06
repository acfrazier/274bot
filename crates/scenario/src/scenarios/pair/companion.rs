use super::kq_scenario::seed_kq_profile;
use super::kq_witness::{KQ_BANK, KQ_MEMBER_ROPES};
use super::snapshot::{
    pair_bank_id, pair_inv_any, pair_inv_id, pair_near, pair_stat, pair_weapon_equipped,
    pair_wear_first_inv,
};
use super::*;

#[derive(Clone, Copy)]
pub(super) enum PairCompanionKind {
    AirRunner,
    MuleMule,
    FlaxSpinner,
    DuelPeer,
    ClueHelper,
    KqMember,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PairPrepStage {
    WaitMainland,
    TutSkip,
    Relog,
    WaitRelog,
    ReseedTutorial,
    WaitReseedConfirm,
    Seed,
    WaitSeed,
    AckBank,
    CloseBank,
    FirstLoad,
    WaitReady,
    Wear,
    WaitWear,
    Idle,
}

pub(super) struct PairCompanionSlot {
    pub(super) kind: PairCompanionKind,
    pub(super) profile: usize,
    stage: PairPrepStage,
    logout_sent: bool,
    pub(super) kq_has_pass: bool,
    saw_logout: bool,
    logout_session: u64,
    seed_sent: bool,
    seed_scene_generation: Option<u64>,
    first_load_sent: bool,
    last_action: Option<Instant>,
    pub(super) clue_witness: Option<Arc<Mutex<ClueFleetWitness>>>,
    pub(super) kq_witness: Option<Arc<Mutex<KqFleetWitness>>>,
    pub(super) prep_barrier: Option<PairPrepBarrier>,
    tutorial_reseed: Option<crate::tutorial::PostRelogTutorial>,
    /// This frame pressed the logout; the host must post the slot's explicit
    /// Login, a real one-shot command. The companion hook returns it once and
    /// clears it.
    login_wanted: bool,
}

impl PairCompanionSlot {
    pub(super) fn new(kind: PairCompanionKind) -> Self {
        Self {
            profile: 1,
            kind,
            stage: PairPrepStage::WaitMainland,
            kq_has_pass: true,
            logout_sent: false,
            saw_logout: false,
            logout_session: 0,
            seed_sent: false,
            seed_scene_generation: None,
            first_load_sent: false,
            last_action: None,
            clue_witness: None,
            kq_witness: None,
            prep_barrier: None,
            tutorial_reseed: None,
            login_wanted: false,
        }
    }
}

fn pair_companion_frame(c: &mut Client, slot: &mut PairCompanionSlot) {
    let mut snap = GameSnapshot::default();
    snap.rebuild(c);
    let now = Instant::now();
    let inv_tab = snap
        .side_tabs()
        .iter()
        .any(|tab| tab.index == 3 && tab.available);
    if !pair_companion_stage(c, slot, &snap, now, inv_tab) {
        return;
    }
    if slot.stage == PairPrepStage::Idle {
        if let Some(barrier) = &slot.prep_barrier {
            barrier.mark_ready(slot.profile);
        }
    }
    pair_companion_witnesses(c, slot, &snap, now);
}

/// One frame of the prep state machine. `false` means the frame stopped
/// early (send pacing, or a stage transition whose original `return`
/// skipped the frame's trailing barrier and witness observation), exactly
/// as the merged inline frame's `return`s did.
fn pair_companion_stage(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
    inv_tab: bool,
) -> bool {
    match slot.stage {
        PairPrepStage::WaitMainland
        | PairPrepStage::TutSkip
        | PairPrepStage::Relog
        | PairPrepStage::WaitRelog
        | PairPrepStage::ReseedTutorial
        | PairPrepStage::WaitReseedConfirm
        | PairPrepStage::Seed => pair_companion_stage_early(c, slot, snap, now, inv_tab),
        _ => pair_companion_stage_late(c, slot, snap, now),
    }
}

/// The first half of the prep state machine (mainland through seed send).
fn pair_companion_stage_early(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
    inv_tab: bool,
) -> bool {
    match slot.stage {
        PairPrepStage::WaitMainland => pair_companion_wait_mainland(c, slot),
        PairPrepStage::TutSkip => pair_companion_tut_skip(c, slot, now),
        PairPrepStage::Relog => pair_companion_relog_send(c, slot, now),
        PairPrepStage::WaitRelog => pair_companion_relog_wait(c, slot, snap, inv_tab),
        PairPrepStage::ReseedTutorial => pair_companion_reseed_send(c, slot, snap, now),
        PairPrepStage::WaitReseedConfirm => pair_companion_reseed_confirm(c, slot, snap, now),
        PairPrepStage::Seed => pair_companion_seed(c, slot, now),
        _ => true,
    }
}

/// The second half of the prep state machine (wait-seed through idle).
fn pair_companion_stage_late(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
) -> bool {
    match slot.stage {
        PairPrepStage::WaitSeed => pair_companion_wait_seed(c, slot, snap),
        PairPrepStage::AckBank => pair_companion_ack_bank(c, slot, snap, now),
        PairPrepStage::CloseBank => pair_companion_close_bank(c, slot, snap, now),
        PairPrepStage::FirstLoad => pair_companion_first_load(c, slot, now),
        PairPrepStage::WaitReady => pair_companion_wait_ready(slot, snap),
        PairPrepStage::Wear => pair_companion_wear(c, slot, snap, now),
        PairPrepStage::WaitWear => pair_companion_wait_wear(c, slot, snap, now),
        PairPrepStage::Idle => true,
        _ => true,
    }
}

fn pair_companion_wait_mainland(c: &Client, slot: &mut PairCompanionSlot) -> bool {
    if c.ingame && c.scene_state == 2 && c.map_build_base_x >= 3000 {
        slot.stage = PairPrepStage::TutSkip;
    }
    true
}

fn pair_companion_tut_skip(c: &mut Client, slot: &mut PairCompanionSlot, now: Instant) -> bool {
    if !send_ok(slot, now) {
        return false;
    }
    cheat(c, crate::tutorial::TUTORIAL_SETVAR);
    cheat(c, crate::tutorial::TUTORIAL_GETVAR);
    slot.last_action = Some(now);
    slot.stage = PairPrepStage::Relog;
    true
}

fn pair_companion_relog_send(c: &mut Client, slot: &mut PairCompanionSlot, now: Instant) -> bool {
    if c.ingame && !slot.logout_sent {
        if !send_ok(slot, now) {
            return false;
        }
        let ifaces = std::sync::Arc::clone(&c.ifaces);
        if logout(c, ifaces.as_slice()) {
            slot.logout_sent = true;
            slot.logout_session = c.gens.session;
            slot.last_action = Some(now);
            slot.stage = PairPrepStage::WaitRelog;
            // The companion's prep relog exits here. Ask the host for the
            // operator's explicit Login, a real one-shot command.
            slot.login_wanted = true;
        }
    }
    true
}

/// The relog gates' observations, one named field each (the merged bool
/// parameter list is what this replaces).
#[derive(Clone, Copy)]
struct PairRelogFlags {
    logout_sent: bool,
    saw_logout: bool,
    ingame: bool,
    inv_tab: bool,
}

fn pair_companion_relog_wait(
    c: &Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    inv_tab: bool,
) -> bool {
    // The 289 engine retries pending `player_logout` saves every
    // 15s (`engine/src/engine/World.ts:795-803`) and rejects a login
    // while that save is pending (`World.ts:812-821`). The host paces a
    // same-world clean relog from its exit and probes response 5 at 5s
    // intervals within a 30s budget, under shared admission limits
    // (`crates/host-play/src/play_login.rs`, `clean_release_admission_at`
    // and `defer_clean_release_at`); generic fallback still waits 60s.
    // Sending logout or sleeping is therefore not release evidence.
    // Require the successful new session to publish scene2 and the
    // inventory tab before seeding.
    let mut flags = PairRelogFlags {
        logout_sent: slot.logout_sent,
        saw_logout: slot.saw_logout,
        ingame: snap.ingame(),
        inv_tab,
    };
    let logout_observed = pair_relog_seen(&flags, slot.logout_session, c.gens.session);
    if logout_observed {
        slot.saw_logout = true;
        flags.saw_logout = true;
        if !snap.ingame() {
            return false;
        }
    }
    if pair_relog_ready(&flags, snap.scene_state()) {
        if matches!(slot.kind, PairCompanionKind::DuelPeer) {
            slot.stage = PairPrepStage::ReseedTutorial;
        } else {
            slot.stage = PairPrepStage::Seed;
        }
    }
    true
}

fn pair_relog_seen(flags: &PairRelogFlags, logout_session: u64, session: u64) -> bool {
    flags.saw_logout || !flags.ingame || (flags.logout_sent && session != logout_session)
}

fn pair_relog_ready(flags: &PairRelogFlags, scene_state: i32) -> bool {
    flags.saw_logout && flags.ingame && scene_state == 2 && flags.inv_tab
}

fn pair_companion_reseed_send(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
) -> bool {
    if !send_ok(slot, now) {
        return false;
    }
    // Fresh-account post-relog reseed: the kit-close queue has
    // already run in the new session. The DuelPeer wields a bronze
    // scimitar below, which needs `tutorial > 400` for the tab.
    let baseline = crate::tutorial::chat_baseline(snap);
    cheat(c, crate::tutorial::TUTORIAL_SETVAR);
    cheat(c, crate::tutorial::TUTORIAL_GETVAR);
    slot.tutorial_reseed = Some(crate::tutorial::PostRelogTutorial::new(baseline));
    slot.last_action = Some(now);
    slot.stage = PairPrepStage::WaitReseedConfirm;
    true
}

fn pair_companion_reseed_confirm(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
) -> bool {
    let confirmed = match slot.tutorial_reseed.as_ref() {
        Some(reseed) => match reseed.check(snap) {
            Ok(confirmed) => confirmed,
            Err(error) => {
                // No fresh reply within the helper's bound: re-arm
                // with a new baseline rather than wedging. The
                // driven slot's own fresh seed still gates Start.
                println!("{error}");
                slot.stage = PairPrepStage::ReseedTutorial;
                return false;
            }
        },
        None => false,
    };
    if confirmed {
        println!("{}", crate::tutorial::confirmation_log());
        slot.stage = PairPrepStage::Seed;
    } else if send_ok(slot, now) {
        cheat(c, crate::tutorial::TUTORIAL_GETVAR);
        slot.last_action = Some(now);
    }
    true
}

fn pair_companion_seed(c: &mut Client, slot: &mut PairCompanionSlot, now: Instant) -> bool {
    if !send_ok(slot, now) {
        return false;
    }
    if !slot.seed_sent {
        // Capture the last pre-teleport scene generation. Tile/stat
        // updates can arrive before the teleport's scene rebuild; the
        // paired Start barrier must not admit that transient snapshot.
        slot.seed_scene_generation = Some(c.gens.scene);
        cheat(c, "~clearinv");
        pair_companion_seed_kit(c, slot);
        slot.seed_sent = true;
        slot.last_action = Some(now);
    }
    slot.stage = PairPrepStage::WaitSeed;
    true
}

fn pair_companion_seed_kit(c: &mut Client, slot: &PairCompanionSlot) {
    match slot.kind {
        PairCompanionKind::AirRunner | PairCompanionKind::MuleMule => {
            cheat(c, &format!("givebank blankrune {RUNE_ESSENCE_SEED}"));
            cheat(
                c,
                &tele_args(
                    FALADOR_EAST_BANK.level,
                    FALADOR_EAST_BANK.x,
                    FALADOR_EAST_BANK.z,
                ),
            );
        }
        PairCompanionKind::FlaxSpinner => {
            cheat(c, "setstat crafting 10");
            cheat(c, &tele_args(FLAX_MEET.level, FLAX_MEET.x, FLAX_MEET.z));
        }
        PairCompanionKind::DuelPeer => {
            cheat(c, "give bronze_scimitar 1");
            cheat(
                c,
                &tele_args(DUEL_CHALLENGE.level, DUEL_CHALLENGE.x, DUEL_CHALLENGE.z),
            );
        }
        PairCompanionKind::ClueHelper => {
            cheat(
                c,
                &tele_args(DUEL_CHALLENGE.level, DUEL_CHALLENGE.x, DUEL_CHALLENGE.z),
            );
        }
        PairCompanionKind::KqMember => seed_kq_profile(c, slot.kq_has_pass, KQ_MEMBER_ROPES),
    }
}

fn pair_companion_wait_seed(c: &Client, slot: &mut PairCompanionSlot, snap: &GameSnapshot) -> bool {
    match slot.kind {
        PairCompanionKind::AirRunner | PairCompanionKind::MuleMule => {
            if pair_near(snap, FALADOR_EAST_BANK, 8) {
                slot.stage = PairPrepStage::AckBank;
            }
        }
        PairCompanionKind::FlaxSpinner => {
            if pair_near(snap, FLAX_MEET, 8)
                && pair_stat(snap, CRAFTING_STAT) >= 10
                && pair_inv_id(snap, FLAX_ID) == 0
                && pair_inv_id(snap, BOW_STRING_ID) == 0
            {
                slot.stage = PairPrepStage::Idle;
            }
        }
        PairCompanionKind::DuelPeer => {
            if pair_near(snap, DUEL_CHALLENGE, 8) && pair_inv_any(snap) {
                slot.stage = PairPrepStage::Wear;
            }
        }
        PairCompanionKind::ClueHelper => {
            if post_seed_scene_ready(slot.seed_scene_generation, c.gens.scene, c.scene_state)
                && pair_near(snap, DUEL_CHALLENGE, 8)
            {
                slot.stage = PairPrepStage::Idle;
            }
        }
        PairCompanionKind::KqMember => {
            if post_seed_scene_ready(slot.seed_scene_generation, c.gens.scene, c.scene_state)
                && pair_near(snap, KQ_BANK, 8)
                && pair_stat(snap, 0) >= 99
            {
                slot.stage = PairPrepStage::Idle;
            }
        }
    }
    true
}

fn pair_companion_ack_bank(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
) -> bool {
    if pair_bank_id(snap, RUNE_ESSENCE_ID) >= RUNE_ESSENCE_SEED
        && snap.bank_loaded()
        && snap.bank_component_id() >= 0
        && pair_near(snap, FALADOR_EAST_BANK, 8)
    {
        slot.stage = PairPrepStage::CloseBank;
        return false;
    }
    if !send_ok(slot, now) {
        return false;
    }
    match Interactions::new(snap, c).open_nearest_booth() {
        SendResult::Sent { .. } | SendResult::Refused { .. } => {}
    }
    slot.last_action = Some(now);
    true
}

fn pair_companion_close_bank(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
) -> bool {
    if snap.bank_component_id() < 0 {
        slot.stage = PairPrepStage::FirstLoad;
        return false;
    }
    if !send_ok(slot, now) {
        return false;
    }
    match Interactions::new(snap, c).close_modal() {
        SendResult::Sent { .. } | SendResult::Refused { .. } => {}
    }
    slot.last_action = Some(now);
    true
}

fn pair_companion_first_load(c: &mut Client, slot: &mut PairCompanionSlot, now: Instant) -> bool {
    if !send_ok(slot, now) {
        return false;
    }
    if !slot.first_load_sent {
        let n = pair_companion_first_load_count(slot.kind);
        cheat(c, &format!("give blankrune {n}"));
        cheat(
            c,
            &tele_args(
                MULECRAFTER_AIR_RUINS.level,
                MULECRAFTER_AIR_RUINS.x,
                MULECRAFTER_AIR_RUINS.z,
            ),
        );
        slot.first_load_sent = true;
        slot.last_action = Some(now);
    }
    slot.stage = PairPrepStage::WaitReady;
    true
}

fn pair_companion_first_load_count(kind: PairCompanionKind) -> i32 {
    match kind {
        PairCompanionKind::AirRunner => PAIR_AIR_FIRST_LOAD,
        PairCompanionKind::MuleMule => PAIR_MULE_FIRST_LOAD,
        PairCompanionKind::FlaxSpinner
        | PairCompanionKind::DuelPeer
        | PairCompanionKind::ClueHelper
        | PairCompanionKind::KqMember => 0,
    }
}

fn pair_companion_wait_ready(slot: &mut PairCompanionSlot, snap: &GameSnapshot) -> bool {
    let want = pair_companion_first_load_count(slot.kind);
    if pair_near(snap, MULECRAFTER_AIR_RUINS, 8)
        && pair_inv_id(snap, RUNE_ESSENCE_ID) >= want
        && snap.bank_component_id() < 0
    {
        slot.stage = PairPrepStage::Idle;
    }
    true
}

fn pair_companion_wear(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
) -> bool {
    if !send_ok(slot, now) {
        return false;
    }
    pair_wear_first_inv(c, snap);
    slot.last_action = Some(now);
    slot.stage = PairPrepStage::WaitWear;
    true
}

fn pair_companion_wait_wear(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
) -> bool {
    if pair_near(snap, DUEL_CHALLENGE, 8) && pair_weapon_equipped(snap) && snap.modals().main < 0 {
        slot.stage = PairPrepStage::Idle;
    } else if send_ok(slot, now) {
        pair_wear_first_inv(c, snap);
        slot.last_action = Some(now);
    }
    true
}

fn pair_companion_witnesses(
    c: &mut Client,
    slot: &mut PairCompanionSlot,
    snap: &GameSnapshot,
    now: Instant,
) {
    if let Some(witness) = &slot.clue_witness {
        witness.lock().expect("clue witness mutex").observe(1, snap);
    }
    if let Some(witness) = &slot.kq_witness {
        let finish_started = {
            let mut witness = witness.lock().expect("KQ witness mutex");
            witness.observe(slot.profile, snap);
            witness.finish_started()
        };
        // During the safe finish the fleet's scripts are stopped, so a
        // bank this companion still has open stays open until it is
        // closed here. Before the finish this frame never sends a
        // close: the running script owns its bank.
        if finish_started && snap.bank_component_id() >= 0 && send_ok(slot, now) {
            match Interactions::new(snap, c).close_modal() {
                SendResult::Sent { .. } | SendResult::Refused { .. } => {}
            }
            slot.last_action = Some(now);
        }
    }
}

fn post_seed_scene_ready(
    seed_scene_generation: Option<u64>,
    scene_generation: u64,
    scene_state: i32,
) -> bool {
    seed_scene_generation.is_some_and(|seed| scene_generation != seed) && scene_state == 2
}

fn send_ok(slot: &PairCompanionSlot, now: Instant) -> bool {
    slot.last_action
        .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(400))
}

pub(super) fn pair_companion_hook(
    mut slot: PairCompanionSlot,
) -> Box<dyn FnMut(&mut Client) -> bool + Send> {
    Box::new(move |c| {
        pair_companion_frame(c, &mut slot);
        std::mem::take(&mut slot.login_wanted)
    })
}

pub(super) fn pair_companion(kind: PairCompanionKind) -> Companion {
    Companion {
        profile: 1,
        per_frame: {
            let slot = PairCompanionSlot::new(kind);
            pair_companion_hook(slot)
        },
    }
}
pub(super) fn pair_prep_companion(
    kind: PairCompanionKind,
    prep_barrier: PairPrepBarrier,
) -> Companion {
    Companion {
        profile: 1,
        per_frame: {
            let mut slot = PairCompanionSlot::new(kind);
            slot.prep_barrier = Some(prep_barrier);
            pair_companion_hook(slot)
        },
    }
}
