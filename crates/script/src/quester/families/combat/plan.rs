//! Compiles a `combat` step's arguments into one shared request and the plan that starts
//! `CombatRun`.
use super::super::super::compile::{StepContext, StepRun};
use super::super::super::path::PredicateDocument;
use super::super::{anchor_tile, compile_predicate, AnchorArg};
use super::args::{
    validate_style_options, AreaArg, CombatArgs, FinishArgs, TacticArgs, UntilDropArgs,
};
use super::finish::compile_finish;
use super::kit::{build_tables, compile_kits, compile_loot, compile_until_drop};
use super::target::{compile_search_bounds, compile_target};
use super::*;
use crate::combat::{
    Allowances, Fallback, IntruderPolicy, IntruderRule, PrayerMode, SpellRef, Style, SwitchPolicy,
    Tactic, Target,
};
use api::gather_methods::SceneRegionInput;
use api::WorldTile;
use std::time::Duration;

pub(super) fn compile_plan(
    args: CombatArgs,
    cx: &CompileContext<'_>,
) -> Result<CombatPlan, CompileError> {
    if args.until_drop.is_some()
        && (args.finish.is_some() || args.until.is_some() || args.win.is_some())
    {
        return Err(CompileError::code("conflicting-combat-until-drop"));
    }
    let (protect, style) = compile_options(&args)?;
    let target = compile_target(args.target, cx)?;
    let finish = compile_finish_opt(args.finish, &target, cx)?;
    validate_tactic(&args.tactic, args.lost_radius)?;

    let (stand, search_bounds) = compile_stand_and_area(args.stand.as_ref(), args.area, cx)?;
    let kits = compile_kits(args.loadout.as_deref(), args.loadouts.as_ref(), style, cx)?;
    let mut loot = compile_loot(&args.loot, cx)?;
    let end = compile_end_conditions(
        args.until.as_ref(),
        args.win.as_ref(),
        args.until_drop,
        args.kill_budget_ticks,
        &mut loot,
        cx,
    )?;
    let (tables, spells) = compile_tables(args.spells, style, cx)?;

    let cross = cross_list(args.cross);
    let request = CombatRequest {
        target,
        tactic: Tactic::Open,
        style,
        melee_mode: args.melee_mode,
        ranged_style: args.tactic.ranged_style,
        kits,
        switch: SwitchPolicy::for_style(style),
        spells,
        fallback_spells: args.fallback_spells,
        stand,
        search_bounds,
        cross: Some(Arc::clone(&cross)),
        engage_radius: args.tactic.engage_radius,
        lost_radius: args.lost_radius,
        budget_ticks: args.kill_budget_ticks,
        allow: Allowances::default(),
        fallback: Fallback::Abort,
        // A den monster that hits the bot holds it in single-way combat
        // (`player_combat.rs2:115`) and keeps the listed target from hitting it
        // (`npc_combat.rs2:63`, `372-381`): only fighting that monster goes on.
        intruder: IntruderPolicy {
            npc: IntruderRule::FightBack,
            ..IntruderPolicy::default()
        },
        retaliate: args.tactic.auto_retaliate,
        prayer_mode: PrayerMode::Hold,
        pvp: args.pvp,
        ..CombatRequest::default()
    };

    Ok(CombatPlan {
        request: Arc::new(request),
        tables,
        cross,
        protect,
        until: end.until,
        win: end.win,
        loot: Arc::from(loot),
        finish,
        until_drop: end.until_drop,
        reengage_budget: end.reengage_budget,
    })
}

/// The guard, the style and the mage-only spell options of a combat step, checked in order.
fn compile_options(args: &CombatArgs) -> Result<(bool, Style), CompileError> {
    let protect = match args.guard.as_deref() {
        None | Some("") => false,
        Some("protect") => true,
        Some(_) => {
            return Err(
                CompileError::code("invalid-args").with_detail("combat: guard must be protect")
            );
        }
    };
    let style = match args.tactic.style.as_str() {
        "melee" => Style::Melee,
        "ranged" => Style::Ranged,
        "mage" => Style::Mage,
        _ => return Err(CompileError::code("unsupported-combat-style")),
    };
    validate_style_options(style, args.melee_mode)?;
    if style != Style::Mage
        && args
            .spells
            .as_ref()
            .is_some_and(|spells| !spells.is_empty())
    {
        return Err(CompileError::code("unsupported-combat-spells"));
    }
    Ok((protect, style))
}

fn compile_finish_opt(
    finish: Option<FinishArgs>,
    target: &Target,
    cx: &CompileContext<'_>,
) -> Result<Option<FinishConfig>, CompileError> {
    finish
        .map(|finish| compile_finish(finish, target, cx))
        .transpose()
}

type StandAndArea = (Option<WorldTile>, Option<Arc<[SceneRegionInput]>>);

fn compile_stand_and_area(
    stand: Option<&AnchorArg>,
    area: Option<AreaArg>,
    cx: &CompileContext<'_>,
) -> Result<StandAndArea, CompileError> {
    Ok((anchor_tile(stand)?, compile_search_bounds(area, cx)?))
}

fn cross_list(cross: Vec<String>) -> Arc<[Arc<str>]> {
    cross.into_iter().map(Arc::from).collect()
}

fn validate_tactic(tactic: &TacticArgs, lost_radius: u8) -> Result<(), CompileError> {
    if tactic.kind != "open" {
        return Err(CompileError::code("unsupported-combat-tactic"));
    }
    if tactic.engage_radius == 0 || lost_radius == 0 {
        return Err(CompileError::code("invalid-combat-radius"));
    }
    if tactic
        .fallback
        .as_deref()
        .is_some_and(|fallback| fallback != "abort")
    {
        return Err(CompileError::code("unsupported-combat-fallback"));
    }
    Ok(())
}

/// The stop conditions of a combat step: `until`, `win`, and the one-item `until_drop` loop.
struct EndConditions {
    until: Option<Arc<dyn PredicatePlan>>,
    win: Option<Arc<dyn PredicatePlan>>,
    until_drop: Option<UntilDropConfig>,
    reengage_budget: u32,
}

fn compile_end_conditions(
    until: Option<&PredicateDocument>,
    win: Option<&PredicateDocument>,
    until_drop: Option<UntilDropArgs>,
    kill_budget_ticks: u16,
    loot: &mut Vec<LootItem>,
    cx: &CompileContext<'_>,
) -> Result<EndConditions, CompileError> {
    let until_drop = merge_until_drop(until_drop, loot, cx)?;
    let until = until
        .map(|predicate| compile_predicate(predicate, cx))
        .transpose()?;
    let win = win
        .map(|predicate| compile_predicate(predicate, cx))
        .transpose()?;
    let reengage_budget = non_kill_budget(
        until_drop.as_ref(),
        until.is_some() || win.is_some(),
        kill_budget_ticks,
    );
    Ok(EndConditions {
        until,
        win,
        until_drop,
        reengage_budget,
    })
}

fn merge_until_drop(
    until_drop: Option<UntilDropArgs>,
    loot: &mut Vec<LootItem>,
    cx: &CompileContext<'_>,
) -> Result<Option<UntilDropConfig>, CompileError> {
    let Some(args) = until_drop else {
        return Ok(None);
    };
    let (required, loot_item) = compile_until_drop(args, cx)?;
    if !loot.iter().any(|item| item.id == required.item_id) {
        loot.push(loot_item);
    }
    Ok(Some(required))
}

/// The non-kill re-engagement bound: the authored kill budget of `until_drop`, the content
/// respawn window of an `until` or `win` loop, and none otherwise.
fn non_kill_budget(
    until_drop: Option<&UntilDropConfig>,
    end_predicate: bool,
    kill_budget_ticks: u16,
) -> u32 {
    match until_drop {
        Some(until_drop) => until_drop.max_kills,
        None if end_predicate => content_reengagement_budget(kill_budget_ticks),
        None => 0,
    }
}

type Tables = (Arc<CombatTables>, Option<Arc<[SpellRef]>>);

/// The combat tables, and the mage spell list resolved against them.
fn compile_tables(
    spells: Option<Vec<String>>,
    style: Style,
    cx: &CompileContext<'_>,
) -> Result<Tables, CompileError> {
    let tables = build_tables(cx)?;
    let spells = compile_spells(spells, style, &tables)?;
    Ok((tables, spells))
}

fn compile_spells(
    names: Option<Vec<String>>,
    style: Style,
    tables: &CombatTables,
) -> Result<Option<Arc<[SpellRef]>>, CompileError> {
    if style != Style::Mage {
        return Ok(None);
    }
    names.map(|names| spell_refs(names, tables)).transpose()
}

fn spell_refs(names: Vec<String>, tables: &CombatTables) -> Result<Arc<[SpellRef]>, CompileError> {
    if names.is_empty() || names.len() > u8::MAX as usize {
        return Err(CompileError::code("invalid-combat-spells"));
    }
    let mut refs = Vec::with_capacity(names.len());
    for name in names {
        let index = crate::combat::style::magic::spell_index(tables, &name)
            .ok_or_else(|| CompileError::code("unresolved-combat-spell"))?;
        refs.push(SpellRef {
            alias: Arc::from(
                tables.selected().spells()[usize::from(index)]
                    .source_row
                    .as_str(),
            ),
        });
    }
    Ok(Arc::from(refs))
}

/// The observed-tick budget of a non-kill re-engagement loop, from the kill budget.
fn content_reengagement_budget(budget_ticks: u16) -> u32 {
    let attempt_ticks = if budget_ticks == 0 {
        DEFAULT_COMBAT_BUDGET_TICKS
    } else {
        u32::from(budget_ticks)
    };
    let shortest_end_ticks = attempt_ticks.min(TARGET_GONE_TICKS);
    MAX_CONTENT_NPC_RESPAWN_TICKS.div_ceil(shortest_end_ticks) - 1
}

pub(super) struct CombatPlan {
    request: Arc<CombatRequest>,
    tables: Arc<CombatTables>,
    cross: Arc<[Arc<str>]>,
    protect: bool,
    until: Option<Arc<dyn PredicatePlan>>,
    win: Option<Arc<dyn PredicatePlan>>,
    loot: Arc<[LootItem]>,
    finish: Option<FinishConfig>,
    until_drop: Option<UntilDropConfig>,
    /// `until_drop` uses its authored kill budget; `until`/`win` span a content respawn window.
    reengage_budget: u32,
}

impl StepPlan for CombatPlan {
    fn combat_request(&self) -> Option<&CombatRequest> {
        Some(&self.request)
    }

    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let mut run = CombatRun {
            request: Arc::clone(&self.request),
            tables: Arc::clone(&self.tables),
            cross: Arc::clone(&self.cross),
            protect: self.protect,
            until: self.until.as_ref().map(Arc::clone),
            win: self.win.as_ref().map(Arc::clone),
            loot: Arc::clone(&self.loot),
            finish: self.finish.clone(),
            until_drop: self.until_drop.clone(),
            reengage_budget: self.reengage_budget,
            action: None,
            phase: Phase::Combat,
            loot_index: 0,
            loot_wait_deadline: None,
            last_target_tile: None,
            loot_drop_baseline: None,
            loot_missing_this_kill: false,
            loot_retake_tick: None,
            last_report: None,
            kills: 0,
            nonkill_reengagements: 0,
            last_outcome: None,
            target_gone_restarts: 0,
            stand_walk_failures: 0,
            raised_prayers: RaisedPrayers::empty(),
            manual_takeover_watch: crate::native::ManualTakeoverWatch::default(),
            finish_target_index: None,
            finish_ticks_elapsed: 0,
            finish_last_tick: None,
            trace_event: None,
            abort_escape: AbortEscape::new(),
            abort_recovery: WalkRecovery::new(ABORT_WALK_ALTERNATIVES),
            return_recovery: WalkRecovery::default(),
        };
        if !run.until_drop_item_held(cx) {
            run.begin_combat(cx)?;
        }
        run.manual_takeover_watch = crate::native::ManualTakeoverWatch::begin(&cx.tick.cx);

        Ok(Box::new(run))
    }

    fn settle_timeout(&self) -> Duration {
        Duration::from_secs(8)
    }
}
