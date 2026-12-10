use super::*;

/// The live target of a transport hop: the edge's loc view (doors, ladders,
/// stairs, agility shortcuts, spirit trees) or, for the shared NPC-backed
/// Boat/Npc/Glider path, the edge's NPC view.
pub(crate) enum TransportTarget<'s> {
    Loc(&'s LocView),
    Npc(&'s NpcView),
}

impl<'s> TransportTarget<'s> {
    pub(crate) fn footprint(&self) -> Option<(WorldTile, i32, i32)> {
        match self {
            Self::Loc(loc) => Some((
                loc.tile,
                loc.footprint_width.max(1),
                loc.footprint_length.max(1),
            )),
            Self::Npc(_) => None,
        }
    }

    pub(crate) fn name(&self) -> Option<&'s str> {
        match self {
            Self::Loc(loc) => loc.name.as_deref(),
            Self::Npc(_) => None,
        }
    }
}

/// The active leg's bounded crossing-dialogue progress.
#[derive(Debug, Default)]
pub(crate) struct DialogueRun {
    pub(crate) finished: bool,
    pub(crate) clicks: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChatModalKey {
    pub(crate) root: i32,
    pub(crate) continue_component_id: i32,
    pub(crate) fingerprint: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GateRefusalWatch {
    pub(crate) crossing: api::prereq_steps::CrossingId,
    pub(crate) acknowledged_page: ChatModalKey,
    pub(crate) matched: Option<RefusalMatch>,
    pub(crate) wait_since: u32,
    pub(crate) wait_ticks: TickCount,
    pub(crate) logged_page: Option<ChatModalKey>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GatePassWatch {
    pub(crate) crossing: api::prereq_steps::CrossingId,
    pub(crate) since: u32,
    pub(crate) ticks: TickCount,
    pub(crate) bound: u32,
}

/// Observed game ticks, one per `PLAYER_INFO` packet. The snapshot clock
/// (`snapshot.tick()`) advances by the number of packets one rebuild
/// observed, so a follower that polls less often than the game ticks still
/// counts every tick, and polls that read one snapshot again count none.
/// Transport clocks use it as the walk's stall idle count does
/// ([`WALK_STALL_RECOVER_IDLE_TICKS`]): a burst of polls inside one game
/// tick cannot lapse a hop budget.
#[derive(Clone, Copy, Debug, Default)]
pub struct TickCount {
    count: u32,
    last: Option<u32>,
}

impl TickCount {
    /// A count that starts after `tick`, the tick an interaction was sent on.
    pub fn sent_at(tick: u32) -> Self {
        clock_started();
        Self {
            count: 0,
            last: Some(tick),
        }
    }

    /// Credit the packets observed since the last read and return the
    /// ticks counted so far. The first read credits one tick, as does a
    /// tick that moved backwards (a replaced snapshot), so the count
    /// always advances.
    pub fn observe(&mut self, tick: u32) -> u32 {
        let credit = self.last.map_or(1, |last| Self::credit_since(last, tick));
        self.last = Some(tick);
        self.count = self.count.saturating_add(credit);
        self.count
    }

    pub fn get(self) -> u32 {
        self.count
    }

    /// Observed ticks since `last`. Repeated reads credit none. A replaced
    /// snapshot that moves backwards credits one, as [`Self::observe`] does.
    pub fn credit_since(last: u32, tick: u32) -> u32 {
        let ahead = tick.wrapping_sub(last);
        if ahead < (1u32 << 31) {
            ahead
        } else {
            1
        }
    }
}

/// A content line that refuses a crossing because another player holds the
/// obstacle, and how long the content keeps it held.
pub(crate) struct OccupiedMessage {
    pub(crate) text: &'static str,
    /// Observed ticks after the refusal by which the hold has lapsed, so
    /// an interaction sent then reaches a free obstacle.
    pub(crate) hold: u32,
    /// The line is a `~mesbox` page (chat modal text), not a chat line.
    pub(crate) boxed: bool,
}

/// The "in use" refusals on the transports the router takes (`AgilityShortcut`
/// edges in the reference pack: loc 2303 and locs 2322 to 2324). Both
/// scripts refuse while a shared varp is `>= map_clock`, so an obstacle
/// refusing at tick `T` was reserved at some tick `t0 <= T` to a value
/// `<= t0 + span`, and a crossing processed from tick `T + span + 1` is accepted.
pub(crate) const OCCUPIED_MESSAGES: [OccupiedMessage; 2] = [
    OccupiedMessage {
        text: "The ledge is being used",
        hold: 9,
        boxed: false,
    },
    OccupiedMessage {
        text: "The rope swing is being used",
        hold: 5,
        boxed: true,
    },
];

/// The latest refusal an agility crossing met, kept small: the busy
/// text is an index into [`OCCUPIED_MESSAGES`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum LastRefusal {
    Busy(u8),
    NotStarted,
}

/// Recovery state for an agility crossing that did not land: the server
/// refused it because another player holds the obstacle (see
/// [`FollowRun::recover_occupied`]), or its failure arm left the player off
/// the landing (see [`FollowRun::relocated_by_failed_crossing`]).
#[derive(Debug, Default)]
pub(crate) struct OccupiedRetry {
    /// The hop clock's reading when the latest send, or the landing delay,
    /// began. The clock itself runs from the hop's first send and is never
    /// restarted by a retry, so refused attempts, holds, the accepted
    /// attempt and the landing delay all draw on one hop budget and the
    /// retries are finite.
    pub(crate) mark: u32,
    /// The tick from which the interaction may be sent again, while a hold
    /// is being waited out.
    pub(crate) resume_tick: Option<u32>,
    /// The latest refusal, reported by the terminal outcome.
    pub(crate) last: Option<LastRefusal>,
    /// The tile a displaced player stands on and the hop clock's reading
    /// when it was first seen there.
    pub(crate) still: Option<(WorldTile, u32)>,
}

impl OccupiedRetry {
    /// The latest refusal as the terminal outcome reports it.
    pub(crate) fn last_refusal(&self) -> Option<TransportRefusal> {
        match self.last? {
            LastRefusal::NotStarted => Some(TransportRefusal::NotStarted),
            LastRefusal::Busy(index) => OCCUPIED_MESSAGES
                .get(usize::from(index))
                .map(|message| TransportRefusal::Busy(message.text)),
        }
    }
}

/// The first closed window after an unanswered Open; it doubles with each
/// further unanswered Open, capped at `MIN << MAX_SHIFT` (32 ticks).
pub(crate) const DOOR_REOPEN_MIN_CLOSED_TICKS: u32 = 2;
pub(crate) const DOOR_REOPEN_MAX_SHIFT: u32 = 4;

/// Re-Open pacing for door recovery. A leaf seen open since the last Open
/// was really toggled, so a closer is racing us: re-Open on the next closed
/// read. A leaf that never opened (a locked, held-item or requirement
/// refusal, or an Open still queued behind a walk) is re-Opened only after
/// it has read closed for a window that doubles per unanswered Open. With
/// the default 60-tick budget, a door that never opens gets Opens at ticks
/// 0, 2, 6, 14 and 30, not one per tick.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DoorRetry {
    /// The tick of the latest Open sent on this hop.
    sent: Option<u32>,
    /// The leaf has read open since `sent`.
    seen_open: bool,
    /// Consecutive earlier Opens that the leaf never answered by opening.
    unanswered: u32,
}

impl DoorRetry {
    /// Pacing for a hop whose arm sent the door's Open on `sent`, if any.
    pub(crate) fn opened_at(sent: Option<u32>) -> Self {
        Self {
            sent,
            ..Self::default()
        }
    }

    /// Record an Open sent on `tick`.
    pub(crate) fn sent(&mut self, tick: u32) {
        self.unanswered = if self.sent.is_some() && !self.seen_open {
            self.unanswered.saturating_add(1)
        } else {
            0
        };
        self.sent = Some(tick);
        self.seen_open = false;
    }

    /// Record this poll's read of the leaf.
    pub(crate) fn observe(&mut self, open: bool) {
        self.seen_open |= open;
    }

    /// Whether a closed leaf may be re-Opened on `tick`.
    pub(crate) fn may_reopen(&self, tick: u32) -> bool {
        match self.sent {
            None => true,
            Some(_) if self.seen_open => true,
            Some(sent) => {
                let window =
                    DOOR_REOPEN_MIN_CLOSED_TICKS << self.unanswered.min(DOOR_REOPEN_MAX_SHIFT);
                tick.saturating_sub(sent) >= window
            }
        }
    }
}

/// Structured log fields emitted while waiting on a prerequisite transport hop.
pub(crate) struct PrereqHopWaitLog {
    pub(crate) wait: &'static str,
    pub(crate) crossing: api::prereq_steps::CrossingId,
    pub(crate) since: u32,
    pub(crate) at: u32,
    pub(crate) count: u32,
    pub(crate) bound: u32,
    pub(crate) end: &'static str,
    pub(crate) hop_budget: u32,
}

impl PrereqHopWaitLog {
    pub(crate) fn emit(self) {
        api::host_log!(
            Category::NavEvent,
            Level::Info,
            "prereq hop-wait={} crossing={:?} since={} at={} count={} bound={} end={} hop_budget={}",
            self.wait,
            self.crossing,
            self.since,
            self.at,
            self.count,
            self.bound,
            self.end,
            self.hop_budget
        );
    }
}
