//! The `walk` step: an approach to one authored tile, with crossing-dialogue answer preference.

use super::approach::{begin_approach_walk, settle_approach_walk, ApproachRecovery};
use super::common::validate_tile;
use super::dialogue_plan::DialogueOptionsDocument;
use super::reach;
use crate::native::{ActionError, NativeActions, WalkAttempt, WalkOptions};
use crate::quester::compile::{
    CompileContext, CompileError, StepContext, StepOutcome, StepPlan, StepRun,
};
use crate::quester::prereq::walk::PrereqWalk;
use api::WorldTile;
use serde::Deserialize;
use std::sync::Arc;
use std::task::Poll;

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "path-schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub(super) struct WalkArgs {
    /// Destination tile as x, z, level.
    pub(super) tile: [i32; 3],
    /// Source citation for this authored destination.
    #[serde(default)]
    pub(super) source: String,
    /// Navigation radius in tiles (default 1); an explicit 0 requires the exact tile and refuses a
    /// blocked or unstandable one.
    #[serde(default)]
    pub(super) radius: Option<u16>,
    /// Named danger zones this movement may cross.
    #[serde(default)]
    pub(super) cross: Vec<String>,
    /// Optional protected movement mode; currently `protect`.
    #[serde(default)]
    pub(super) guard: Option<String>,
    /// Override inherited teleport permission for this movement.
    #[serde(default)]
    pub(super) allow_teleports: Option<bool>,
    /// Override inherited Wilderness permission for this movement.
    #[serde(default)]
    pub(super) allow_wilderness: Option<bool>,
    /// Additive dialogue permission; false is a request-level Forbid.
    #[serde(default)]
    pub(super) allow_prereq_dialogue: Option<bool>,
    /// Additive quest-start permission; false is a request-level Forbid.
    #[serde(default)]
    pub(super) allow_quest_start: Option<bool>,
    /// Choice among the answers of a crossing dialogue on the route.
    /// Only `prefer` applies to a walk.
    #[serde(default)]
    pub(super) dialogue: Option<DialogueOptionsDocument>,
}

impl WalkArgs {
    pub(super) fn options(&self) -> WalkOptions {
        WalkOptions {
            allow_teleports: self.allow_teleports.into(),
            allow_wilderness: self.allow_wilderness.into(),
            allow_prereq_dialogue: self.allow_prereq_dialogue.into(),
            allow_quest_start: self.allow_quest_start.into(),
            ..WalkOptions::default()
        }
    }
}

pub(super) fn compile_walk(
    value: &serde_json::Value,
    _cx: &CompileContext<'_>,
) -> Result<Arc<dyn StepPlan>, CompileError> {
    if value.get("allow_danger_zones").is_some() {
        return Err(CompileError::code("invalid-args").with_detail(
            "walk: `allow_danger_zones` is not supported; declare crossings in the stage-level `cross` field",
        ));
    }
    let arg = crate::quester::compile::decode_args::<WalkArgs>(value)?;
    Ok(Arc::new(parse_walk_plan(arg)?))
}

/// A walk can prefer crossing-dialogue options but cannot answer a conversation
/// held by the step itself; unsupported dialogue options are authoring errors.
pub(super) fn walk_dialogue_prefer(
    dialogue: Option<&DialogueOptionsDocument>,
) -> Result<Option<api::crossing_dialogue::AnswerPreference>, CompileError> {
    let Some(dialogue) = dialogue else {
        return Ok(None);
    };
    if dialogue.choose.is_some()
        || !dialogue.line_rules.is_empty()
        || dialogue.strict
        || dialogue.answer_once
        || dialogue.gap_ticks.is_some()
    {
        return Err(
            CompileError::code("invalid-args").with_detail("walk: `dialogue` takes only `prefer`")
        );
    }
    if dialogue
        .prefer
        .iter()
        .any(|fragment| fragment.trim().is_empty())
    {
        return Err(CompileError::code("invalid-args")
            .with_detail("walk: a `dialogue.prefer` entry names no option text"));
    }
    if dialogue.prefer.is_empty() {
        return Ok(None);
    }
    Ok(Some(Arc::new(
        dialogue
            .prefer
            .iter()
            .map(|fragment| Arc::<str>::from(fragment.as_str()))
            .collect(),
    )))
}

pub(super) fn parse_walk_plan(arg: WalkArgs) -> Result<WalkPlan, CompileError> {
    let protect = match arg.guard.as_deref() {
        None | Some("") => false,
        Some("protect") => true,
        Some(_) => {
            return Err(
                CompileError::code("invalid-args").with_detail("walk: guard must be protect")
            );
        }
    };
    validate_tile(arg.tile, &arg.source)?;
    let dialogue_prefer = walk_dialogue_prefer(arg.dialogue.as_ref())?;
    let options = arg.options();
    let cross: Arc<[Arc<str>]> = arg
        .cross
        .into_iter()
        .map(Arc::<str>::from)
        .collect::<Vec<_>>()
        .into();
    Ok(WalkPlan {
        tile: WorldTile {
            x: arg.tile[0],
            z: arg.tile[1],
            level: arg.tile[2],
        },
        radius: arg.radius.unwrap_or(1),
        options,
        cross,
        protect,
        dialogue_prefer,
    })
}

#[derive(Clone)]
pub(super) struct WalkPlan {
    pub(super) tile: WorldTile,
    pub(super) radius: u16,
    pub(super) options: WalkOptions,
    pub(super) cross: Arc<[Arc<str>]>,
    pub(super) protect: bool,
    pub(super) dialogue_prefer: Option<api::crossing_dialogue::AnswerPreference>,
}

impl WalkPlan {
    pub(super) fn request(
        &self,
        evidence: api::quest_progress::EvidenceStamp,
    ) -> crate::native::WalkRequest {
        let mut request = reach::walk_request(self.tile, self.radius, None, evidence);
        request.cross = self
            .cross
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .into_boxed_slice();
        request.options = self.options;
        request.protect = self.protect;
        request.dialogue_prefer.clone_from(&self.dialogue_prefer);
        request
    }
}

impl StepPlan for WalkPlan {
    fn begin(&self, cx: &mut StepContext<'_, '_>) -> Result<Box<dyn StepRun>, ActionError> {
        let request = self.request(cx.required_after);
        let mut recovery = ApproachRecovery::toward(&request);
        let handle = PrereqWalk::begin(request, cx.tick.actions, &mut cx.tick.cx)?;
        recovery.submitted(WalkAttempt::Initial, &cx.tick.cx);
        Ok(Box::new(WalkRun {
            plan: self.clone(),
            handle: Some(handle),
            recovery,
            requests: 1,
            warning: None,
            trace_event: None,
        }))
    }

    fn provisioning_anchor(&self) -> Option<WorldTile> {
        Some(self.tile)
    }

    fn walk_target(&self) -> Option<(WorldTile, &[Arc<str>])> {
        Some((self.tile, &self.cross))
    }

    fn provisioning_walk_request(
        &self,
        evidence: api::quest_progress::EvidenceStamp,
    ) -> Option<crate::native::WalkRequest> {
        Some(self.request(evidence))
    }
}

pub(super) struct WalkRun {
    pub(super) plan: WalkPlan,
    pub(super) handle: Option<PrereqWalk>,
    pub(super) recovery: ApproachRecovery,
    /// Walk requests this step has sent, for the retry trace.
    pub(super) requests: u8,
    pub(super) warning: Option<Arc<str>>,
    pub(super) trace_event: Option<crate::quester::compile::StepTraceEvent>,
}

impl StepRun for WalkRun {
    fn poll(&mut self, cx: &mut StepContext<'_, '_>) -> Poll<Result<StepOutcome, ActionError>> {
        let handle = match self.handle.as_mut() {
            Some(handle) => handle,
            None => {
                // A failed attempt was judged recoverable: the episode sends the next one on a
                // later observed tick.
                let request = self.plan.request(cx.required_after);
                let begun =
                    std::task::ready!(begin_approach_walk(&mut self.recovery, request, cx))?;
                self.requests = self.requests.saturating_add(1);
                self.warning = None;
                self.handle.insert(begun)
            }
        };
        if let Some(native) = handle.walk_handle() {
            while let Some(event) = cx.tick.actions.take_walk_event(native, &mut cx.tick.cx) {
                self.warning = Some(event.detail);
            }
        }
        let receipt = match handle.poll(cx.tick.actions, &mut cx.tick.cx, cx.tick.state) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(receipt)) => receipt,
            Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
        };
        self.handle = None;
        match settle_approach_walk(&mut self.recovery, receipt, &cx.tick.cx) {
            Poll::Pending => {
                self.trace_event = self.recovery.last_receipt().map(|failed| {
                    crate::quester::compile::StepTraceEvent::WalkRetry {
                        attempt: self.requests.saturating_add(1),
                        failure_detail: failed.failure_detail_or_fallback(),
                    }
                });
                Poll::Pending
            }
            Poll::Ready(result) => Poll::Ready(result.map(|evidence| StepOutcome {
                progress: None,
                evidence,
                receipt: None,
            })),
        }
    }

    fn cancel(&mut self, _actions: &mut NativeActions) {
        if let Some(handle) = self.handle.as_mut() {
            handle.cancel();
        }
    }

    fn waiting_for(&self) -> Option<(&'static str, &Arc<str>)> {
        self.warning
            .as_ref()
            .map(|warning| ("Walk protection", warning))
    }

    fn take_trace_event(&mut self) -> Option<crate::quester::compile::StepTraceEvent> {
        self.trace_event.take()
    }
}
