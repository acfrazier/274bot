//! Custom quest step handler registry and dispatch for Quester v2.

use super::custom_ball::BallGardenExec;
use super::custom_death::DeathDiceExec;
use super::custom_digsite::DigsitePanExec;
use super::custom_lock::ComboLockExec;
use super::custom_mm::MmPuzzleExec;
use super::custom_mortton::MorttonTempleExec;
use super::custom_sheep::SheepHerdExec;
use super::custom_upass::UpassGridExec;
use super::custom_viking::VikingDraugenExec;
use super::exec::{StepCtx, StepPoll};
use crate::native::{ActionError, NativeTick};
use std::sync::Arc;

pub enum CustomExec {
    UpassGrid(UpassGridExec),
    ComboLock(ComboLockExec),
    MmPuzzle(MmPuzzleExec),
    MorttonTemple(MorttonTempleExec),
    DeathDice(DeathDiceExec),
    DigsitePan(DigsitePanExec),
    BallGarden(BallGardenExec),
    SheepHerd(SheepHerdExec),
    VikingDraugen(VikingDraugenExec),
}

impl CustomExec {
    pub fn start(
        handler: &str,
        args: &serde_json::Value,
        ctx: StepCtx<'_>,
    ) -> Result<Self, ActionError> {
        match handler {
            "upass_grid" => Ok(Self::UpassGrid(UpassGridExec::new(
                ctx.selected,
                ctx.walk_opts,
            ))),
            "combination_lock" => Ok(Self::ComboLock(ComboLockExec::from_args(
                args,
                ctx.selected,
            )?)),
            "mm_puzzle" => Ok(Self::MmPuzzle(MmPuzzleExec::from_args(args, ctx.selected)?)),
            "mortton_temple_repair" => Ok(Self::MorttonTemple(MorttonTempleExec::new())),
            "death_harold_dice" => Ok(Self::DeathDice(DeathDiceExec::from_args(
                args,
                ctx.selected,
            )?)),
            "digsite_pan" => Ok(Self::DigsitePan(DigsitePanExec::new())),
            "ball_garden_stealth" => Ok(Self::BallGarden(BallGardenExec::from_args(args)?)),
            "sheep_herd" => Ok(Self::SheepHerd(SheepHerdExec::from_args(args)?)),
            "viking_draugen" => Ok(Self::VikingDraugen(VikingDraugenExec::new(ctx.selected)?)),
            _ => Err(ActionError::Blocked(Arc::from(format!(
                "custom handler `{handler}` is not yet bound in quester_v2"
            )))),
        }
    }

    pub fn poll(
        &mut self,
        tick: &mut NativeTick<'_>,
        ctx: StepCtx<'_>,
    ) -> Result<StepPoll, ActionError> {
        match self {
            Self::UpassGrid(exec) => exec.poll(tick),
            Self::ComboLock(exec) => exec.poll(tick, ctx.walk_opts),
            Self::MmPuzzle(exec) => exec.poll(tick),
            Self::MorttonTemple(exec) => exec.poll(tick, ctx.walk_opts),
            Self::DeathDice(exec) => exec.poll(tick, ctx.selected, ctx.walk_opts),
            Self::DigsitePan(exec) => exec.poll(tick, ctx.walk_opts),
            Self::BallGarden(exec) => exec.poll(tick, ctx.walk_opts),
            Self::SheepHerd(exec) => exec.poll(tick, ctx.walk_opts),
            Self::VikingDraugen(exec) => exec.poll(tick, ctx.selected, ctx.walk_opts),
        }
    }
}
