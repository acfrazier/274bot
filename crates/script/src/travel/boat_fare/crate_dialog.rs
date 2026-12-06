//! Banana-crate messages, chat marks, and the Luthas dialogue state machines.

use super::*;
use crate::hunt::scene::Scene;

/// Frozen `crate.ts` `CrateState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CrateState {
    pub(super) rum: bool,
    pub(super) bananas: i32,
}

/// Frozen `readCrateMessages` (`crate.ts:16–33`).
pub(super) fn read_crate_messages(text: &str, capacity: i32) -> Option<CrateState> {
    let text = text.to_lowercase();
    let rum = text.contains("there is some rum in here")
        || text.contains("there is also some rum stashed in here");
    if text.contains("the crate is completely empty") {
        return Some(CrateState {
            rum: false,
            bananas: 0,
        });
    }
    if text.contains("the crate is full of bananas") {
        return Some(CrateState {
            rum,
            bananas: capacity,
        });
    }
    // `/the crate has (\d+) bananas? inside/`
    let mut rest = text.as_str();
    while let Some(at) = rest.find("the crate has ") {
        let after = &rest[at + "the crate has ".len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            let tail = &after[digits..];
            if tail.starts_with(" bananas inside") || tail.starts_with(" banana inside") {
                if let Ok(bananas) = after[..digits].parse() {
                    return Some(CrateState { rum, bananas });
                }
            }
        }
        rest = after;
    }
    rum.then_some(CrateState { rum, bananas: 0 })
}

/// The game lines since `mark`, joined by `separator` (frozen
/// `said().join(' ')`).
pub(super) fn said_since(mark: i32, separator: &str) -> String {
    with_scene(|scene| join_said(scene, mark, separator))
}

fn join_said(scene: &dyn Scene, mark: i32, separator: &str) -> String {
    let mut said = String::new();
    let mut first = true;
    scene.since_login().for_each_chat_line(&mut |line| {
        if line.seq > mark {
            if !first {
                said.push_str(separator);
            }
            first = false;
            said.push_str(line.text);
        }
        ControlFlow::Continue(())
    });
    said
}

/// The highest posted chat-line sequence (frozen `GameMessages.mark()`).
pub(super) fn chat_mark() -> i32 {
    with_scene(latest_chat_mark)
}

fn latest_chat_mark(scene: &dyn Scene) -> i32 {
    let mut mark: Option<i32> = None;
    scene.since_login().for_each_chat_line(&mut |line| {
        mark = Some(match mark {
            Some(have) => have.max(line.seq),
            None => line.seq,
        });
        ControlFlow::Continue(())
    });
    mark.unwrap_or(0)
}

/// The posted chat modal id and Continue flag.
pub(super) fn chat_state() -> (i32, bool) {
    with_scene(|scene| {
        let session = scene.since_login();
        (
            session.chat_modal_id().unwrap_or(-1),
            session.chat_continue().unwrap_or(false),
        )
    })
}

/// Frozen `pickPreferred` (`script::task::dialog::pick_preferred`) over
/// the borrowed option page: the first fragment (in order) that some
/// option contains, case-insensitively; a matched empty option is no pick.
pub(super) fn pick_preferred(pages: &dyn Pages, prefer: &[String]) -> Option<usize> {
    prefer
        .iter()
        .find_map(|fragment| pick_fragment(pages, &fragment.to_lowercase()))
}

fn pick_fragment(pages: &dyn Pages, want: &str) -> Option<usize> {
    let mut index = 0usize;
    let mut found = None;
    pages.for_each_chat_option(&mut |option| {
        if option.to_lowercase().contains(want) {
            found = (!option.is_empty()).then_some(index);
            return ControlFlow::Break(());
        }
        index += 1;
        ControlFlow::Continue(())
    });
    found
}

fn option_pick(scene: &dyn Scene, prefer: &[String]) -> Option<Result<usize, String>> {
    let session = scene.since_login();
    let mut posted = false;
    session.for_each_chat_option(&mut |_| {
        posted = true;
        ControlFlow::Break(())
    });
    if !posted {
        return None;
    }
    Some(pick_preferred(session, prefer).ok_or_else(|| session.chat_options().join(" | ")))
}

/// A resilient leg of the recovery: its own walks never recover again.
pub(super) fn leg(dest: WorldTile, radius: i32, host: &mut dyn Host) -> Result<Resilient, bool> {
    Resilient::new(dest, radius, LEG_MS, Some(LEG_ATTEMPTS), false)
        .without_boat_fare()
        .start(host)
}

/// Step a resilient leg, moving its log lines to `logs`.
pub(super) fn step_leg(
    walk: &mut Resilient,
    host: &mut dyn Host,
    logs: &mut VecDeque<String>,
) -> Option<bool> {
    let done = walk.step(host);
    while let Some(line) = walk.pop_log() {
        logs.push_back(line);
    }
    done
}

/// Page phases shared by [`DialogPages`].
pub(super) enum PagePhase {
    Head,
    /// Frozen `ChatDialog.continue` / `chooseOption` ack wait, then the
    /// frozen `delayTicks(then)`.
    Ack {
        before: i32,
        then: u32,
    },
    Ticks(u32),
}

/// Frozen `talkChoosingBy(npc, [], prefer)`'s page loop (`strict`) or
/// `driveChoice(prefer)` (`prompts.ts:40–64`).
pub(super) struct DialogPages {
    pub(super) strict: bool,
    pub(super) prefer: Vec<String>,
    pub(super) pages: u32,
    pub(super) phase: PagePhase,
}

impl DialogPages {
    pub(super) fn new(strict: bool, prefer: &[String]) -> Self {
        Self {
            strict,
            prefer: prefer.to_vec(),
            pages: 0,
            phase: PagePhase::Head,
        }
    }

    pub(super) fn step(
        &mut self,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        loop {
            match std::mem::replace(&mut self.phase, PagePhase::Head) {
                PagePhase::Ack { before, then } => {
                    let (modal, cont) = chat_state();
                    self.phase = if modal != before || cont || host.clock().bound_reached() {
                        host.clock().deadline = None;
                        PagePhase::Ticks(then)
                    } else {
                        PagePhase::Ack { before, then }
                    };
                    return None;
                }
                PagePhase::Ticks(left) if left > 1 => {
                    self.phase = PagePhase::Ticks(left - 1);
                    return None;
                }
                PagePhase::Ticks(_) => {}
                PagePhase::Head => return self.head(host, logs),
            }
        }
    }

    pub(super) fn head(
        &mut self,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        let (modal, cont) = chat_state();
        let limit = if self.strict {
            TALK_PAGES
        } else {
            CHOICE_PAGES
        };
        if self.pages >= limit {
            return Some(modal == -1);
        }
        self.pages += 1;
        if self.strict && interrupted(host) {
            return Some(false);
        }
        if cont {
            host.emit(InteractReq::ContinueDialog { component_id: None });
            host.clock().arm(PAGE_ACK_MS);
            self.phase = PagePhase::Ack {
                before: modal,
                then: 1,
            };
            return None;
        }
        let pick = with_scene(|scene| option_pick(scene, &self.prefer));
        match pick {
            Some(Ok(index)) => {
                host.emit(InteractReq::Answer {
                    option: i32::try_from(index + 1).unwrap_or(i32::MAX),
                });
                host.clock().arm(PAGE_ACK_MS);
                self.phase = PagePhase::Ack {
                    before: modal,
                    then: 2,
                };
                None
            }
            Some(Err(options)) => {
                logs.push_back(if self.strict {
                    format!("no rule or preference matched [{options}] after \"\"")
                } else {
                    format!("no preferred option in [{options}]")
                });
                Some(false)
            }
            None if modal == -1 => Some(true),
            None => {
                self.phase = PagePhase::Ticks(1);
                None
            }
        }
    }
}

/// Frozen strict Luthas dialogue using selected NPC identity and choices.
pub(super) enum Talk {
    Open(Box<dyn NpcLeg>),
    Drive(DialogPages),
}

impl Talk {
    /// Frozen `openDialogue`'s synchronous head (`primitives.ts:228–237`).
    pub(super) fn start(
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Result<Self, bool> {
        let (modal, cont) = chat_state();
        if modal != -1 || cont {
            return Ok(Self::Drive(DialogPages::new(true, &facts.preferences)));
        }
        if host.talk_target(&facts.luthas_name).is_none() {
            logs.push_back(format!("no '{}' nearby to talk to", facts.luthas_name));
            return Err(false);
        }
        Ok(Self::Open(host.open_dialogue(&facts.luthas_name)))
    }

    pub(super) fn step(
        &mut self,
        facts: &BoatFacts,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> TalkProgress {
        match self {
            Self::Open(reach) => {
                let status = host.step_npc_leg(&mut **reach);
                while let Some(line) = reach.pop_log() {
                    logs.push_back(line);
                }
                match status {
                    None => TalkProgress::Pending,
                    Some("done") => {
                        *self = Self::Drive(DialogPages::new(true, &facts.preferences));
                        self.step(facts, host, logs)
                    }
                    Some("unreachable") => TalkProgress::Failed(ApproachFailure::Reach),
                    Some("retry") => {
                        logs.push_back(format!("'{}' never opened a dialogue", facts.luthas_name));
                        TalkProgress::Failed(ApproachFailure::DialogueTimeout)
                    }
                    Some(_) => {
                        logs.push_back(format!("'{}' never opened a dialogue", facts.luthas_name));
                        TalkProgress::Done(false)
                    }
                }
            }
            Self::Drive(pages) => pages
                .step(host, logs)
                .map_or(TalkProgress::Pending, TalkProgress::Done),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum ApproachFailure {
    Walk,
    Reach,
    DialogueTimeout,
    Dialogue,
}

impl ApproachFailure {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Walk => "walk",
            Self::Reach => "reach",
            Self::DialogueTimeout => "dialogue-timeout",
            Self::Dialogue => "dialogue",
        }
    }

    pub(super) const fn fallback(self) -> &'static str {
        match self {
            Self::Walk => "the host walk did not reach the selected stand",
            Self::Reach => "the server reported that Luthas was unreachable",
            Self::DialogueTimeout => "Luthas did not open a dialogue",
            Self::Dialogue => "the dialogue did not complete",
        }
    }
}

pub(super) enum TalkProgress {
    Pending,
    Failed(ApproachFailure),
    Done(bool),
}
