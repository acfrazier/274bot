//! The hop step: the spell branch of one teleport hop, or its unknown-id refusal.

use super::*;
use script::bank::ops::bank_near;

#[derive(Clone, Copy, Deserialize)]
struct HopTile {
    x: i32,
    z: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HopArgs {
    #[serde(default)]
    teleport_id: Option<String>,
    #[serde(default)]
    loc_name: Option<String>,
    #[serde(default)]
    to_tile: Option<HopTile>,
    #[serde(default)]
    to_level: Option<i32>,
}

enum HopPhase {
    CastStart,
    Cast,
    Landing,
    Settle { from: u64 },
}

/// Where a spell hop was started from, and the tile it was sent to.
#[derive(Clone, Copy)]
struct LandingMark {
    before: Option<WorldTile>,
    to_tile: Option<HopTile>,
    to_level: Option<i32>,
}

enum HopKind {
    Spell {
        entry: &'static SpellDefinition,
        before: Option<WorldTile>,
        to_tile: Option<HopTile>,
        to_level: Option<i32>,
        phase: HopPhase,
    },
    Unknown {
        label: String,
    },
}

/// `executeTeleportHop(transport, log)` (`teleportExecute.ts:52-131`): native spell branch,
/// honest refusal on jewellery ids, and upstream's unknown-id log/false return.
pub struct Hop {
    kind: HopKind,
}

impl Hop {
    pub fn begin<H: Host>(args: HopArgs, host: &H) -> Start<Self, bool> {
        let id = args.teleport_id.as_deref().unwrap_or("");
        if let Some(entry) = policy::definition(id) {
            return Start::Run(Self {
                kind: HopKind::Spell {
                    entry,
                    before: host.observe(SceneView::here),
                    to_tile: args.to_tile,
                    to_level: args.to_level,
                    phase: HopPhase::CastStart,
                },
            });
        }
        if JEWELLERY_IDS.contains(&id) {
            return Start::Refuse("jewellery teleport hops are not implemented".into());
        }
        let label = if !id.is_empty() {
            id.to_owned()
        } else {
            args.loc_name.unwrap_or_else(|| "undefined".to_owned())
        };
        Start::Run(Self {
            kind: HopKind::Unknown { label },
        })
    }

    fn near_landing<H: Host>(
        host: &H,
        before: Option<WorldTile>,
        to_tile: Option<HopTile>,
        to_level: Option<i32>,
    ) -> bool {
        let Some(tile) = host.observe(SceneView::here) else {
            return false;
        };
        let Some(dest) = to_tile else {
            return before.is_some_and(|prev| tile != prev);
        };
        let destination = WorldTile {
            x: dest.x,
            z: dest.z,
            level: to_level.unwrap_or(tile.level),
        };
        bank_near(Some(tile), destination, LAND_RADIUS)
    }

    fn emit_log<H: Host>(host: &mut H, msg: String) -> Result<(), H::Halt> {
        if host.has(LOG) {
            host.ask(LOG, &[json!(msg)])?;
        }
        Ok(())
    }

    pub fn step<H: Host, T: TeleportChild<H>>(
        &mut self,
        host: &mut H,
        teleport: &mut T,
    ) -> Ticked<bool, H> {
        if let Some(Err(thrown)) = host.reply() {
            return Ok(Tick::thrown(thrown));
        }
        match &mut self.kind {
            HopKind::Unknown { label } => {
                Self::emit_log(host, format!("teleport hop {label}: unknown id — repath"))?;
                Ok(Tick::Done(false))
            }
            HopKind::Spell {
                entry,
                before,
                to_tile,
                to_level,
                phase,
            } => {
                let mark = LandingMark {
                    before: *before,
                    to_tile: *to_tile,
                    to_level: *to_level,
                };
                Self::step_spell(host, teleport, entry, mark, phase)
            }
        }
    }

    /// The native spell branch of one hop, from its current phase.
    fn step_spell<H: Host, T: TeleportChild<H>>(
        host: &mut H,
        teleport: &mut T,
        entry: &'static SpellDefinition,
        mark: LandingMark,
        phase: &mut HopPhase,
    ) -> Ticked<bool, H> {
        match phase {
            HopPhase::CastStart => Self::spell_cast_start(host, teleport, entry, phase),
            HopPhase::Cast => Self::spell_await_cast(host, teleport, entry, phase),
            HopPhase::Landing => Self::spell_await_landing(host, entry, mark, phase),
            HopPhase::Settle { from } => {
                if posted_tick(host) < *from + SETTLE_TICKS {
                    return Ok(Tick::Wait);
                }
                Self::emit_log(host, format!("{} teleport ok", entry.name))?;
                Ok(Tick::Done(true))
            }
        }
    }

    fn spell_cast_start<H: Host, T: TeleportChild<H>>(
        host: &mut H,
        teleport: &mut T,
        entry: &'static SpellDefinition,
        phase: &mut HopPhase,
    ) -> Ticked<bool, H> {
        Self::emit_log(host, format!("casting {} teleport…", entry.name))?;
        match teleport.start(host, entry.name) {
            Start::Run(()) => {
                *phase = HopPhase::Cast;
                Ok(Tick::Wait)
            }
            Start::Done(_) => {
                Self::emit_log(host, format!("{} teleport cast failed", entry.name))?;
                Ok(Tick::Done(false))
            }
            Start::Refuse(reason) => Ok(Tick::not_implemented(format!(
                "not impl: Game.teleport: {reason}"
            ))),
        }
    }

    fn spell_await_cast<H: Host, T: TeleportChild<H>>(
        host: &mut H,
        teleport: &mut T,
        entry: &'static SpellDefinition,
        phase: &mut HopPhase,
    ) -> Ticked<bool, H> {
        match teleport.step(host) {
            Tick::Done(true) => {
                host.arm(LAND_WAIT_MS);
                *phase = HopPhase::Landing;
                Ok(Tick::Wait)
            }
            Tick::Done(false) => {
                Self::emit_log(host, format!("{} teleport cast failed", entry.name))?;
                Ok(Tick::Done(false))
            }
            Tick::Wait => Ok(Tick::Wait),
            Tick::Call { hook, args } => Ok(Tick::Call { hook, args }),
            Tick::Fail(failure) => Ok(Tick::Fail(failure)),
        }
    }

    fn spell_await_landing<H: Host>(
        host: &mut H,
        entry: &'static SpellDefinition,
        mark: LandingMark,
        phase: &mut HopPhase,
    ) -> Ticked<bool, H> {
        if Self::near_landing(host, mark.before, mark.to_tile, mark.to_level) {
            *phase = HopPhase::Settle {
                from: posted_tick(host),
            };
            return Ok(Tick::Wait);
        }
        if host.bound_reached() {
            Self::emit_log(host, format!("{} teleport did not land", entry.name))?;
            return Ok(Tick::Done(false));
        }
        Ok(Tick::Wait)
    }
}
