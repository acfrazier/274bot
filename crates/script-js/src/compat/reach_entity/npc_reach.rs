use super::*;

/// What one [`NpcReach`] phase leaves: loop again, or answer `step`.
enum Flow {
    Again,
    Return(Option<&'static str>),
}

/// What an [`NpcReach`] waits for after its Talk click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TalkExpect {
    /// Frozen `ChatDialog.isOpen() || ChatDialog.canContinue()`
    /// (`primitives.ts:228`, `Reach.ts:295`).
    DialogReady,
    /// A dialogue the click produced: ready, and the chat modal differs from
    /// the one posted at the click, or opened from none, or Continue
    /// appeared. Armed at every click (reach-npc-dialog's `fresh_ready`).
    FreshDialog,
}

/// Frozen `reachThroughDoors` parameters (`Reach.ts:156–166`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct NpcReachOpts {
    pub(crate) expect: TalkExpect,
    pub(crate) expect_ms: u64,
    /// Frozen `retryAfterTimeout`: `Reach.entityOp` passes false,
    /// `Reach.npcDialog` true.
    pub(crate) retry_after_timeout: bool,
    /// Frozen `probeUnreachable` (`openWhenUnreachable`).
    pub(crate) probe_unreachable: bool,
    /// Frozen `Reach.entityOp`'s attempt answers dispatched without a click
    /// when `expect()` already holds (`Reach.ts:218–220`); `npcDialog`'s
    /// attempt always clicks (`Reach.ts:289–292`).
    pub(crate) skip_click_when_expected: bool,
}

enum NpcReachPhase {
    Top,
    Watch,
    Clearing(Clear),
    /// Frozen `delayTicks(1)` before the next round (`retryAfterTimeout`).
    NextRound,
    /// Frozen `delayTicks(1)` after an undispatched attempt, then `retry`.
    RetryTick,
}

/// One NPC's Talk op through frozen `reachThroughDoors` (`Reach.ts:156–211`):
/// up to [`DOOR_ATTEMPTS`] rounds of the optional scene probe (a target
/// within [`PROBE_RADIUS`] the scene cannot reach clears a blocking door
/// first), the click on the nearest `npc` row with a talk op, the expect /
/// "I can't reach that" wait, and the door clear after a can't-reach.
/// Embeddable: `step` once per tick until it answers `done`, `retry` or
/// `unreachable`; log lines queue for [`NpcReach::pop_log`].
pub(crate) struct NpcReach {
    npc: String,
    opts: NpcReachOpts,
    phase: NpcReachPhase,
    round: u32,
    mark: i32,
    armed_modal: i32,
    armed_continue: bool,
    logs: VecDeque<String>,
}

/// A posted NPC's network footprint: its south-west tile and size.
#[derive(Clone, Copy)]
pub(crate) struct Footprint {
    pub(crate) tile: Tile,
    pub(crate) size: i32,
}

impl Footprint {
    /// The NPC's rectangle for the reach rules.
    pub(crate) fn target(self) -> Target<'static> {
        Target::npc_at(self.tile.world(), self.size)
    }
}

/// The nearest posted talkable NPC, selected by its nearest network-footprint tile.
pub(crate) struct TalkRow {
    name: String,
    action: String,
    index: i32,
    at: Footprint,
}

impl TalkRow {
    /// The NPC's rectangle at the footprint tile nearest the current local
    /// server tile, for the reach rules.
    pub(crate) fn target(&self) -> Target<'static> {
        let tile = here()
            .and_then(|here| footprint_tile(here, self.at.tile, self.at.size))
            .unwrap_or(self.at.tile);
        Target::npc_at(tile.world(), self.at.size)
    }
}

/// The posted NPC named `npc` (trimmed, ASCII case-insensitive) whose network
/// footprint is nearest the local server tile, among the rows `pick` accepts.
pub(crate) fn nearest_named<T>(
    npc: &str,
    pick: impl Fn(&observed::EntityRow) -> Option<T>,
) -> Option<(Footprint, T)> {
    let want = npc.trim();
    if want.is_empty() {
        return None;
    }
    observed::with(|scene| {
        let session = scene.since_login();
        let here = Tile::from(session.here()?);
        session
            .npcs()?
            .iter()
            .filter(|row| {
                row.name
                    .as_deref()
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(want))
            })
            .filter_map(|row| {
                let tile = Tile::from(row.network_tile()?);
                let distance = footprint_distance(here, tile, row.size)?;
                let picked = pick(row)?;
                Some((
                    distance,
                    Footprint {
                        tile,
                        size: row.size,
                    },
                    picked,
                ))
            })
            .min_by_key(|(distance, _, _)| *distance)
            .map(|(_, at, picked)| (at, picked))
    })
}

/// Select a talkable NPC by the distance from the local server tile to its footprint.
pub(crate) fn talk_row(npc: &str) -> Option<TalkRow> {
    nearest_named(npc, |row| {
        let action = crate::task::dialog::talk_op(&row.actions)?;
        Some((
            row.name.as_deref().unwrap_or_default().to_string(),
            action.to_string(),
            row.index,
        ))
    })
    .map(|(at, (name, action, index))| TalkRow {
        name,
        action,
        index,
        at,
    })
}

/// Whether a posted `npc` row has a talk op (frozen `openDialogue`'s `find()`).
pub(crate) fn npc_talkable(npc: &str) -> bool {
    talk_row(npc).is_some()
}

/// The posted chat modal id and Continue flag.
fn chat_state() -> (i32, bool) {
    observed::with(|scene| {
        let session = scene.since_login();
        (
            session.chat_modal_id().unwrap_or(-1),
            session.chat_continue().unwrap_or(false),
        )
    })
}

impl NpcReach {
    pub(crate) fn new(npc: &str, opts: NpcReachOpts) -> Self {
        Self {
            npc: npc.to_string(),
            opts,
            phase: NpcReachPhase::Top,
            round: 0,
            mark: 0,
            armed_modal: -1,
            armed_continue: false,
            logs: VecDeque::new(),
        }
    }

    pub(crate) fn pop_log(&mut self) -> Option<String> {
        self.logs.pop_front()
    }

    /// The host walk a door clear of this reach has armed, as the op that
    /// stops it ([`Resilient::release`]).
    pub(crate) fn release(&self) -> Option<InteractReq> {
        match &self.phase {
            NpcReachPhase::Clearing(clear) => clear.release(),
            _ => None,
        }
    }

    fn expect(&self) -> bool {
        let (modal, cont) = chat_state();
        let ready = modal != -1 || cont;
        match self.opts.expect {
            TalkExpect::DialogReady => ready,
            TalkExpect::FreshDialog => {
                ready
                    && (modal != self.armed_modal
                        || (modal != -1 && self.armed_modal == -1)
                        || (cont && !self.armed_continue))
            }
        }
    }

    /// `Some(status)` once done: `done`, `retry` or `unreachable`.
    pub(crate) fn step(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        loop {
            let phase = std::mem::replace(&mut self.phase, NpcReachPhase::Top);
            match self.advance(phase, cx) {
                Flow::Again => {}
                Flow::Return(answer) => return answer,
            }
        }
    }

    fn advance(&mut self, phase: NpcReachPhase, cx: &mut Cx<'_>) -> Flow {
        match phase {
            NpcReachPhase::Top => self.top(cx),
            NpcReachPhase::Clearing(clear) => self.clearing(clear, cx),
            NpcReachPhase::Watch => self.watch(cx),
            NpcReachPhase::NextRound => {
                self.round += 1;
                Flow::Again
            }
            NpcReachPhase::RetryTick => Flow::Return(Some("retry")),
        }
    }

    fn top(&mut self, cx: &mut Cx<'_>) -> Flow {
        if self.round >= DOOR_ATTEMPTS {
            return Flow::Return(Some("retry"));
        }
        if let Some(blocked) = self.probed() {
            self.phase = NpcReachPhase::Clearing(Clear::new(blocked, false));
            return Flow::Again;
        }
        Flow::Return(self.attempt(cx))
    }

    /// The footprint tile to clear when the scene probe finds this NPC cut off.
    fn probed(&self) -> Option<Tile> {
        if !self.opts.probe_unreachable || self.expect() {
            return None;
        }
        let Footprint { tile, size } = talk_row(&self.npc)?.at;
        probe_blocked(tile, size)
    }

    fn clearing(&mut self, mut clear: Clear, cx: &mut Cx<'_>) -> Flow {
        match clear.advance(cx, &mut self.logs, &self.npc) {
            Cleared::Walking => {
                self.phase = NpcReachPhase::Clearing(clear);
                Flow::Return(None)
            }
            Cleared::Through => {
                self.round += 1;
                Flow::Again
            }
            Cleared::Unreachable => Flow::Return(Some("unreachable")),
            Cleared::Skipped => Flow::Return(self.attempt(cx)),
        }
    }

    fn watch(&mut self, cx: &mut Cx<'_>) -> Flow {
        let cant_reach = saw_cant_reach(self.mark);
        if !(self.expect() || cant_reach || cx.clock().bound_reached()) {
            self.phase = NpcReachPhase::Watch;
            return Flow::Return(None);
        }
        if self.expect() {
            return Flow::Return(Some("done"));
        }
        if !cant_reach {
            return Flow::Return(self.after_round(true));
        }
        let Some(toward) = self.toward_footprint() else {
            self.logs.push_back(unreachable_line(&self.npc, None));
            return Flow::Return(Some("unreachable"));
        };
        self.phase = NpcReachPhase::Clearing(Clear::new(toward, true));
        Flow::Again
    }

    /// The footprint tile nearest this NPC, which a can't-reach clears toward.
    fn toward_footprint(&self) -> Option<Tile> {
        let Footprint { tile, size } = talk_row(&self.npc)?.at;
        footprint_tile(here()?, tile, size)
    }

    /// Frozen `mark` + `attempt()` + the dispatched wait's arm.
    fn attempt(&mut self, cx: &mut Cx<'_>) -> Option<&'static str> {
        self.mark = chat_mark();
        if self.opts.skip_click_when_expected && self.expect() {
            return Some("done");
        }
        let Some(row) = talk_row(&self.npc) else {
            return self.after_round(false);
        };
        (self.armed_modal, self.armed_continue) = chat_state();
        cx.emit(InteractReq::Npc {
            name: row.name,
            action: row.action,
            index: Some(row.index),
        });
        cx.clock().arm(self.opts.expect_ms);
        self.phase = NpcReachPhase::Watch;
        None
    }

    /// The end of a round that neither answered nor hit a can't-reach.
    fn after_round(&mut self, dispatched: bool) -> Option<&'static str> {
        if !self.opts.retry_after_timeout {
            if dispatched {
                return Some("retry");
            }
            self.phase = NpcReachPhase::RetryTick;
            return None;
        }
        self.phase = NpcReachPhase::NextRound;
        None
    }
}
