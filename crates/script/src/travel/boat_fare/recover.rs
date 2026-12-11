//! The Karamja boat-fare recovery state machine.

use super::*;

/// Per-attempt stand re-selections while Luthas wanders (`npc 379`
/// `wanderrange: 5`, `maxrange: 7`, `m45_49.jm2:5842-6502`).
const STAND_RETARGETS: u32 = 7;

pub(super) enum Stage {
    LocateLuthas(Locate),
    WaitLuthas(Waiting),
    TalkWalk(Approach),
    Talk(Dialogue),
    Fill(Fill),
}

/// Walking to Luthas's spawn tile without interacting.
pub(super) struct Locate {
    second: bool,
    attempt: u32,
    tried_stands: TriedStands,
    staging_tile: WorldTile,
    walk: Walk,
}

/// Waiting for Luthas to be posted after a staging walk.
pub(super) struct Waiting {
    second: bool,
    attempt: u32,
    tried_stands: TriedStands,
}

/// Walking to a talk stand beside Luthas.
pub(super) struct Approach {
    second: bool,
    attempt: u32,
    retargets: u32,
    tried_stands: TriedStands,
    stand: WorldTile,
    walk: Walk,
}

/// The dialogue at a reached talk stand.
pub(super) struct Dialogue {
    second: bool,
    attempt: u32,
    tried_stands: TriedStands,
    stand: WorldTile,
    talk: Talk,
}

/// What one recovery step decided: the next stage, or the recovery's result.
enum Flow {
    Next(Box<Stage>),
    Return(Option<bool>),
}

/// Frozen `recoverBoatFare(dest, missing, log)` (`karamjaRecovery.ts:24–58`).
/// `Some(true)` once the pack holds the fare.
pub struct Recover {
    pub(super) facts: Rc<BoatFacts>,
    pub(super) stage: Stage,
    pub(super) _guard: Guard,
}

impl Recover {
    /// Frozen `recoverBoatFare`'s gate and first talk leg. `Err(false)` when
    /// no recovery applies or it cannot start; log lines go to `logs`.
    pub fn start(
        dest: WorldTile,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, bool> {
        if RECOVERING.with(Cell::get) || interrupted(host) {
            return Err(false);
        }
        let Some(facts) = recovery_facts(dest, host, logs)? else {
            return Err(false);
        };
        if inventory_full() && held(facts.banana) == 0 {
            logs.push_back("boat fare recovery needs one free inventory slot".into());
            return Err(false);
        }
        let guard = Guard::take().ok_or(false)?;
        logs.push_back(format!(
            "no boat fare: earning {} coins at {}'s plantation",
            facts.coin_payout, facts.luthas_name
        ));
        let stage = Self::talk(&facts, false, 1, TriedStands::default(), host, logs)?;
        Ok(Self {
            facts,
            stage,
            _guard: guard,
        })
    }

    /// The first route to Luthas. Each failure spends the shared retry budget.
    pub(super) fn talk(
        facts: &BoatFacts,
        second: bool,
        attempt: u32,
        tried_stands: TriedStands,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Stage, bool> {
        if host.talk_target(&facts.luthas_name).is_none() {
            return Self::locate_luthas(facts, second, attempt, tried_stands, host, logs);
        }
        Self::talk_posted(facts, second, attempt, tried_stands, host, logs)
    }

    /// Walk to Luthas's spawn tile without interacting.
    pub(super) fn locate_luthas(
        facts: &BoatFacts,
        second: bool,
        mut attempt: u32,
        tried_stands: TriedStands,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Stage, bool> {
        let staging_tile = facts.luthas_anchor;
        loop {
            if interrupted(host) {
                return Err(false);
            }
            match Walk::begin_compat_avoiding(
                staging_tile,
                2,
                TALK_WALK_MS,
                false,
                WalkOptions::default(),
                host,
            ) {
                Ok(walk) => {
                    return Ok(Stage::LocateLuthas(Locate {
                        second,
                        attempt,
                        tried_stands,
                        staging_tile,
                        walk,
                    }));
                }
                Err(true) => {
                    if host.talk_target(&facts.luthas_name).is_some() {
                        return Self::talk_posted(facts, second, attempt, tried_stands, host, logs);
                    }
                    let detail = "the staging walk ended without Luthas in view";
                    log_staging_failure(logs, attempt, staging_tile, detail);
                    return Ok(Stage::WaitLuthas(Waiting {
                        second,
                        attempt,
                        tried_stands,
                    }));
                }
                Err(false) => {
                    let detail = "the host could not start the walk to Luthas's spawn tile";
                    log_staging_failure(logs, attempt, staging_tile, detail);
                    if attempt >= TALK_ATTEMPTS {
                        log_terminal_failure(logs, attempt, detail);
                        return Err(false);
                    }
                    attempt += 1;
                }
            }
        }
    }

    /// Frozen `talk()` after a talkable scene row has been observed.
    pub(super) fn talk_posted(
        facts: &BoatFacts,
        second: bool,
        mut attempt: u32,
        mut tried_stands: TriedStands,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Stage, bool> {
        while attempt <= TALK_ATTEMPTS {
            if interrupted(host) {
                return Err(false);
            }
            let stand = match next_talk_stand(host, &facts.luthas_name, &tried_stands) {
                Ok(stand) => stand,
                Err(reason) => {
                    let detail = format!("no reachable stand: {reason}");
                    if attempt == 1 {
                        record_recovery_log(
                            logs,
                            format!("boat fare Luthas recovery could not start: {detail}"),
                        );
                    } else {
                        log_terminal_failure(logs, attempt - 1, &detail);
                    }
                    return Err(false);
                }
            };
            match Walk::begin_compat_avoiding(
                stand,
                0,
                TALK_WALK_MS,
                false,
                WalkOptions::default(),
                host,
            ) {
                Ok(walk) => {
                    return Ok(Stage::TalkWalk(Approach {
                        second,
                        attempt,
                        retargets: 0,
                        tried_stands,
                        stand,
                        walk,
                    }));
                }
                Err(true) => {
                    return Ok(Stage::Talk(Dialogue {
                        second,
                        attempt,
                        tried_stands,
                        stand,
                        talk: Talk::start(facts, host, logs)?,
                    }));
                }
                Err(false) => {
                    let detail = "the host could not start a walk to the stand";
                    log_approach_failure(logs, attempt, ApproachFailure::Walk, stand, detail);
                    tried_stands.insert(stand);
                    if let Some(current) = here() {
                        tried_stands.insert(current);
                    }
                    if attempt >= TALK_ATTEMPTS {
                        log_terminal_failure(logs, attempt, detail);
                        return Err(false);
                    }
                    attempt += 1;
                }
            }
        }
        Err(false)
    }

    /// The op that stops the native walk this recovery has in flight.
    pub fn release(&self) -> Option<InteractReq> {
        match &self.stage {
            Stage::TalkWalk(approach) => Some(approach.walk.release()),
            Stage::LocateLuthas(locate) => Some(locate.walk.release()),
            Stage::WaitLuthas(_) => None,
            Stage::Fill(fill) => match &fill.phase {
                FillPhase::Search(SearchCrate {
                    phase: SearchCratePhase::Walk,
                    walk: Some(walk),
                })
                | FillPhase::Final(SearchCrate {
                    phase: SearchCratePhase::Walk,
                    walk: Some(walk),
                })
                | FillPhase::WalkCrate(walk)
                | FillPhase::Pick(Pick {
                    phase: PickPhase::Walk,
                    walk: Some(walk),
                    ..
                })
                | FillPhase::Pack(PackOne::Walk { walk, .. }) => walk.release(),
                _ => None,
            },
            Stage::Talk(Dialogue {
                talk: Talk::Open { reach, .. },
                ..
            }) => reach.release(),
            Stage::Talk(_) => None,
        }
    }

    /// `Some(fare_held)` once the recovery ended.
    pub fn step(&mut self, host: &mut dyn Host, logs: &mut VecDeque<String>) -> Option<bool> {
        if interrupted(host) {
            if let Some(stop) = self.release() {
                host.emit(stop);
            }
            return Some(false);
        }
        let flow = match &mut self.stage {
            Stage::LocateLuthas(locate) => step_locate(&self.facts, locate, host, logs),
            Stage::WaitLuthas(waiting) => step_waiting(&self.facts, waiting, host, logs),
            Stage::TalkWalk(approach) => step_approach(&self.facts, approach, host, logs),
            Stage::Talk(dialogue) => step_dialogue(&self.facts, dialogue, host, logs),
            Stage::Fill(fill) => step_fill(&self.facts, fill, host, logs),
        };
        match flow {
            Flow::Next(stage) => {
                self.stage = *stage;
                None
            }
            Flow::Return(done) => done,
        }
    }
}

/// Carries a stage constructor's result: the new stage, or the recovery's end.
fn advance(next: Result<Stage, bool>) -> Flow {
    match next {
        Ok(stage) => Flow::Next(Box::new(stage)),
        Err(done) => Flow::Return(Some(done)),
    }
}

fn step_locate(
    facts: &BoatFacts,
    locate: &mut Locate,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let (second, attempt, tried_stands, staging_tile) = (
        locate.second,
        locate.attempt,
        locate.tried_stands,
        locate.staging_tile,
    );
    let Some(settled) = locate.walk.step(host) else {
        return Flow::Return(None);
    };
    if host.talk_target(&facts.luthas_name).is_some() {
        advance(Recover::talk_posted(
            facts,
            second,
            attempt,
            tried_stands,
            host,
            logs,
        ))
    } else if settled && host.arrived(staging_tile, 2) {
        let detail = "the staging walk ended without Luthas in view";
        log_staging_failure(logs, attempt, staging_tile, detail);
        Flow::Next(Box::new(Stage::WaitLuthas(Waiting {
            second,
            attempt,
            tried_stands,
        })))
    } else {
        let detail = "the host walk did not reach Luthas's spawn tile";
        log_staging_failure(logs, attempt, staging_tile, detail);
        if attempt >= TALK_ATTEMPTS {
            log_terminal_failure(logs, attempt, detail);
            return Flow::Return(Some(false));
        }
        advance(Recover::locate_luthas(
            facts,
            second,
            attempt + 1,
            tried_stands,
            host,
            logs,
        ))
    }
}

fn step_waiting(
    facts: &BoatFacts,
    waiting: &Waiting,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let (second, attempt, tried_stands) = (waiting.second, waiting.attempt, waiting.tried_stands);
    if host.talk_target(&facts.luthas_name).is_some() {
        if attempt >= TALK_ATTEMPTS {
            log_terminal_failure(
                logs,
                attempt,
                "the staging walk ended without Luthas in view",
            );
            return Flow::Return(Some(false));
        }
        advance(Recover::talk_posted(
            facts,
            second,
            attempt + 1,
            tried_stands,
            host,
            logs,
        ))
    } else {
        let detail = "the staging walk ended without Luthas in view";
        if attempt >= TALK_ATTEMPTS {
            log_terminal_failure(logs, attempt, detail);
            return Flow::Return(Some(false));
        }
        advance(Recover::locate_luthas(
            facts,
            second,
            attempt + 1,
            tried_stands,
            host,
            logs,
        ))
    }
}

fn step_approach(
    facts: &BoatFacts,
    approach: &mut Approach,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    match approach.walk.step(host) {
        None => step_approach_inflight(facts, approach, host, logs),
        Some(true) => step_approach_arrived(facts, approach, host, logs),
        Some(false) => fail_approach_walk(facts, approach, approach.stand, host, logs),
    }
}

fn step_approach_inflight(
    facts: &BoatFacts,
    approach: &Approach,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    if luthas_operable_here(host, &facts.luthas_name) == Some(true) {
        approach.walk.abort(host);
        return start_dialogue_at(
            facts,
            approach,
            here().unwrap_or(approach.stand),
            host,
            logs,
        );
    }
    if approach.retargets < STAND_RETARGETS
        && !stand_still_beside_luthas(host, &facts.luthas_name, approach.stand)
    {
        approach.walk.abort(host);
        return retarget_approach(facts, approach, host, logs);
    }
    Flow::Return(None)
}

fn step_approach_arrived(
    facts: &BoatFacts,
    approach: &Approach,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let (modal, cont) = chat_state();
    if modal != -1 || cont {
        return start_dialogue_at(facts, approach, approach.stand, host, logs);
    }
    match luthas_operable_here(host, &facts.luthas_name) {
        Some(true) => start_dialogue_at(facts, approach, approach.stand, host, logs),
        Some(false) if approach.retargets < STAND_RETARGETS => {
            retarget_approach(facts, approach, host, logs)
        }
        Some(false) => fail_approach_moved(
            facts,
            approach,
            "Luthas moved away from the selected stand",
            host,
            logs,
        ),
        None => restage_missing_luthas(facts, approach, host, logs),
    }
}

fn start_dialogue_at(
    facts: &BoatFacts,
    approach: &Approach,
    stand: WorldTile,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    match Talk::start(facts, host, logs) {
        Ok(talk) => Flow::Next(Box::new(Stage::Talk(Dialogue {
            second: approach.second,
            attempt: approach.attempt,
            tried_stands: approach.tried_stands,
            stand,
            talk,
        }))),
        Err(done) => Flow::Return(Some(done)),
    }
}

fn retarget_approach(
    facts: &BoatFacts,
    approach: &Approach,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let Ok(stand) = next_talk_stand(host, &facts.luthas_name, &approach.tried_stands) else {
        return fail_approach_moved(
            facts,
            approach,
            "no reachable stand after Luthas moved",
            host,
            logs,
        );
    };
    match Walk::begin_compat_avoiding(stand, 0, TALK_WALK_MS, false, WalkOptions::default(), host) {
        Ok(walk) => Flow::Next(Box::new(Stage::TalkWalk(Approach {
            second: approach.second,
            attempt: approach.attempt,
            retargets: approach.retargets + 1,
            tried_stands: approach.tried_stands,
            stand,
            walk,
        }))),
        Err(true) => start_dialogue_at(facts, approach, stand, host, logs),
        Err(false) => fail_approach_walk(facts, approach, stand, host, logs),
    }
}

fn fail_approach_walk(
    facts: &BoatFacts,
    approach: &Approach,
    stand: WorldTile,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let detail = "the host walk did not reach the selected stand";
    log_approach_failure(logs, approach.attempt, ApproachFailure::Walk, stand, detail);
    let mut tried = approach.tried_stands;
    tried.insert(stand);
    if let Some(current) = here() {
        tried.insert(current);
    }
    if approach.attempt >= TALK_ATTEMPTS {
        log_terminal_failure(logs, approach.attempt, detail);
        return Flow::Return(Some(false));
    }
    advance(Recover::talk(
        facts,
        approach.second,
        approach.attempt + 1,
        tried,
        host,
        logs,
    ))
}

fn fail_approach_moved(
    facts: &BoatFacts,
    approach: &Approach,
    detail: &str,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    log_approach_failure(
        logs,
        approach.attempt,
        ApproachFailure::Walk,
        approach.stand,
        detail,
    );
    if approach.attempt >= TALK_ATTEMPTS {
        log_terminal_failure(logs, approach.attempt, detail);
        return Flow::Return(Some(false));
    }
    advance(Recover::talk(
        facts,
        approach.second,
        approach.attempt + 1,
        approach.tried_stands,
        host,
        logs,
    ))
}

fn restage_missing_luthas(
    facts: &BoatFacts,
    approach: &Approach,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let detail = "the approach walk ended without Luthas in view";
    log_staging_failure(logs, approach.attempt, facts.luthas_anchor, detail);
    if approach.attempt >= TALK_ATTEMPTS {
        log_terminal_failure(logs, approach.attempt, detail);
        return Flow::Return(Some(false));
    }
    if host.arrived(facts.luthas_anchor, 2) {
        return Flow::Next(Box::new(Stage::WaitLuthas(Waiting {
            second: approach.second,
            attempt: approach.attempt,
            tried_stands: approach.tried_stands,
        })));
    }
    advance(Recover::locate_luthas(
        facts,
        approach.second,
        approach.attempt + 1,
        approach.tried_stands,
        host,
        logs,
    ))
}

fn step_dialogue(
    facts: &Rc<BoatFacts>,
    dialogue: &mut Dialogue,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let log_start = logs.len();
    match dialogue.talk.step(facts, host, logs) {
        TalkProgress::Pending => Flow::Return(None),
        TalkProgress::Failed(cause) => failed_talk(facts, dialogue, cause, log_start, host, logs),
        TalkProgress::Done(false) => unfinished_talk(dialogue, log_start, logs),
        TalkProgress::Done(true) => finish_talk(facts, dialogue.second, host, logs),
    }
}

/// A dialogue step that failed: log the cause and retry from another stand.
fn failed_talk(
    facts: &BoatFacts,
    dialogue: &Dialogue,
    cause: ApproachFailure,
    log_start: usize,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let fallback = cause.fallback();
    let detail = logs
        .iter()
        .skip(log_start)
        .last()
        .cloned()
        .unwrap_or_else(|| fallback.to_string());
    let failed_stand = here().unwrap_or(dialogue.stand);
    log_approach_failure(logs, dialogue.attempt, cause, failed_stand, &detail);
    let mut tried = dialogue.tried_stands;
    tried.insert(failed_stand);
    if dialogue.attempt >= TALK_ATTEMPTS {
        log_terminal_failure(logs, dialogue.attempt, &detail);
        return Flow::Return(Some(false));
    }
    advance(Recover::talk(
        facts,
        dialogue.second,
        dialogue.attempt + 1,
        tried,
        host,
        logs,
    ))
}

/// A dialogue that completed without the expected result: the recovery ends.
fn unfinished_talk(dialogue: &Dialogue, log_start: usize, logs: &mut VecDeque<String>) -> Flow {
    let detail = logs
        .iter()
        .skip(log_start)
        .last()
        .cloned()
        .unwrap_or_else(|| "the dialogue did not complete".to_string());
    let failed_stand = here().unwrap_or(dialogue.stand);
    log_approach_failure(
        logs,
        dialogue.attempt,
        ApproachFailure::Dialogue,
        failed_stand,
        &detail,
    );
    log_terminal_failure(logs, dialogue.attempt, &detail);
    Flow::Return(Some(false))
}

/// A completed dialogue: the fare is held, or the crate fill starts.
fn finish_talk(
    facts: &Rc<BoatFacts>,
    second: bool,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let coins = held(facts.coins);
    if second || coins >= facts.coin_payout {
        return Flow::Return(Some(coins >= facts.coin_payout));
    }
    if interrupted(host) {
        return Flow::Return(Some(false));
    }
    match Fill::start(facts.clone(), host, logs) {
        Ok(fill) => Flow::Next(Box::new(Stage::Fill(fill))),
        Err(_) => Flow::Return(Some(false)),
    }
}

fn step_fill(
    facts: &BoatFacts,
    fill: &mut Fill,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Flow {
    let Some(filled) = fill.step(host, logs) else {
        return Flow::Return(None);
    };
    if !filled {
        return Flow::Return(Some(false));
    }
    advance(Recover::talk(
        facts,
        true,
        1,
        TriedStands::default(),
        host,
        logs,
    ))
}
