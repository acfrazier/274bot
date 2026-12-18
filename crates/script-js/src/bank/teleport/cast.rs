//! The cast step: walk out of the deep wilderness, cast, and watch the landing.

use super::*;
use script::bank::ops::bank_near;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CastArgs {
    name: String,
    #[serde(default)]
    leave_deep_wilderness: bool,
}

/// `Game.teleport(name)`, which the surface runs for [`Cast`].
pub trait TeleportChild<H: Host> {
    /// Cast `name`: `Run` in flight, `Done` settled at once, `Refuse` not started.
    fn start(&mut self, host: &mut H, name: &str) -> Start<(), bool>;
    /// Step the cast in flight.
    fn step(&mut self, host: &mut H) -> Tick<bool, H::Thrown>;
}

/// One pass of [`Cast::step`]: `None` runs the phase machine again.
type Pass<H> = Result<Option<Tick<bool, <H as Host>::Thrown>>, <H as Host>::Halt>;

#[derive(Clone, Copy)]
enum CastPhase {
    /// `Traversal.walkResilient` to the exit row (`BankTeleport.ts:83-86`); `pumped` once this
    /// ladder pass ran `await Sustain.run()` (`Traversal.ts:130`).
    Exit { pumped: bool },
    /// `executeTeleportHop`: the first log and the cast.
    Hop,
    /// `Game.teleport` is in flight.
    Cast,
    /// `delayUntil(nearLanding, 8000)`: the first check is the next tick.
    Landing,
    /// `delayTicks(2)` from the tick the landing was seen.
    Settle { from: u64 },
}

/// `BankTeleport.cast(name, log, leaveDeepWilderness)` (`BankTeleport.ts:77-92`) with
/// `executeTeleportHop`'s spell branch (`teleportExecute.ts:57-75`).
pub struct Cast {
    /// The caller's `name`, as the final log prints it.
    name: String,
    entry: &'static SpellDefinition,
    to: WorldTile,
    phase: CastPhase,
}

impl Cast {
    /// `wilderness` is `wildernessLevelAt`; `no_content` is the refusal text when no content is
    /// selected.
    pub fn begin<H: Host, C: Children<H>>(
        args: CastArgs,
        host: &H,
        kids: &mut C,
        wilderness: &dyn Fn(WorldTile) -> i32,
        data: impl FnOnce() -> Option<Arc<SelectedGameData>>,
        no_content: &str,
    ) -> Start<Self, bool> {
        let pick = match with_spell(&args.name, data, |spell| spell.pick()) {
            Err(NoContent) => return Start::Refuse(no_content.into()),
            Ok(None) => return Start::Done(false),
            Ok(Some(pick)) => pick,
        };
        let tile = match Self::check_pick(host, &pick) {
            Ok(tile) => tile,
            Err(outcome) => return outcome,
        };
        let Some(phase) = Self::start_phase(args.leave_deep_wilderness, tile, kids, wilderness)
        else {
            return Start::Done(false);
        };
        Start::Run(Self {
            name: args.name,
            entry: pick.definition(),
            to: pick.to(),
            phase,
        })
    }

    /// The checks that end a cast before it starts: no tile, a closed gate, the
    /// landing already reached, or a pack the pick cannot afford.
    fn check_pick<H: Host>(host: &H, pick: &SpellPick) -> Result<WorldTile, Start<Self, bool>> {
        let tile = host.observe(SceneView::here).ok_or(Start::Done(false))?;
        let open = host
            .observe(|scene| {
                policy::unlocked(
                    scene.magic(),
                    pick.level(),
                    pick.quest(),
                    quest_complete(scene),
                )
            })
            .map_err(|MagicUnposted| Start::Refuse(MAGIC_UNPOSTED.into()))?;
        if !open {
            return Err(Start::Done(false));
        }
        let to = pick.to();
        let landed = tile.level == to.level && distance_to(tile, to) < NEAR_LANDING_TILES;
        if landed || host.observe(|scene| policy::short_of(scene.inv(), pick.needs())) {
            return Err(Start::Done(false));
        }
        Ok(tile)
    }

    /// The first phase of a cast from `tile`: hop from an allowed tile, or walk out
    /// of the deep wilderness when the caller asks to leave it.
    fn start_phase<H: Host, C: Children<H>>(
        leave_deep_wilderness: bool,
        tile: WorldTile,
        kids: &mut C,
        wilderness: &dyn Fn(WorldTile) -> i32,
    ) -> Option<CastPhase> {
        if allowed_from(wilderness, tile) {
            return Some(CastPhase::Hop);
        }
        if !(leave_deep_wilderness && tile.level == 0 && DEEP_WILDERNESS_Z.contains(&tile.z)) {
            return None;
        }
        kids.prepare_walk(ResilientWalk {
            to: WorldTile {
                x: tile.x,
                z: EXIT_Z,
                level: 0,
            },
            radius: EXIT_RADIUS,
            timeout_ms: EXIT_TIMEOUT_MS,
            attempts: Some(EXIT_ATTEMPTS),
            allow_teleports: false,
        });
        Some(CastPhase::Exit { pumped: false })
    }

    /// Whether the exit walk is in flight: the surface stops it when the run ends first.
    pub fn walking(&self) -> bool {
        matches!(self.phase, CastPhase::Exit { .. })
    }

    /// The failed hop: its log, then the cast's own (`BankTeleport.ts:90`); `landed` is false.
    fn missed<H: Host>(&self, outcome: &str, host: &mut H) -> Ticked<bool, H> {
        host.ask(
            LOG,
            &[json!(format!("{} teleport {outcome}", self.entry.name))],
        )?;
        host.ask(
            LOG,
            &[json!(format!(
                "{} teleport unavailable; walking to the bank",
                self.name
            ))],
        )?;
        Ok(Tick::Done(false))
    }

    /// `nearLanding` for a transport with a `toTile` (`teleportExecute.ts:29-40`): on the
    /// landing's level, within three tiles.
    fn near_landing<H: Host>(&self, host: &H) -> bool {
        bank_near(host.observe(SceneView::here), self.to, LAND_RADIUS)
    }

    pub fn step<H: Host, C: Children<H>, T: TeleportChild<H>>(
        &mut self,
        host: &mut H,
        kids: &mut C,
        teleport: &mut T,
        wilderness: &dyn Fn(WorldTile) -> i32,
    ) -> Ticked<bool, H> {
        if let Some(Err(thrown)) = host.reply() {
            return Ok(Tick::thrown(thrown));
        }
        loop {
            let pass = match self.phase {
                CastPhase::Exit { pumped } => self.on_exit(pumped, host, kids, wilderness),
                CastPhase::Hop => self.on_hop(host, teleport),
                CastPhase::Cast => self.on_cast(host, teleport),
                CastPhase::Landing => self.on_landing(host),
                CastPhase::Settle { from } => self.on_settle(from, host),
            }?;
            if let Some(tick) = pass {
                return Ok(tick);
            }
        }
    }

    /// The exit walk: pump the sustain, walk the ladder, then check the exit tile.
    fn on_exit<H: Host, C: Children<H>>(
        &mut self,
        pumped: bool,
        host: &mut H,
        kids: &mut C,
        wilderness: &dyn Fn(WorldTile) -> i32,
    ) -> Pass<H> {
        if !pumped && host.has(SUSTAIN) {
            self.phase = CastPhase::Exit { pumped: true };
            return Ok(Some(Tick::call(SUSTAIN, Vec::new())));
        }
        let settled = kids.step_walk(host);
        while let Some(line) = kids.walk_log() {
            if host.has(LOG) {
                host.ask(LOG, &[json!(line)])?;
            }
        }
        match settled {
            None => {
                self.phase = CastPhase::Exit { pumped: false };
                return Ok(Some(Tick::Wait));
            }
            Some(false) => return Ok(Some(Tick::Done(false))),
            Some(true) => {}
        }
        if !host
            .observe(SceneView::here)
            .is_some_and(|tile| allowed_from(wilderness, tile))
        {
            return Ok(Some(Tick::Done(false)));
        }
        self.phase = CastPhase::Hop;
        Ok(None)
    }

    /// `executeTeleportHop`'s first log and the cast start.
    fn on_hop<H: Host, T: TeleportChild<H>>(&mut self, host: &mut H, teleport: &mut T) -> Pass<H> {
        host.ask(
            LOG,
            &[json!(format!("casting {} teleport…", self.entry.name))],
        )?;
        match teleport.start(host, self.entry.name) {
            Start::Run(()) => {
                self.phase = CastPhase::Cast;
                Ok(Some(Tick::Wait))
            }
            Start::Done(_) => self.missed("cast failed", host).map(Some),
            Start::Refuse(reason) => Ok(Some(Tick::not_implemented(format!(
                "not impl: Game.teleport: {reason}"
            )))),
        }
    }

    /// The cast in flight: wait for the teleport to settle, then watch for landing.
    fn on_cast<H: Host, T: TeleportChild<H>>(&mut self, host: &mut H, teleport: &mut T) -> Pass<H> {
        match teleport.step(host) {
            Tick::Done(true) => {
                host.arm(LAND_WAIT_MS);
                self.phase = CastPhase::Landing;
                Ok(Some(Tick::Wait))
            }
            Tick::Done(false) => self.missed("cast failed", host).map(Some),
            Tick::Wait => Ok(Some(Tick::Wait)),
            Tick::Call { hook, args } => Ok(Some(Tick::Call { hook, args })),
            Tick::Fail(failure) => Ok(Some(Tick::Fail(failure))),
        }
    }

    /// `delayUntil(nearLanding, 8000)`: the landing tile, or the bound.
    fn on_landing<H: Host>(&mut self, host: &mut H) -> Pass<H> {
        if self.near_landing(host) {
            self.phase = CastPhase::Settle {
                from: posted_tick(host),
            };
            return Ok(Some(Tick::Wait));
        }
        if host.bound_reached() {
            return self.missed("did not land", host).map(Some);
        }
        Ok(Some(Tick::Wait))
    }

    /// `delayTicks(2)` from the tick the landing was seen.
    fn on_settle<H: Host>(&mut self, from: u64, host: &mut H) -> Pass<H> {
        if posted_tick(host) < from + SETTLE_TICKS {
            return Ok(Some(Tick::Wait));
        }
        host.ask(LOG, &[json!(format!("{} teleport ok", self.entry.name))])?;
        Ok(Some(Tick::Done(true)))
    }
}
