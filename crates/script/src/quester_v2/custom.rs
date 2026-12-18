//! Custom quest step handler registry and dispatch for Quester v2.

use super::custom_ball::BallGardenExec;
use super::custom_death::DeathDiceExec;
use super::custom_digsite::{DigsiteDigExec, DigsitePanExec};
use super::custom_hauntedmine::{HauntedMineCartWaitExec, HauntedMinePointsExec};
use super::custom_hauntedmine_boss::HauntedMineBossExec;
use super::custom_horror::HorrorMotherExec;
use super::custom_ikov::IkovArrowsExec;
use super::custom_lock::ComboLockExec;
use super::custom_misc::MiscApprovalExec;
use super::custom_mm::{MmJailEscapeExec, MmPuzzleExec};
use super::custom_mm_temple::{MmTempleExitExec, MmTempleTrapdoorExec, MmWaitAuntExec};
use super::custom_mortton::MorttonTempleExec;
use super::custom_regicide::RegicideStillExec;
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
    DigsiteDig(DigsiteDigExec),
    IkovArrows(IkovArrowsExec),
    MiscApproval(MiscApprovalExec),
    BallGarden(BallGardenExec),
    SheepHerd(SheepHerdExec),
    VikingDraugen(VikingDraugenExec),
    HauntedMinePoints(HauntedMinePointsExec),
    HauntedMineCartWait(HauntedMineCartWaitExec),
    HauntedMineBoss(HauntedMineBossExec),
    HorrorMother(HorrorMotherExec),
    RegicideStill(RegicideStillExec),
    MmJailEscape(MmJailEscapeExec),
    MmTempleTrapdoor(MmTempleTrapdoorExec),
    MmTempleExit(MmTempleExitExec),
    MmWaitAunt(MmWaitAuntExec),
}

impl CustomExec {
    pub fn start(
        handler: &str,
        args: &serde_json::Value,
        ctx: StepCtx<'_>,
    ) -> Result<Self, ActionError> {
        if let Some(exec) = start_puzzle(handler, args, ctx)? {
            return Ok(exec);
        }
        if let Some(exec) = start_loop(handler, args, ctx)? {
            return Ok(exec);
        }
        if let Some(exec) = start_area(handler, args)? {
            return Ok(exec);
        }
        Err(ActionError::Blocked(Arc::from(format!(
            "custom handler `{handler}` is not yet bound in quester_v2"
        ))))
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
            Self::DeathDice(exec) => exec.poll(tick, ctx.selected, ctx.walk_opts),
            Self::VikingDraugen(exec) => exec.poll(tick, ctx.selected, ctx.walk_opts),
            Self::HauntedMinePoints(exec) => exec.poll(tick, ctx.walk_opts),
            Self::HauntedMineCartWait(exec) => exec.poll(tick),
            other => poll_loop(other, tick, ctx),
        }
    }
}

fn poll_loop(
    exec: &mut CustomExec,
    tick: &mut NativeTick<'_>,
    ctx: StepCtx<'_>,
) -> Result<StepPoll, ActionError> {
    match exec {
        CustomExec::HauntedMineBoss(e) => e.poll(tick),
        CustomExec::HorrorMother(e) => e.poll(tick, ctx.selected),
        CustomExec::RegicideStill(e) => e.poll(tick, ctx.walk_opts),
        CustomExec::MorttonTemple(e) => e.poll(tick, ctx.walk_opts),
        CustomExec::DigsitePan(e) => e.poll(tick, ctx.selected, ctx.walk_opts),
        CustomExec::DigsiteDig(e) => e.poll(tick, ctx.selected, ctx.walk_opts),
        CustomExec::IkovArrows(e) => e.poll(tick, ctx.walk_opts),
        other => poll_area(other, tick, ctx),
    }
}

fn poll_area(
    exec: &mut CustomExec,
    tick: &mut NativeTick<'_>,
    ctx: StepCtx<'_>,
) -> Result<StepPoll, ActionError> {
    match exec {
        CustomExec::MiscApproval(e) => e.poll(tick, ctx.walk_opts),
        CustomExec::BallGarden(e) => e.poll(tick, ctx.walk_opts),
        CustomExec::SheepHerd(e) => e.poll(tick, ctx.walk_opts),
        CustomExec::MmJailEscape(e) => e.poll(tick),
        CustomExec::MmTempleTrapdoor(e) => e.poll(tick),
        CustomExec::MmTempleExit(e) => e.poll(tick),
        CustomExec::MmWaitAunt(e) => e.poll(tick),
        _ => unreachable!(),
    }
}

fn start_puzzle(
    handler: &str,
    args: &serde_json::Value,
    ctx: StepCtx<'_>,
) -> Result<Option<CustomExec>, ActionError> {
    let exec = match handler {
        "upass_grid" => CustomExec::UpassGrid(UpassGridExec::new(ctx.selected, ctx.walk_opts)),
        "combination_lock" => CustomExec::ComboLock(ComboLockExec::from_args(args, ctx.selected)?),
        "mm_puzzle" => CustomExec::MmPuzzle(MmPuzzleExec::from_args(args, ctx.selected)?),
        "death_harold_dice" => CustomExec::DeathDice(DeathDiceExec::from_args(args, ctx.selected)?),
        "viking_draugen" => CustomExec::VikingDraugen(VikingDraugenExec::new(ctx.selected)?),
        "hauntedmine_points" => CustomExec::HauntedMinePoints(HauntedMinePointsExec::default()),
        "hauntedmine_cart_wait" => {
            CustomExec::HauntedMineCartWait(HauntedMineCartWaitExec::from_args(args))
        }
        _ => return Ok(None),
    };
    Ok(Some(exec))
}

fn start_loop(
    handler: &str,
    args: &serde_json::Value,
    _ctx: StepCtx<'_>,
) -> Result<Option<CustomExec>, ActionError> {
    let exec = match handler {
        "hauntedmine_boss" => CustomExec::HauntedMineBoss(HauntedMineBossExec::default()),
        "horror_mother" => CustomExec::HorrorMother(HorrorMotherExec::default()),
        "regicide_still" => CustomExec::RegicideStill(RegicideStillExec::default()),
        "mortton_temple_repair" => CustomExec::MorttonTemple(MorttonTempleExec::new()),
        "digsite_pan" => CustomExec::DigsitePan(DigsitePanExec::default()),
        "digsite_dig" => CustomExec::DigsiteDig(DigsiteDigExec::from_args(args)?),
        "ikov_ice_arrows" => CustomExec::IkovArrows(IkovArrowsExec::new()),
        _ => return Ok(None),
    };
    Ok(Some(exec))
}

fn start_area(handler: &str, args: &serde_json::Value) -> Result<Option<CustomExec>, ActionError> {
    let exec = match handler {
        "misc_approval" => CustomExec::MiscApproval(MiscApprovalExec::default()),
        "ball_garden_stealth" => CustomExec::BallGarden(BallGardenExec::from_args(args)?),
        "sheep_herd" => CustomExec::SheepHerd(SheepHerdExec::from_args(args)?),
        "mm_jail_escape" => CustomExec::MmJailEscape(MmJailEscapeExec::default()),
        "mm_temple_trapdoor" => CustomExec::MmTempleTrapdoor(MmTempleTrapdoorExec::default()),
        "mm_temple_exit" => CustomExec::MmTempleExit(MmTempleExitExec::default()),
        "mm_wait_aunt" => CustomExec::MmWaitAunt(MmWaitAuntExec::default()),
        _ => return Ok(None),
    };
    Ok(Some(exec))
}
