use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hop {
    stand: Tile,
    loc_name: String,
    op: String,
    arrive: Tile,
    #[serde(default)]
    open: Option<String>,
    #[serde(default)]
    walk: Option<Tile>,
}

#[derive(Deserialize)]
pub(crate) struct WalkHopsArgs {
    dest: Tile,
    #[serde(default)]
    radius: i32,
    #[serde(default)]
    hops: Vec<Hop>,
}

enum HopPhase {
    Start,
    HopWalk {
        hop: usize,
        walk: Resilient,
    },
    Opened {
        hop: usize,
        ticks: u32,
        retried: bool,
    },
    Climb {
        hop: usize,
    },
    FinalWalk {
        walk: Resilient,
    },
}

/// One frozen quest `walkWithHops(dest, radius, hops, log)`.
pub(crate) struct WalkHops {
    dest: Tile,
    radius: i32,
    hops: Vec<Hop>,
    phase: HopPhase,
    logger: Logger,
    result: Option<bool>,
    /// This tick's advance already ended waiting (a log was written after).
    waiting: bool,
    pumped: bool,
}

impl Family for WalkHops {
    const NAME: &'static str = "walk-hops";
    const CALLBACKS: &'static [&'static str] = &["log", "sustain"];
    /// Frozen `log(...)` is not awaited; `await Sustain.run()` is.
    const SYNC_HOOKS: &'static [usize] = &[LOG_HOP];
    /// The first walk or ladder click goes out in the caller's turn.
    const KICK_ON_START: bool = true;
    type Args = WalkHopsArgs;
    type Output = bool;

    fn begin(args: WalkHopsArgs, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            dest: args.dest,
            radius: args.radius,
            hops: args.hops,
            phase: HopPhase::Start,
            logger: Logger::default(),
            result: None,
            waiting: false,
            pumped: false,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        if let Some(Reply::Threw(thrown)) = cx.reply() {
            return Step::Fail(thrown);
        }
        loop {
            if let Some(step) = self.pending(cx) {
                return step;
            }
            match self.advance(cx) {
                Some(result) => self.result = Some(result),
                None if self.logger.lines.is_empty() => {
                    self.pumped = false;
                    return Step::Wait;
                }
                None => self.waiting = true,
            }
        }
    }
}

const LOG_HOP: usize = 0;
const SUSTAIN_HOP: usize = 1;

impl WalkHops {
    /// The next call or outcome that comes before advancing, if any.
    fn pending(&mut self, cx: &mut Cx<'_>) -> Option<Step<bool>> {
        while let Some(line) = self.logger.lines.pop_front() {
            if cx.has(LOG_HOP) {
                return Some(Step::Call(Call {
                    hook: LOG_HOP,
                    args: vec![json!(line)],
                }));
            }
        }
        if let Some(result) = self.result {
            return Some(Step::Done(result));
        }
        if std::mem::take(&mut self.waiting) {
            self.pumped = false;
            return Some(Step::Wait);
        }
        if !self.pumped && cx.has(SUSTAIN_HOP) {
            self.pumped = true;
            return Some(Step::Call(Call {
                hook: SUSTAIN_HOP,
                args: Vec::new(),
            }));
        }
        None
    }

    /// `Some(result)` once the walk ended; `None` waits (or writes a log).
    fn advance(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        match std::mem::replace(&mut self.phase, HopPhase::Start) {
            HopPhase::Start => match here() {
                Some(here) => self.cross(here, cx),
                None => Some(false),
            },
            HopPhase::HopWalk { hop, walk } => self.hop_walk(hop, walk, cx),
            HopPhase::Opened {
                hop,
                ticks,
                retried,
            } => self.opened(hop, ticks, retried, cx),
            HopPhase::Climb { hop } => self.climbing(hop, cx),
            HopPhase::FinalWalk { walk } => self.final_walk(walk, cx),
        }
    }

    fn take_walk_logs(&mut self, walk: &mut Resilient) {
        while let Some(line) = walk.pop_log() {
            self.logger.lines.push_back(line);
        }
    }

    fn hop_walk(&mut self, hop: usize, mut walk: Resilient, cx: &mut Cx<'_>) -> Option<bool> {
        let out = walk.step(cx);
        self.take_walk_logs(&mut walk);
        match out {
            None => {
                self.phase = HopPhase::HopWalk { hop, walk };
                None
            }
            Some(false) => Some(false),
            Some(true) => self.ladder(hop, cx),
        }
    }

    fn opened(&mut self, hop: usize, ticks: u32, retried: bool, cx: &mut Cx<'_>) -> Option<bool> {
        if ticks > 1 {
            self.phase = HopPhase::Opened {
                hop,
                ticks: ticks - 1,
                retried,
            };
            return None;
        }
        if let Some(ladder) = self.find(hop, &self.hops[hop].op) {
            return self.climb(hop, &ladder, cx);
        }
        if !retried {
            self.phase = HopPhase::Opened {
                hop,
                ticks: 2,
                retried: true,
            };
            return None;
        }
        self.no_ladder(hop)
    }

    fn climbing(&mut self, hop: usize, cx: &mut Cx<'_>) -> Option<bool> {
        let arrive = self.hops[hop].arrive;
        let arrived = here().filter(|t| t.level == arrive.level && arrive.distance_to(*t) <= 5);
        if arrived.is_some() {
            // `return Game.tile()`, then the final leg.
            return self.finish(cx);
        }
        if cx.clock().bound_reached() {
            return Some(false);
        }
        self.phase = HopPhase::Climb { hop };
        None
    }

    fn final_walk(&mut self, mut walk: Resilient, cx: &mut Cx<'_>) -> Option<bool> {
        let out = walk.step(cx);
        self.take_walk_logs(&mut walk);
        match out {
            None => {
                self.phase = HopPhase::FinalWalk { walk };
                None
            }
            done => done,
        }
    }

    /// Frozen `crossHops`.
    fn cross(&mut self, here: Tile, cx: &mut Cx<'_>) -> Option<bool> {
        if here.underground() == self.dest.underground() {
            return self.finish(cx);
        }
        let hop = self
            .hops
            .iter()
            .enumerate()
            .filter(|(_, hop)| hop.stand.underground() == here.underground())
            .min_by_key(|(_, hop)| hop.stand.distance_to(here))
            .map(|(i, _)| i);
        let Some(hop) = hop else {
            self.logger.lines.push_back(format!(
                "no hop from ({},{}) toward z {} — trying the baked graph",
                here.x, here.z, self.dest.z
            ));
            return self.finish(cx);
        };
        let stand = self.hops[hop].stand;
        if stand.distance_to(here) > 2 {
            let to = self.hops[hop].walk.unwrap_or(stand);
            match Resilient::new(to.world(), 2, WALK_MS, Some(HOP_ATTEMPTS), false).start(cx) {
                Ok(walk) => {
                    self.phase = HopPhase::HopWalk { hop, walk };
                    return None;
                }
                Err(false) => return Some(false),
                Err(true) => {}
            }
        }
        self.ladder(hop, cx)
    }

    /// `Locs.query().name(locName).action(op)` within 3 of the stand.
    fn find(&self, hop: usize, op: &str) -> Option<SceneRow> {
        let hop = &self.hops[hop];
        let name = hop.loc_name.trim().to_lowercase();
        nearest(|loc| {
            loc.name_or_empty().trim().to_lowercase() == name
                && offers(loc, op)
                && loc_tile(loc).distance_to(hop.stand) <= 3
        })
    }

    /// Frozen `hopLadder` up to its climb click.
    fn ladder(&mut self, hop: usize, cx: &mut Cx<'_>) -> Option<bool> {
        let op = self.hops[hop].op.clone();
        if let Some(ladder) = self.find(hop, &op) {
            return self.climb(hop, &ladder, cx);
        }
        if let Some(open) = self.hops[hop].open.clone() {
            if let Some(closed) = self.find(hop, &open) {
                if interact(&closed, &open, cx) {
                    self.phase = HopPhase::Opened {
                        hop,
                        ticks: 2,
                        retried: false,
                    };
                    return None;
                }
            }
        }
        self.no_ladder(hop)
    }

    fn no_ladder(&mut self, hop: usize) -> Option<bool> {
        let hop = &self.hops[hop];
        self.logger.lines.push_back(format!(
            "no '{}' offering '{}' near ({},{})",
            hop.loc_name, hop.op, hop.stand.x, hop.stand.z
        ));
        Some(false)
    }

    fn climb(&mut self, hop: usize, ladder: &SceneRow, cx: &mut Cx<'_>) -> Option<bool> {
        let op = self.hops[hop].op.clone();
        if !interact(ladder, &op, cx) {
            return Some(false);
        }
        cx.clock().arm(CLIMB_MS);
        self.phase = HopPhase::Climb { hop };
        None
    }

    /// The final leg uses the shared wall-aware resilient arrival rule.
    fn finish(&mut self, cx: &mut Cx<'_>) -> Option<bool> {
        match Resilient::new(
            self.dest.world(),
            self.radius,
            WALK_MS,
            Some(HOP_ATTEMPTS),
            false,
        )
        .start(cx)
        {
            Ok(walk) => {
                self.phase = HopPhase::FinalWalk { walk };
                None
            }
            Err(arrived) => Some(arrived),
        }
    }
}

/// Whether `loc` offers `op`, matched case-insensitively.
fn offers(loc: &SceneRow, op: &str) -> bool {
    ops(loc).any(|have| have.eq_ignore_ascii_case(op))
}
