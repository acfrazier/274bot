//! Freezing a fleet action into a waiting plan: the card it runs on, the
//! profiles it acts on, the settings copy it prepares, the Quester
//! disclosures it confirms, and the prompt the operator confirms it with.

use std::fmt::Write as _;

use super::super::commands::{no_model, Applied};
use super::classify::{classify, prepare_copy};
use super::prompt::{prompt_text, reject, write_skips, Prompted};
use crate::bulk::{BulkOutcome, BulkRow};
use crate::command::CardKind;
use crate::fleet::CardChoice;
use crate::fleet_plan::{
    append_quester_start_disclosures, FleetAction, FleetPlan, PlanScope, QuesterStartDisclosure,
};
use crate::scripts::{ScriptChoice, Scripts};
use crate::selection::{MarkedSelection, ProfileIdentity};
use crate::surface::SlotSurface;
use crate::views::FleetRow;
use crate::FleetModel;
use crate::OperatorSession;

/// The plan's frozen membership: who the plan acts on, whose running
/// script it would stop, and who it skips with their reasons.
struct PlanFrozen {
    /// The profiles the plan acts on.
    targets: Vec<(ProfileIdentity, String)>,
    /// The running scripts the action would stop.
    interrupted: Vec<String>,
    /// The profiles the action skips, with their reasons.
    skipped: Vec<BulkRow>,
}

impl<Io> OperatorSession<Io> {
    /// `PlanFleetAction`: freeze `action` over the lent fleet model.
    pub(in crate::session) fn plan_fleet_action<S: SlotSurface<Io = Io>>(
        &mut self,
        action: FleetAction,
        surface: &mut S,
    ) -> Applied {
        match self.plan_draft(action, surface) {
            Ok(draft) if !draft.frozen.targets.is_empty() => self.freeze_waiting_plan(draft),
            Ok(draft) => {
                // A copy with no receiver left releases its start hold.
                if action == FleetAction::CopySettings {
                    if let Some(scripts) = surface.models().scripts.as_deref_mut() {
                        scripts.cancel_settings_sync();
                    }
                }
                reject(no_targets_rejection(action, &draft.frozen))
            }
            Err(applied) => applied,
        }
    }

    /// Freeze `action` over the lent fleet model into the parts a waiting
    /// plan is written from.
    fn plan_draft<S: SlotSurface<Io = Io>>(
        &mut self,
        action: FleetAction,
        surface: &mut S,
    ) -> Result<PlanDraft, Applied> {
        let mut models = surface.models();
        let mut scripts = models.scripts.as_deref_mut();
        // A newer plan replaces the waiting one; its prompt says so.
        let replaced = replace_waiting_plan(self, scripts.as_deref_mut());
        let staged_target = self.commands.plan_target.take();
        let Some(fleet) = models.fleet.as_deref() else {
            return Err(no_model("fleet"));
        };
        if let Some(applied) = switch_world_guard(self, action) {
            return Err(applied);
        }
        let (catalog_root, staged_card) = frozen_plan_inputs(self, action, &mut scripts);
        let card = frozen_plan_card(self, fleet, staged_card, scripts.as_deref());
        let (scope, candidates, unavailable) = frozen_targets(
            fleet,
            action,
            card.as_ref(),
            scripts.is_some(),
            staged_target,
        )?;
        let mut draft = PlanDraft {
            action,
            card,
            catalog_root,
            extras: None,
            frozen: PlanFrozen {
                targets: Vec::new(),
                interrupted: Vec::new(),
                skipped: unavailable,
            },
            replaced,
            scope,
        };
        self.admit_candidates(
            action,
            fleet,
            &candidates,
            draft.card.as_ref(),
            scripts.as_deref(),
            &mut draft.frozen,
        );
        draft.extras = Some(prepare_plan_extras(
            self,
            &mut scripts,
            action,
            draft.card.as_ref(),
            scope,
            &mut draft.frozen,
        )?);
        Ok(draft)
    }

    /// Write the waiting plan: its prompt, the marks it froze and whether
    /// the operator must confirm it.
    fn freeze_waiting_plan(&mut self, mut draft: PlanDraft) -> Applied {
        let mut marks = MarkedSelection::default();
        marks.mark_all(draft.frozen.targets.iter().map(|(identity, _)| *identity));
        let Some(extras) = draft.extras.take() else {
            return Applied::Done;
        };
        let needs_confirm =
            plan_needs_confirm(draft.scope, draft.action, &draft.frozen, &extras.zones);
        let prompt = plan_prompt(
            draft.action,
            draft.scope,
            draft.card.as_ref().map(ScriptChoice::label),
            extras.copy_source(),
            &Disclosed {
                replaced: draft.replaced,
                zones: &extras.zones,
            },
            &draft.frozen,
        );
        self.commands.fleet_plan = Some(FleetPlan {
            action: draft.action,
            scope: draft.scope,
            targets: draft.frozen.targets,
            marks,
            card: draft.card,
            copy_kind: extras.copy_kind(),
            interrupted: draft.frozen.interrupted,
            skipped: draft.frozen.skipped,
            quester_start_zones: extras.zones,
            quester_registry_revision: extras.revision,
            prompt,
            needs_confirm,
            catalog_root: draft.catalog_root,
        });
        Applied::Done
    }
    /// Admit each candidate to `action`, filing the skips it refuses.
    fn admit_candidates(
        &mut self,
        action: FleetAction,
        fleet: &FleetModel,
        candidates: &[(ProfileIdentity, usize)],
        card: Option<&ScriptChoice>,
        scripts: Option<&Scripts>,
        frozen: &mut PlanFrozen,
    ) {
        for &(identity, index) in candidates {
            let row = &fleet.rows()[index];
            let verdict = admit_candidate(self, action, row, card.is_some(), scripts);
            match verdict {
                Ok(interrupts) => {
                    if interrupts {
                        frozen.interrupted.push(row.name().to_owned());
                    }
                    frozen.targets.push((identity, row.name().to_owned()));
                }
                Err(reason) => frozen
                    .skipped
                    .push(BulkRow::new(row.name(), BulkOutcome::skipped(reason))),
            }
        }
    }
}

/// The profiles a plan acts on: its scope, the row indexes it froze and
/// the profiles it could not reach.
type FrozenCandidates = (PlanScope, Vec<(ProfileIdentity, usize)>, Vec<BulkRow>);

/// What a fleet action froze before the waiting plan is written.
struct PlanDraft {
    /// The action the plan runs.
    action: FleetAction,
    /// The card the plan runs on.
    card: Option<ScriptChoice>,
    /// The catalog root the plan froze for the run that starts it.
    catalog_root: Option<std::path::PathBuf>,
    /// Whom the plan acts on, whose run it stops and whom it skips.
    frozen: PlanFrozen,
    /// The action a waiting plan this one replaced was waiting for.
    replaced: Option<FleetAction>,
    /// Whom the plan acts on.
    scope: PlanScope,
    /// What the plan discloses before the operator confirms it.
    extras: Option<PlanExtras>,
}

/// What a plan prepares and discloses before the operator confirms it.
struct PlanExtras {
    /// The settings copy the plan prepares, if the action is one.
    copy: Option<CopyFrozen>,
    /// The Quester danger zones the plan disclosed.
    zones: Vec<QuesterStartDisclosure>,
    /// The Quester registry revision the plan disclosed at.
    revision: Option<u64>,
}

impl PlanExtras {
    /// The bot a settings copy is taken from, when the plan copies one.
    fn copy_source(&self) -> Option<&str> {
        self.copy.as_ref().map(|copy| copy.source.as_str())
    }

    /// The card's kind a settings copy writes as.
    fn copy_kind(&self) -> Option<CardKind> {
        self.copy.as_ref().map(|copy| copy.kind)
    }
}

/// Prepare what a plan discloses before the operator confirms it: the
/// settings copy, and the Quester zones a Start or restart must show.
fn prepare_plan_extras<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Option<&mut Scripts>,
    action: FleetAction,
    card: Option<&ScriptChoice>,
    scope: PlanScope,
    frozen: &mut PlanFrozen,
) -> Result<PlanExtras, Applied> {
    let copy = if action == FleetAction::CopySettings {
        Some(copy_settings_plan(core, scripts, card, scope, frozen)?)
    } else {
        None
    };
    let (zones, revision) = if matches!(action, FleetAction::Start | FleetAction::AssignRestart) {
        let Some(scripts) = scripts.as_deref() else {
            return Err(no_model("scripts"));
        };
        quester_disclosures(core, scripts, action, card, frozen)
    } else {
        (Vec::new(), None)
    };
    Ok(PlanExtras {
        copy,
        revision,
        zones,
    })
}

/// The catalog root and the staged card a plan freezes: the staged root
/// when the action freezes one, and the card the front end staged.
fn frozen_plan_inputs<Io>(
    core: &mut OperatorSession<Io>,
    action: FleetAction,
    scripts: &mut Option<&mut Scripts>,
) -> (Option<std::path::PathBuf>, Option<ScriptChoice>) {
    // The catalog root a front end staged with the click: frozen with the
    // plan for the Start or assignment that runs it.
    let staged_root = scripts
        .as_deref_mut()
        .and_then(Scripts::take_staged_start_catalog_root);
    let catalog_root = action
        .freezes_catalog_root()
        .then_some(staged_root)
        .flatten();
    let staged_card = core.commands.plan_card.take();
    (catalog_root, staged_card)
}

/// Refuse a world switch the session cannot make.
fn switch_world_guard<Io>(core: &mut OperatorSession<Io>, action: FleetAction) -> Option<Applied> {
    let FleetAction::SwitchWorld(world) = action else {
        return None;
    };
    let why = core.switch_world_unavailable(world)?;
    Some(reject(format!("{}: {why}", action.verb())))
}

/// Refuse a plan the fleet or the scripts model cannot run, else freeze
/// the profiles it acts on.
fn frozen_targets(
    fleet: &FleetModel,
    action: FleetAction,
    card: Option<&ScriptChoice>,
    has_scripts: bool,
    staged_target: Option<ProfileIdentity>,
) -> Result<FrozenCandidates, Applied> {
    if action.needs_card() && card.is_none() {
        let why = if fleet.card().is_own() {
            "pick a card: each bot's own card cannot be assigned or copied"
        } else {
            "the focused bot has no card"
        };
        return Err(reject(format!("{}: {why}", action.verb())));
    }
    if (action == FleetAction::Start || action.needs_card()) && !has_scripts {
        return Err(no_model("scripts"));
    }
    match plan_candidates(fleet, staged_target) {
        Ok(frozen) => Ok(frozen),
        Err(why) => Err(reject(format!("{}: {why}", action.verb()))),
    }
}

/// A waiting plan a newer one replaces: the action it was waiting for.
fn replace_waiting_plan<Io>(
    core: &mut OperatorSession<Io>,
    scripts: Option<&mut Scripts>,
) -> Option<FleetAction> {
    let old = core.commands.fleet_plan.take()?;
    if old.action == FleetAction::CopySettings {
        if let Some(scripts) = scripts {
            scripts.cancel_settings_sync();
        }
    }
    api::host_log!(
        api::hostlog::Category::Lifecycle,
        api::hostlog::Level::Info,
        "fleet: the waiting {} plan was replaced",
        old.action.verb()
    );
    Some(old.action)
}

/// The card the plan freezes: the staged one, else the fleet card's own
/// choice.
fn frozen_plan_card<Io>(
    core: &mut OperatorSession<Io>,
    fleet: &FleetModel,
    staged_card: Option<ScriptChoice>,
    scripts: Option<&Scripts>,
) -> Option<ScriptChoice> {
    match (staged_card, fleet.card().choice()) {
        (Some(card), _) => Some(card),
        (None, CardChoice::Own) => None,
        (None, CardChoice::Pinned(card)) => Some(card.duplicate()),
        (None, CardChoice::Focused) => match (scripts, core.selected()) {
            (Some(scripts), Some(name)) => scripts.heading(core, name),
            _ => None,
        },
    }
}

/// The profiles the plan acts on and the ones it cannot reach: the staged
/// profile, else every mark (hidden too), else the loaded shown rows.
fn plan_candidates(
    fleet: &FleetModel,
    staged_target: Option<ProfileIdentity>,
) -> Result<FrozenCandidates, String> {
    let marks = fleet.marks();
    let mut unavailable = Vec::new();
    let mut candidates: Vec<(ProfileIdentity, usize)> = Vec::new();
    let scope = if let Some(identity) = staged_target {
        let Some(index) = fleet.index_of(identity) else {
            return Err("the profile is gone".to_owned());
        };
        candidates.push((identity, index));
        PlanScope::One
    } else if marks.is_empty() {
        for (index, row) in fleet.shown_rows() {
            if row.loaded() {
                candidates.push((fleet.identities()[index], index));
            }
        }
        PlanScope::AllShown
    } else {
        for (index, &identity) in fleet.identities().iter().enumerate() {
            if marks.contains(identity) {
                candidates.push((identity, index));
            }
        }
        for identity in marks.iter() {
            if fleet.index_of(identity).is_none() {
                unavailable.push(BulkRow::new(
                    format!("profile#{}", identity.raw()),
                    BulkOutcome::skipped("profile unavailable"),
                ));
            }
        }
        PlanScope::Marked {
            hidden: fleet.counts().hidden_marked(),
        }
    };
    Ok((scope, candidates, unavailable))
}

/// Whether one candidate is admitted to `action`, or its skip reason.
fn admit_candidate<Io>(
    core: &mut OperatorSession<Io>,
    action: FleetAction,
    row: &FleetRow,
    has_card: bool,
    scripts: Option<&Scripts>,
) -> Result<bool, &'static str> {
    if core.profile_write_pending(row.name()) && action != FleetAction::Stop {
        return Err("profile is being saved");
    }
    classify(action, row, has_card, scripts, core)
}

/// What a settings copy froze: the card's kind and the bot it copies from.
struct CopyFrozen {
    /// The card's kind the copy writes as.
    kind: CardKind,
    /// The bot the copy is taken from.
    source: String,
}

/// Freeze the settings copy over the plan's targets: the prepared scope
/// decides who receives it, and the plan's skips gain the copy's own.
fn copy_settings_plan<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &mut Option<&mut Scripts>,
    card: Option<&ScriptChoice>,
    scope: PlanScope,
    frozen: &mut PlanFrozen,
) -> Result<CopyFrozen, Applied> {
    let Some(source) = core.selected().map(str::to_owned) else {
        return Err(reject("Copy settings: focus the bot to copy from".into()));
    };
    let (Some(scripts), Some(card)) = (scripts.as_deref_mut(), card) else {
        return Err(no_model("scripts"));
    };
    let mut marks = MarkedSelection::default();
    marks.mark_all(frozen.targets.iter().map(|(identity, _)| *identity));
    match prepare_copy(core, scripts, &source, card, &marks, scope) {
        Ok(()) => {}
        Err(error) => return Err(reject(error)),
    }
    let Some(scope_view) = scripts.prepared_settings_sync() else {
        return Err(reject("Copy settings: nothing prepared".into()));
    };
    // The prepared scope decides who receives the copy.
    file_copy_receivers(scope_view, frozen);
    scripts.freeze_settings_sync_targets(frozen.targets.clone());
    Ok(CopyFrozen {
        kind: if card.compiled_id().is_some() {
            CardKind::Native
        } else {
            CardKind::Script
        },
        source,
    })
}

/// File the prepared copy's own skips, and keep only the bots it named as
/// receivers.
fn file_copy_receivers(scope_view: &crate::scripts::SyncScope, frozen: &mut PlanFrozen) {
    let receivers: Vec<String> = scope_view.targets().to_vec();
    for (profile, why) in scope_view.skipped() {
        if !copy_already_skipped(frozen, profile) {
            frozen
                .skipped
                .push(BulkRow::new(profile, BulkOutcome::skipped(why.as_str())));
        }
    }
    frozen
        .targets
        .retain(|(_, name)| receives(&receivers, name));
    frozen.interrupted.retain(|name| receives(&receivers, name));
}

/// Whether the plan already skips this profile for its own reason.
fn copy_already_skipped(frozen: &PlanFrozen, profile: &str) -> bool {
    frozen.skipped.iter().any(|row| row.profile() == profile)
}

/// Whether the prepared copy names this bot as a receiver.
fn receives(receivers: &[String], name: &str) -> bool {
    receivers.iter().any(|r| r == name)
}

/// Disclose each target's Quester danger zones, refusing the ones whose
/// zones the registry cannot show.
fn quester_disclosures<Io>(
    core: &mut OperatorSession<Io>,
    scripts: &Scripts,
    action: FleetAction,
    card: Option<&ScriptChoice>,
    frozen: &mut PlanFrozen,
) -> (Vec<QuesterStartDisclosure>, Option<u64>) {
    if !matches!(action, FleetAction::Start | FleetAction::AssignRestart) {
        return (Vec::new(), None);
    }
    let (registry, revision) = script::quester::registry::snapshot_with_revision();
    let mut zones = Vec::new();
    let mut disclosed = Vec::with_capacity(frozen.targets.len());
    for (identity, name) in std::mem::take(&mut frozen.targets) {
        match scripts.quester_start_zones_for_card(core, &name, card, &registry) {
            Ok(zones_for) => {
                zones.push(QuesterStartDisclosure {
                    profile: identity,
                    name: name.clone(),
                    zones: zones_for,
                });
                disclosed.push((identity, name));
            }
            Err(reason) => {
                frozen.interrupted.retain(|running| running != &name);
                frozen
                    .skipped
                    .push(BulkRow::new(name, BulkOutcome::skipped(reason)));
            }
        }
    }
    frozen.targets = disclosed;
    (zones, Some(revision))
}

/// Why a plan with no target cannot be frozen, naming its skips.
fn no_targets_rejection(action: FleetAction, frozen: &PlanFrozen) -> String {
    let mut why = format!("{}: no bot to act on", action.verb());
    if !frozen.skipped.is_empty() {
        why.push_str(" (");
        write_skips(&mut why, &frozen.skipped);
        why.push(')');
    }
    why
}

/// Whether the operator must confirm before the plan runs.
fn plan_needs_confirm(
    scope: PlanScope,
    action: FleetAction,
    frozen: &PlanFrozen,
    quester_start_zones: &[QuesterStartDisclosure],
) -> bool {
    matches!(scope, PlanScope::AllShown)
        || !frozen.interrupted.is_empty()
        || matches!(
            action,
            FleetAction::CopySettings | FleetAction::SwitchWorld(_)
        )
        || quester_start_zones
            .iter()
            .any(|disclosure| disclosure.zones.is_some())
}

/// The plan's prompt: the replacement note, then what runs on whom.
fn plan_prompt(
    action: FleetAction,
    scope: PlanScope,
    card: Option<&str>,
    copy_source: Option<&str>,
    disclosed: &Disclosed,
    frozen: &PlanFrozen,
) -> String {
    let mut prompt = String::new();
    if let Some(old) = disclosed.replaced {
        let _ = write!(prompt, "Replaces the waiting {} plan. ", old.verb());
    }
    prompt += &prompt_text(
        action,
        scope,
        card,
        copy_source,
        Prompted {
            targets: &frozen.targets,
            interrupted: &frozen.interrupted,
            skipped: &frozen.skipped,
        },
    );
    append_quester_start_disclosures(&mut prompt, disclosed.zones);
    prompt
}

/// What a plan disclosed about the Quester runs it would start, and the
/// waiting plan this one replaced.
struct Disclosed<'a> {
    /// The Quester danger zones the plan disclosed.
    zones: &'a [QuesterStartDisclosure],
    /// The action a waiting plan this one replaced was waiting for.
    replaced: Option<FleetAction>,
}
